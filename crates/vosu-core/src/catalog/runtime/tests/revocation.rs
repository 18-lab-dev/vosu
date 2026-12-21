//! Untrusting a source also revokes the native backends of its tools
//! (tool-backends "Approval").
use super::*;
use crate::{
    catalog::install::InstalledBackend,
    plugin::{
        approval::Sha256Digest,
        backend::{BackendDigests, BackendOrigin},
    },
};

/// An installed tool whose backend has a digest of `byte`s.
fn tool(id: &str, source: &str, byte: u8, approved: bool) -> InstalledRecord {
    let digests = BackendDigests {
        backend_sha256: Sha256Digest([byte; 32]),
        library_sha256: Sha256Digest([2; 32]),
    };
    let origin = BackendOrigin::Installed {
        source: source.into(),
        fixture: false,
    };
    InstalledRecord {
        kind: InstalledKind::Tool,
        id: id.into(),
        source: SourceIdentity::parse(source).unwrap().identity,
        artifact: None,
        process_digests: None,
        backend: Some(InstalledBackend {
            backend_sha256: digests.backend_sha256,
            library_sha256: digests.library_sha256,
            linux_user_namespaces: false,
            approval: approved.then(|| digests.approval(id, origin)),
        }),
        ..record(artifact("acme.proc", Runtime::Process, 3), false)
    }
}
fn approved(layout: &InstallLayout) -> Vec<String> {
    let bytes = std::fs::read(layout.state.join(RECORDS_FILE)).unwrap();
    let document: InstalledDocument = serde_json::from_slice(&bytes).unwrap();
    document
        .records
        .into_iter()
        .filter(|record| {
            let backend = record.backend.as_ref();
            record.approval.is_some() || backend.is_some_and(|b| b.approval.is_some())
        })
        .map(|record| record.id)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn untrusting_a_source_stops_its_backends_and_clears_their_approval() {
    for remove in [false, true] {
        let fixture = Fixture::new();
        let layout = fixture.layout();
        write_records(
            &layout,
            vec![
                tool("meter", USER, 1, true),
                // Installed while the source was trusted: nothing to clear.
                tool("plain", USER, 1, false),
                tool("other", OFFICIAL_SOURCES[0], 1, true),
                record(artifact("acme.proc", Runtime::Process, 3), true),
            ],
        );
        let runtime = fixture.open().await;
        runtime.load_installed().await;
        runtime.replace_sources(sources_with_user()).await.unwrap();
        runtime.set_trust(user(), true).await.unwrap();
        assert_eq!(*fixture.handoff.2.lock().unwrap(), Vec::<String>::new());

        let revoked = if remove {
            let official = sources_with_user().into_iter().take(3).collect();
            runtime.replace_sources(official).await.unwrap()
        } else {
            runtime.set_trust(user(), false).await.unwrap()
        };
        assert_eq!(revoked.approvals_cleared, ["tool.meter", "acme.proc"]);
        let stopped = ["tool.meter", "tool.plain", "acme.proc"];
        assert_eq!(revoked.stop_process, stopped);
        assert_eq!(*fixture.handoff.2.lock().unwrap(), stopped);
        assert_eq!(approved(&layout), ["other"]);
        let reports = runtime.executor().unwrap().load_reports();
        assert_eq!(status(&reports, "meter"), LoadStatus::ApprovalRequired);
        assert_eq!(status(&reports, "plain"), LoadStatus::ApprovalRequired);
        assert_eq!(status(&reports, "other"), LoadStatus::WebRescanned);

        // Trusting the source again restores no approval.
        if !remove {
            runtime.set_trust(user(), true).await.unwrap();
            assert_eq!(approved(&layout), ["other"]);
        }
        runtime.shutdown().await;
    }
}

#[test]
fn a_backend_is_approved_again_only_as_the_recorded_and_reviewed_one() {
    let root = tempfile::tempdir().unwrap();
    let layout = InstallLayout::new(
        root.path().join("state"),
        root.path().join("plugins"),
        root.path().join("tools"),
        root.path().join("overlays"),
        root.path().join("downloads"),
    )
    .unwrap();
    write_records(&layout, vec![tool("meter", USER, 1, false)]);
    let store = InstalledStore::open(layout.clone()).unwrap();
    assert_eq!(
        store.approve_backend("meter", Sha256Digest([9; 32])),
        Err(InstallError::BackendChanged("meter".into()))
    );
    assert!(
        store
            .approve_backend("absent", Sha256Digest([1; 32]))
            .is_err()
    );
    assert_eq!(store.generation(), 1);
    store
        .approve_backend("meter", Sha256Digest([1; 32]))
        .unwrap();
    assert_eq!(approved(&layout), ["meter"]);
    let expected = tool("meter", USER, 1, true);
    assert_eq!(store.snapshot().records, [expected]);
    // Plans reviewed before this decision are stale; repeating it is not one.
    store
        .approve_backend("meter", Sha256Digest([1; 32]))
        .unwrap();
    assert_eq!(store.generation(), 2);
    store.clear_approvals(&["tool.meter"]).unwrap();
    assert_eq!(approved(&layout), Vec::<String>::new());
}

//! What the start gate learns about a committed tool's backend, through the
//! real catalog stores.
use super::*;
use crate::{
    catalog::install::InstalledBackend,
    identity::ToolPackageIdentity,
    plugin::{
        BackendSource, Execution, LoadedPlugin,
        approval::ApprovalStore,
        backend::{BackendDigests, BackendOrigin},
        load_backend,
        test_support::write_backend_package,
    },
};

fn load(folder: &Path, source: &SourceIdentity) -> LoadedPlugin {
    load_backend(
        &semver::Version::parse("2.0.0-alpha.3").unwrap(),
        &ValidationSnapshot::default(),
        folder,
        &ToolPackageIdentity::new("meter"),
        BackendSource::Installed {
            source: source.as_str(),
            fixture: false,
            official: source.is_official(),
        },
    )
    .unwrap()
}

/// The record the installer commits for `loaded`, without an approval.
fn tool(loaded: &LoadedPlugin, source: &SourceIdentity) -> InstalledRecord {
    let digests = digests(loaded);
    InstalledRecord {
        kind: InstalledKind::Tool,
        id: "meter".into(),
        source: source.clone(),
        artifact: None,
        process_digests: None,
        backend: Some(InstalledBackend {
            backend_sha256: digests.backend_sha256,
            library_sha256: digests.library_sha256,
            linux_user_namespaces: false,
            approval: None,
        }),
        ..record(artifact("acme.proc", Runtime::Process, 3), false)
    }
}

fn digests(loaded: &LoadedPlugin) -> BackendDigests {
    let Execution::Process(process) = loaded.execution() else {
        panic!("a backend always runs in its own process");
    };
    process.backend().unwrap().digests()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backend_start_follows_the_current_record_and_source_policy() {
    let official = SourceIdentity::parse(OFFICIAL_SOURCES[0]).unwrap().identity;
    for source in [official, user()] {
        let fixture = Fixture::new();
        let folder = fixture.root.path().join("meter");
        write_backend_package(&folder, "meter", "meter.bin", b"library", "").unwrap();
        let loaded = load(&folder, &source);
        let mut installed = tool(&loaded, &source);
        let approve = source == user();
        if approve {
            let origin = BackendOrigin::Installed {
                source: USER.into(),
                fixture: false,
            };
            installed.backend.as_mut().unwrap().approval =
                Some(digests(&loaded).approval("meter", origin));
        }
        write_records(&fixture.layout(), vec![installed]);
        let runtime = Arc::new(fixture.open().await);
        let authority: Arc<dyn InstalledApprovals> = runtime.clone();
        let store = ApprovalStore::open(&fixture.config());
        store.attach_catalog(Arc::downgrade(&authority));
        let check = |loaded: &LoadedPlugin| {
            let Execution::Process(process) = loaded.execution() else {
                panic!("a backend always runs in its own process");
            };
            store
                .check(&loaded.manifest().id, process)
                .map(|_| ())
                .map_err(|failure| failure.code)
        };
        assert_eq!(check(&loaded), Ok(()), "{source:?}");

        // Another source with the same tool id and the same files.
        let other = SourceIdentity::parse("alice/other").unwrap().identity;
        assert!(check(&load(&folder, &other)).is_err(), "{source:?}");

        // A package that changed after the install, freshly loaded.
        write_backend_package(&folder, "meter", "meter.bin", b"changed", "").unwrap();
        assert!(check(&loaded).is_err(), "{source:?}");
        assert!(check(&load(&folder, &source)).is_err(), "{source:?}");
        write_backend_package(&folder, "meter", "meter.bin", b"library", "").unwrap();
        assert_eq!(check(&loaded), Ok(()), "{source:?}");

        runtime.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unapproved_backend_starts_only_while_its_source_is_trusted() {
    let fixture = Fixture::new();
    let folder = fixture.root.path().join("meter");
    write_backend_package(&folder, "meter", "meter.bin", b"library", "").unwrap();
    let loaded = load(&folder, &user());
    write_records(&fixture.layout(), vec![tool(&loaded, &user())]);
    let runtime = fixture.open().await;
    runtime.replace_sources(sources_with_user()).await.unwrap();
    let trusted = || runtime.recorded_backend("meter").unwrap().trusted;
    assert!(!trusted());
    runtime.set_trust(user(), true).await.unwrap();
    assert!(trusted());
    runtime.set_trust(user(), false).await.unwrap();
    assert!(!trusted());
    let absent = runtime.recorded_backend("other").unwrap_err();
    assert_eq!(absent.code, "approval_changed");
    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_untrusted_source_leaves_its_approved_backend_unable_to_start() {
    let fixture = Fixture::new();
    let folder = fixture.root.path().join("meter");
    write_backend_package(&folder, "meter", "meter.bin", b"library", "").unwrap();
    let loaded = load(&folder, &user());
    let mut installed = tool(&loaded, &user());
    let origin = BackendOrigin::Installed {
        source: USER.into(),
        fixture: false,
    };
    installed.backend.as_mut().unwrap().approval = Some(digests(&loaded).approval("meter", origin));
    write_records(&fixture.layout(), vec![installed]);
    let runtime = Arc::new(fixture.open().await);
    let authority: Arc<dyn InstalledApprovals> = runtime.clone();
    let store = ApprovalStore::open(&fixture.config());
    store.attach_catalog(Arc::downgrade(&authority));
    let check = || {
        let Execution::Process(process) = loaded.execution() else {
            panic!("a backend always runs in its own process");
        };
        store
            .check(&loaded.manifest().id, process)
            .map(|_| ())
            .map_err(|failure| failure.code)
    };
    runtime.replace_sources(sources_with_user()).await.unwrap();
    runtime.set_trust(user(), true).await.unwrap();
    assert_eq!(check(), Ok(()));
    runtime.set_trust(user(), false).await.unwrap();
    assert_eq!(check(), Err("approval_required".into()));
    // Approving the recorded backend again is enough to start it.
    let reviewed = digests(&loaded).backend_sha256;
    let installed = runtime.installed().unwrap();
    installed.approve_backend("meter", reviewed).unwrap();
    assert_eq!(check(), Ok(()));
    runtime.shutdown().await;
}

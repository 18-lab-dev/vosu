//! A tool's private backend in a real `vosu plugin-host`
//! (`docs/v2/tool-backends.md` "Every start is checked"): the production
//! approval gate and launcher run the testkit library from a tool package.

use std::sync::Arc;
use std::time::Duration;

use vosu_core::identity::ToolPackageIdentity;
use vosu_core::plugin::approval::{ApprovalStore, BACKEND_CHANGED};
use vosu_core::plugin::process::supervisor::{FailureReason, ProcessPhase};
use vosu_core::plugin::test_support::write_backend_package;
use vosu_core::plugin::{
    BackendSource, Execution, HostError, PluginInstanceId, ValidationSnapshot, load_backend,
};
use vosu_plugin_api::{FocusChanged, Message, vosu_opcode};

use super::support::artifacts::{Artifact, Staged, sha256};
use super::support::fixture::Fixture;
use super::support::host::{Host, wait_until};

const BOUND: Duration = Duration::from_secs(20);

#[test]
fn tool_backend_runs_once_approved_and_an_added_file_stops_its_automatic_restart() {
    let id = PluginInstanceId::new(1);
    let root = super::support::scratch();
    let folder = root.path().join("meter");
    let source = Artifact::Testkit.library();
    let name = source.file_name().unwrap().to_str().unwrap();
    write_backend_package(&folder, "meter", name, &std::fs::read(&source).unwrap(), "").unwrap();
    let library = folder.join("backend/lib").join(name);
    let staged = Staged {
        dir: folder.join("backend"),
        sha256: sha256(&library),
        library,
    };
    let fixture = Fixture::new(&root.path().join("receipts"));
    let focus = vosu_opcode::VOSU_OP_FOCUS_CHANGED as u32;
    fixture.control(&staged, "dispatch_abort", Some(focus), None);

    let store = Arc::new(ApprovalStore::open(&root.path().join("config")));
    let host = Host::gated(root.path(), Arc::clone(&store));
    let loaded = load_backend(
        &vosu::BUNDLE.version(),
        &ValidationSnapshot::default(),
        &folder,
        &ToolPackageIdentity::new("meter"),
        BackendSource::Local,
    )
    .unwrap();
    match host.create(1, &loaded) {
        Err(HostError::ProcessStartupFailed(failure)) => {
            assert_eq!(failure.code, "approval_required");
        }
        other => panic!("expected an approval refusal, got {other:?}"),
    }
    assert!(fixture.receipts("constructor").is_empty());

    let Execution::Process(process) = loaded.execution() else {
        panic!("a backend always runs in its own process");
    };
    let backend = process.backend().unwrap();
    store
        .approve_backend(
            backend
                .digests()
                .approval(backend.tool_id(), backend.origin().clone()),
        )
        .unwrap();
    let abort = |generation: usize| {
        let phase = || host.host.process_status(id).unwrap().phase;
        assert!(
            wait_until(BOUND, || fixture.receipts("create").len() == generation
                && phase() == ProcessPhase::Running),
            "generation {generation} never ran: {:?}",
            host.host.process_status(id)
        );
        host.dispatch(
            1,
            &Message::FocusChanged(FocusChanged {
                handle: 7,
                focused: true,
                foreground: None,
            }),
        )
        .unwrap();
    };
    {
        let _enter = host.enter();
        host.host.restart_process_instance(id).unwrap();
    }
    // Unchanged files restart by themselves after a real crash.
    abort(1);
    // The running backend does not notice; its next start does.
    assert!(wait_until(BOUND, || fixture.receipts("create").len() == 2));
    std::fs::write(staged.dir.join("lib/extra.bin"), b"").unwrap();
    abort(2);
    let status = || host.host.process_status(id).unwrap();
    assert!(
        wait_until(BOUND, || status().phase == ProcessPhase::Failed),
        "{:?}",
        status()
    );
    match status().last_failure {
        Some(FailureReason::Startup(failure)) => assert_eq!(failure.code, BACKEND_CHANGED),
        other => panic!("expected a refused start, got {other:?}"),
    }
    assert_eq!(fixture.receipts("create").len(), 2);
}

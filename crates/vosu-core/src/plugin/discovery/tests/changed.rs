//! A tracked process observed under another name or executable.

use super::*;

/// Discovery forwards an in-place `exec` as a change, but not Linux marking
/// a running executable deleted, as an update or a cleaned folder does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_exec_reoffers_an_unidentified_process_but_a_deleted_file_does_not() {
    let (_log_dir, host) = test_host(
        Handle::current(),
        Arc::new(focus::SyntheticForegroundSource::new(None)),
    );
    let events = create_session_instance(
        &host,
        PluginInstanceId(0),
        "vosu.testkit.exec",
        &["osu!.exe"],
    );
    let mut tracked = HashMap::new();
    let mut pending_exits = HashMap::new();
    let mut observe = |name: &str, path: &str| {
        let mut record = test_process(610, name);
        record.path = path.to_owned();
        apply_appeared(&host, &mut tracked, &mut pending_exits, record);
    };
    observe("loader.exe", "/opt/loader");
    observe("loader.exe", "/opt/loader (deleted)");
    observe("osu!.exe", "/opt/osu!.exe");
    let first = expect_attached(&events, 610);
    expect_focus(&events, first.handle);
    observe("osu!.exe", "/opt/osu!.exe (deleted)");
    observe("osu!.exe", "/opt/other/osu!.exe");
    host.process_exited(610);
    let detached = expect_detached(&events, first.handle);
    assert_eq!(detached.reason, vosu_plugin_api::DetachReason::Exited);
}

#[test]
fn a_deleted_marker_is_not_another_program() {
    assert_eq!(program("/opt/osu! (deleted)"), program("/opt/osu!"));
    assert_ne!(
        program("/opt/osu!.AppImage"),
        program("/tmp/.mount_osu/usr/bin/osu!")
    );
}

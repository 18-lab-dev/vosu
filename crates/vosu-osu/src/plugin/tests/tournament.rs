use super::*;
#[test]
fn tournament_manager_is_stable_priority_even_when_x64_and_not_foreground() {
    let folder = tempfile::tempdir().unwrap();
    install(folder.path(), "bass.dll", "");
    // Wine's loader proves it on Linux, the client's own files on Windows.
    for (platform, executable) in [
        (Platform::Linux, "wine-preloader"),
        (Platform::Windows, "osu!.exe"),
    ] {
        let (plugin, _data) = hermetic(RecordingHost::default(), platform);
        let mut message = attached(91, 0, "osu!", Bitness::X64);
        message.argv = Some(vec!["osu!.exe".into(), "--tournament".into()]);
        message.path = Some(
            folder
                .path()
                .join(executable)
                .to_string_lossy()
                .into_owned(),
        );
        plugin
            .dispatch(Message::SessionAttached(message), 0)
            .unwrap();
        plugin.join_background_lookups();
        let sent = plugin.host.sent();
        let identified = identify_for(&sent, 91);
        assert_eq!(identified.variant, "stable");
        assert!(identified.focus_priority);
        let session = plugin.state.lock().unwrap().sessions[&91].clone();
        assert!(session.is_tournament_manager());
        assert_eq!(session.client, ClientType::Stable);
        plugin
            .dispatch(
                Message::SessionDetached(SessionDetached {
                    handle: 91,
                    reason: DetachReason::Exited,
                }),
                0,
            )
            .unwrap();
        assert!(session.lifecycle_token().is_cancelled());
        plugin.join_background_session_detaches();
        assert!(plugin.state.lock().unwrap().sessions.is_empty());
    }
}

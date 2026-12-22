//! Candidates that only look like osu!: which become sessions, which are
//! declined, and what that costs in looks, timers and log lines.

use vosu_plugin_api::{TimerCancel, TimerSet};

use super::super::confirmation::MAX_LOOKS;
use super::*;

type Plugin = OsuPlugin<RecordingHost, OfflineGenerator>;

fn attach(plugin: &Plugin, message: SessionAttached) {
    plugin
        .dispatch(Message::SessionAttached(message), 0)
        .unwrap();
    plugin.join_background_lookups();
}

/// The candidate's timer fires, and the look it starts finishes.
fn fire(plugin: &Plugin, handle: u64) {
    plugin
        .dispatch(Message::TimerFired(TimerFired { timer: handle }), 0)
        .unwrap();
    plugin.join_background_lookups();
}

fn detach(plugin: &Plugin, handle: u64) {
    plugin
        .dispatch(
            Message::SessionDetached(SessionDetached {
                handle,
                reason: DetachReason::Exited,
            }),
            0,
        )
        .unwrap();
}

fn count(sent: &[Message], matches: impl Fn(&Message) -> bool) -> usize {
    sent.iter().filter(|message| matches(message)).count()
}

fn identified(message: &Message) -> bool {
    matches!(message, Message::SessionIdentify(_))
}

fn declined(message: &Message) -> bool {
    matches!(message, Message::SessionDecline(_))
}

fn logged(message: &Message) -> bool {
    matches!(message, Message::LogRecord(_))
}

/// The case that disturbed a live game: a shell copied to `osu!` beside an
/// empty `osu.Game.dll`. It never identifies, and costs a bounded number of
/// looks, one timer and one log line.
#[test]
fn a_lookalike_never_identifies_and_is_declined_with_one_log_line() {
    let (plugin, _data) = hermetic(RecordingHost::default(), Platform::Linux);
    let folder = tempfile::tempdir().unwrap();
    install(folder.path(), "osu.Game.dll", "");
    attach(&plugin, native(1, folder.path()));
    assert_eq!(
        plugin.host.sent(),
        [Message::TimerSet(TimerSet {
            timer: 1,
            interval_ms: Some(500)
        })]
    );
    for _ in 2..MAX_LOOKS {
        fire(&plugin, 1);
    }
    assert_eq!(plugin.host.sent().len(), 1, "retries are silent");
    fire(&plugin, 1);
    let sent = plugin.host.sent();
    assert_eq!(count(&sent, identified), 0);
    assert_eq!(count(&sent, logged), 1);
    assert_eq!(
        sent.last(),
        Some(&Message::SessionDecline(SessionDecline { handle: 1 }))
    );
    assert!(sent.contains(&Message::TimerCancel(TimerCancel { timer: 1 })));
    assert!(plugin.state.lock().unwrap().sessions.is_empty());

    // A fire already queued when the timer was cancelled changes nothing.
    fire(&plugin, 1);
    let after = plugin.host.sent();
    assert_eq!((count(&after, declined), count(&after, logged)), (1, 1));
}

/// Native programs with Wine's names, and Wine's own osu! helpers.
#[test]
fn neither_a_native_osu_exe_nor_a_wine_helper_is_a_client() {
    let folder = tempfile::tempdir().unwrap();
    let mut native_exe = native(1, folder.path());
    native_exe.name = Some("osu!.exe".to_owned());
    let mut installer = attached(1, 0, "osu!install.exe", Bitness::X86);
    installer.path = Some(
        folder
            .path()
            .join("wine-preloader")
            .to_string_lossy()
            .into_owned(),
    );
    for message in [native_exe, installer] {
        let (plugin, _data) = hermetic(RecordingHost::default(), Platform::Linux);
        attach(&plugin, message);
        for _ in 1..MAX_LOOKS {
            fire(&plugin, 1);
        }
        let sent = plugin.host.sent();
        assert_eq!((count(&sent, identified), count(&sent, declined)), (0, 1));
    }
}

/// A client is a session at the first look, before any memory is read: one
/// that vosu may not read still shows up.
#[test]
fn a_real_client_identifies_at_once_without_reading_memory() {
    let lazer = tempfile::tempdir().unwrap();
    install_lazer(lazer.path(), "2099.1.0");
    let stable = tempfile::tempdir().unwrap();
    install(stable.path(), "osu!auth.dll", "");
    let windows = |folder: &Path, bitness| {
        let mut message = attached(1, 0, "osu!.exe", bitness);
        message.path = Some(folder.join("osu!.exe").to_string_lossy().into_owned());
        message
    };
    for (platform, message, variant, version) in [
        // AppImage, extracted and packaged layouts all look like this.
        (
            Platform::Linux,
            native(1, lazer.path()),
            "lazer",
            "2099.1.0",
        ),
        (
            Platform::Linux,
            attached(1, 0, "osu!.exe", Bitness::X64),
            "stable",
            "",
        ),
        (
            Platform::Windows,
            windows(lazer.path(), Bitness::X64),
            "lazer",
            "2099.1.0",
        ),
        (
            Platform::Windows,
            windows(stable.path(), Bitness::X86),
            "stable",
            "",
        ),
    ] {
        let (plugin, _data) = hermetic(RecordingHost::default(), platform);
        attach(&plugin, message);
        let sent = plugin.host.sent();
        let identify = identify_for(&sent, 1);
        assert_eq!(
            (identify.variant.as_str(), identify.version.as_str()),
            (variant, version)
        );
        assert!(
            matches!(sent.first(), Some(Message::SessionIdentify(_))),
            "{platform:?} {variant}: {:?}",
            sent.first()
        );
    }
}

/// The files appear while the candidate waits: a client still unpacking.
#[test]
fn a_client_that_is_still_unpacking_identifies_once_its_files_are_there() {
    let (plugin, _data) = hermetic(RecordingHost::default(), Platform::Linux);
    let folder = tempfile::tempdir().unwrap();
    attach(&plugin, native(1, folder.path()));
    install(folder.path(), "osu!.deps.json", r#"{"librar"#);
    fire(&plugin, 1);
    assert_eq!(count(&plugin.host.sent(), identified), 0);
    install_lazer(folder.path(), "2099.1.0");
    fire(&plugin, 1);
    let sent = plugin.host.sent();
    assert_eq!(identify_for(&sent, 1).version, "2099.1.0");
    assert_eq!(count(&sent, declined), 0);
    assert!(sent.contains(&Message::TimerCancel(TimerCancel { timer: 1 })));
}

/// A fork's version may be unknown to vosu; it is still the game.
#[test]
fn a_fork_without_a_canonical_version_is_a_session() {
    let (plugin, _data) = hermetic(RecordingHost::default(), Platform::Linux);
    let folder = tempfile::tempdir().unwrap();
    install(
        folder.path(),
        "osu!.deps.json",
        r#"{"libraries":{"osu!/1.0.0":{}}}"#,
    );
    attach(&plugin, native(1, folder.path()));
    let sent = plugin.host.sent();
    let identify = identify_for(&sent, 1);
    assert_eq!(identify.variant, "lazer");
    assert_eq!(identify.version, "");
    assert!(logged(&sent[0]), "the reason is logged before identifying");
}

/// Stable under Wine and a native lazer side by side: each keeps its own
/// variant, whichever came first.
#[test]
fn lazer_beside_stable_is_still_lazer() {
    let folder = tempfile::tempdir().unwrap();
    install_lazer(folder.path(), "2099.1.0");
    for (stable, lazer) in [(1, 2), (2, 1)] {
        let (plugin, _data) = hermetic(RecordingHost::default(), Platform::Linux);
        for handle in [1, 2] {
            attach(
                &plugin,
                if handle == stable {
                    attached(handle, 0, "osu!.exe", Bitness::X86)
                } else {
                    native(handle, folder.path())
                },
            );
        }
        let sent = plugin.host.sent();
        assert_eq!(identify_for(&sent, stable).variant, "stable");
        assert_eq!(identify_for(&sent, lazer).variant, "lazer");
    }
}

/// No path fact: vosu can't tell. The offer stays hidden and unanswered, so
/// core reports it; the plugin adds no line of its own.
#[test]
fn a_candidate_that_cannot_be_looked_at_stays_hidden() {
    let (plugin, _data) = hermetic(RecordingHost::default(), Platform::Windows);
    let mut message = attached(1, 0, "osu!.exe", Bitness::X86);
    message.path = Some(String::new());
    attach(&plugin, message);
    for _ in 1..MAX_LOOKS {
        fire(&plugin, 1);
    }
    let sent = plugin.host.sent();
    assert_eq!(count(&sent, identified), 0);
    assert_eq!(count(&sent, declined), 0);
    assert_eq!(count(&sent, logged), 0);
    assert!(sent.contains(&Message::TimerCancel(TimerCancel { timer: 1 })));
    assert!(plugin.state.lock().unwrap().candidates.is_empty());
}

#[test]
fn a_candidate_that_exits_is_forgotten_without_a_log_line() {
    let (plugin, _data) = hermetic(RecordingHost::default(), Platform::Linux);
    let folder = tempfile::tempdir().unwrap();
    attach(&plugin, native(1, folder.path()));
    detach(&plugin, 1);
    // The files turning up now must not resurrect the handle.
    install_lazer(folder.path(), "2099.1.0");
    fire(&plugin, 1);
    let sent = plugin.host.sent();
    assert!(sent.contains(&Message::TimerCancel(TimerCancel { timer: 1 })));
    assert_eq!(
        count(&sent, |message| identified(message)
            || declined(message)
            || logged(message)),
        0
    );
    let state = plugin.state.lock().unwrap();
    assert!(state.candidates.is_empty() && state.sessions.is_empty());
}

/// Review #5: without a timer (the per-plugin cap) nothing would ever look
/// again, so the first look decides.
#[test]
fn a_refused_timer_settles_on_the_first_look() {
    #[derive(Default, Clone)]
    struct RefusingTimerHost(RecordingHost);
    impl HostServices for RefusingTimerHost {
        fn send(&self, message: &Message, correlation_id: u64) -> vosu_status {
            if matches!(message, Message::TimerSet(_)) {
                return vosu_status::VOSU_ERR_INVALID_ARGUMENT;
            }
            self.0.send(message, correlation_id)
        }
    }
    let (plugin, _data) = hermetic(RefusingTimerHost::default(), Platform::Linux);
    let folder = tempfile::tempdir().unwrap();
    plugin
        .dispatch(Message::SessionAttached(native(1, folder.path())), 0)
        .unwrap();
    plugin.join_background_lookups();
    let sent = plugin.host.0.sent();
    assert_eq!((count(&sent, declined), count(&sent, logged)), (1, 1));
    assert!(plugin.state.lock().unwrap().candidates.is_empty());
}

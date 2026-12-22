//! Processes a plugin has not identified: what the game being played, the
//! API and the dashboard see of them, and what happens when such a process
//! turns into another program in place.

use std::sync::mpsc::Receiver;
use std::time::Duration;

use vosu_plugin_api::DetachReason;
use vosu_plugin_testkit::session::{OnAttach, SessionEvent, SessionPluginConfig};

use super::helpers::{RECV_TIMEOUT, create_session_instance, test_host, test_process};
use crate::plugin::host::*;

fn next(events: &Receiver<SessionEvent>) -> SessionEvent {
    events.recv_timeout(RECV_TIMEOUT).expect("a session event")
}

fn attached(events: &Receiver<SessionEvent>) -> vosu_plugin_api::SessionAttached {
    match next(events) {
        SessionEvent::Attached(attached) => attached,
        other => panic!("expected Attached, got {other:?}"),
    }
}

fn focused(events: &Receiver<SessionEvent>, handle: u64) -> bool {
    match next(events) {
        SessionEvent::Focus(focus) if focus.handle == handle => focus.focused,
        other => panic!("expected Focus for {handle}, got {other:?}"),
    }
}

fn detached(events: &Receiver<SessionEvent>, handle: u64) -> DetachReason {
    match next(events) {
        SessionEvent::Detached(detached) if detached.handle == handle => detached.reason,
        other => panic!("expected Detached for {handle}, got {other:?}"),
    }
}

fn focus_of(host: &PluginHost) -> Option<FocusKey> {
    host.focus.lock().unwrap().focused()
}

fn ignoring() -> SessionPluginConfig {
    SessionPluginConfig {
        on_attach: OnAttach::Ignore,
        ..Default::default()
    }
}

/// While a game is played, a second real client starts and exits again (a
/// beatmap opened from the desktop does exactly that). A lower PID makes it
/// the winner of every tie-break, yet the first session hears nothing at
/// all: its next event is the marker at the end.
#[test]
fn a_second_client_coming_and_going_never_touches_the_focused_game() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _enter = runtime.enter();
    let (_logs, host) = test_host(runtime.handle().clone());
    let game = create_session_instance(
        &host,
        PluginInstanceId::new(1),
        "testkit.focus.steady.game",
        &["game.exe"],
        SessionPluginConfig::default(),
    );
    let other = create_session_instance(
        &host,
        PluginInstanceId::new(2),
        "testkit.focus.steady.other",
        &["other.exe"],
        SessionPluginConfig::default(),
    );
    host.process_appeared(test_process(500, "game.exe"));
    let playing = attached(&game).handle;
    assert!(focused(&game, playing));

    for pid in [100, 900] {
        host.process_appeared(test_process(pid, "other.exe"));
        let second = attached(&other).handle;
        assert!(!focused(&other, second), "a newcomer never takes focus");
        assert_eq!(focus_of(&host), Some(FocusKey(playing)));
        host.process_exited(pid);
        assert_eq!(detached(&other, second), DetachReason::Exited);
        assert_eq!(focus_of(&host), Some(FocusKey(playing)));
    }
    host.process_exited(500);
    assert_eq!(detached(&game, playing), DetachReason::Exited);
}

/// An offer its plugin never answers is invisible: not in the API, never
/// focused even when it is alone or came first, and on the dashboard only
/// once it has stayed unidentified past the limit.
#[test]
fn an_unidentified_process_is_no_session_and_never_focused() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _enter = runtime.enter();
    let (_logs, host) = test_host(runtime.handle().clone());
    let lookalike = create_session_instance(
        &host,
        PluginInstanceId::new(1),
        "testkit.candidate.lookalike",
        &["lookalike.exe"],
        ignoring(),
    );
    let game = create_session_instance(
        &host,
        PluginInstanceId::new(2),
        "testkit.candidate.game",
        &["game.exe"],
        SessionPluginConfig::default(),
    );
    host.process_appeared(test_process(100, "lookalike.exe"));
    attached(&lookalike);
    assert_eq!(focus_of(&host), None);
    assert!(host.api_state_source().sessions().unwrap().is_empty());
    assert!(host.diagnostic_sessions().is_empty());

    host.process_appeared(test_process(200, "game.exe"));
    let playing = attached(&game).handle;
    assert!(focused(&game, playing));
    assert_eq!(host.api_state_source().sessions().unwrap().len(), 1);

    host.sessions
        .lock()
        .unwrap()
        .sweep_identification_timeouts(Instant::now() + Duration::from_secs(5));
    let shown: Vec<_> = host
        .diagnostic_sessions()
        .into_iter()
        .map(|session| (session.pid, session.state))
        .collect();
    assert_eq!(shown[0], (100, "found, but can't be read"));
    assert_eq!(shown.len(), 2);
    assert_eq!(focus_of(&host), Some(FocusKey(playing)));

    host.process_exited(100);
    assert_eq!(focus_of(&host), Some(FocusKey(playing)));
    assert_eq!(host.diagnostic_sessions().len(), 1);
    assert!(game.try_recv().is_err(), "the game heard nothing");
}

/// An AppImage launcher execs the game in place: the same process, new
/// facts. An unanswered or declined offer is made again with them; an
/// identified session keeps its handle.
#[test]
fn a_process_that_becomes_another_program_is_offered_again() {
    for (on_attach, plugin, retired) in [
        (
            OnAttach::Ignore,
            "testkit.changed.pending",
            DetachReason::Superseded,
        ),
        (
            OnAttach::Decline,
            "testkit.changed.declined",
            DetachReason::Declined,
        ),
    ] {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _enter = runtime.enter();
        let (_logs, host) = test_host(runtime.handle().clone());
        let events = create_session_instance(
            &host,
            PluginInstanceId::new(1),
            plugin,
            &["game.exe"],
            SessionPluginConfig {
                on_attach,
                ..Default::default()
            },
        );
        host.process_appeared(test_process(100, "game.exe"));
        let first = attached(&events);
        if on_attach == OnAttach::Decline {
            assert_eq!(detached(&events, first.handle), retired);
        }
        let mut changed = test_process(100, "game.exe");
        changed.path = "/mount/bin/game.exe".to_owned();
        host.process_changed(changed);
        if on_attach == OnAttach::Ignore {
            assert_eq!(detached(&events, first.handle), retired);
        }
        let second = attached(&events);
        assert_ne!(second.handle, first.handle);
        assert_eq!(second.path.as_deref(), Some("/mount/bin/game.exe"));
    }

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _enter = runtime.enter();
    let (_logs, host) = test_host(runtime.handle().clone());
    let events = create_session_instance(
        &host,
        PluginInstanceId::new(1),
        "testkit.changed.identified",
        &["game.exe"],
        SessionPluginConfig::default(),
    );
    host.process_appeared(test_process(100, "game.exe"));
    let session = attached(&events).handle;
    assert!(focused(&events, session));
    host.process_changed(test_process(100, "renamed.exe"));
    assert_eq!(focus_of(&host), Some(FocusKey(session)));
    host.process_exited(100);
    assert_eq!(detached(&events, session), DetachReason::Exited);
}

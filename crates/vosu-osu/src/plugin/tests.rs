use std::io;
use std::path::Path;
use std::sync::OnceLock;

use vosu_osu_model::launch::InstanceSettings;
use vosu_osu_reader::memory::lazer_loader::{GenerationFuture, GenerationIdentity};
use vosu_plugin_api::{Bitness, DetachReason, SessionIdentify};

use super::*;
mod client_files;
mod confirmation;
mod import_actions;
mod tournament;
use client_files::{install, install_lazer};

#[derive(Default, Clone)]
struct RecordingHost {
    sent: Arc<Mutex<Vec<Message>>>,
}

impl HostServices for RecordingHost {
    fn send(&self, message: &Message, _correlation_id: u64) -> vosu_status {
        self.sent.lock().unwrap().push(message.clone());
        vosu_status::VOSU_OK
    }
}

impl RecordingHost {
    fn sent(&self) -> Vec<Message> {
        self.sent.lock().unwrap().clone()
    }
}

/// Always fails, immediately: every test here that reaches the lazer
/// offset resolver (P4) uses this rather than a real lazer install or
/// network access ("use an offline generator").
#[derive(Clone)]
struct OfflineGenerator;

impl OffsetGenerator for OfflineGenerator {
    fn generate<'a>(
        &'a self,
        _executable_root: &'a Path,
        _version: &'a str,
        _cancel: &'a tokio_util::sync::CancellationToken,
    ) -> GenerationFuture<'a> {
        Box::pin(async { Err(io::Error::new(io::ErrorKind::NotFound, "offline")) })
    }
}

/// Every production test constructs its `OsuPlugin` through this
/// helper rather than `OsuPlugin::new`: the injected resolver is pure
/// path arithmetic, so no test ever performs a real `/proc`/env-var
/// read through `classify::resolve_root` (review #7), and the
/// injected `OfflineGenerator` means no test ever performs a real
/// lazer offset generation. A candidate lookup's own `/proc/<pid>/root`
/// read (review #4) is a deliberate, separate, bounded syscall this does
/// not (and should not) suppress; tests that reach it use `pid: 0`, which
/// never names a real process, so only the test's own folder is read.
/// Returns the `TempDir`
/// guard alongside the plugin (P3 review #6): the caller must keep it
/// bound for the test's duration, or its directory is deleted while the
/// plugin still references it.
fn hermetic<H: HostServices + Send + Sync + Clone + 'static>(
    host: H,
    platform: Platform,
) -> (OsuPlugin<H, OfflineGenerator>, tempfile::TempDir) {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let plugin = OsuPlugin::with_generator(
        host,
        platform,
        test_root_resolver,
        data_dir.path().to_owned(),
        OfflineGenerator,
    );
    (plugin, data_dir)
}

#[test]
fn capture_runtime_uses_one_scheduler_worker() {
    let (plugin, _data_dir) = hermetic(RecordingHost::default(), Platform::Windows);
    assert_eq!(plugin.runtime_handle.metrics().num_workers(), 1);
}

fn test_root_resolver(_pid: u32, path: Option<&Path>, _command_line: Option<&str>) -> PathBuf {
    path.and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

/// A process under Wine: with a stable name and `Platform::Linux`, a client
/// from its facts alone.
fn attached(handle: u64, pid: u32, name: &str, bitness: Bitness) -> SessionAttached {
    SessionAttached {
        session: "vosu.osu".to_owned(),
        handle,
        generation: 1,
        pid,
        bitness,
        name: Some(name.to_owned()),
        path: Some("/wine/bin/wine-preloader".to_owned()),
        command_line: None,
        argv: Some(Vec::new()),
    }
}

/// A native process called `osu!` started from `folder`.
fn native(handle: u64, folder: &Path) -> SessionAttached {
    let mut message = attached(handle, 0, "osu!", Bitness::X64);
    message.path = Some(folder.join("osu!").to_string_lossy().into_owned());
    message
}

/// The single `SessionIdentify` for `handle` among `sent` (panics if
/// there is not exactly one): identify/decline tests also see
/// `TimerSet` or `LogRecord` messages in the same `sent` log, so assertions key on message shape
/// rather than position.
fn identify_for(sent: &[Message], handle: u64) -> &SessionIdentify {
    let mut matches = sent.iter().filter_map(|message| match message {
        Message::SessionIdentify(identify) if identify.handle == handle => Some(identify),
        _ => None,
    });
    let identify = matches
        .next()
        .unwrap_or_else(|| panic!("no SessionIdentify for handle {handle} in {sent:?}"));
    assert!(
        matches.next().is_none(),
        "more than one SessionIdentify for handle {handle} in {sent:?}"
    );
    identify
}

/// Bounded poll (never an unbounded sleep: it panics past the deadline)
/// for a condition that becomes true once a task `register_session`
/// spawned onto the plugin's own runtime actually runs: spawning a task
/// has no synchronous completion signal a plain `#[test]` (no executor
/// of its own) can wait on any other way.
fn wait_until(mut condition: impl FnMut() -> bool, what: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        #[expect(
            clippy::disallowed_methods,
            reason = "bounded by `deadline` above (panics past it), the only portable way a plain #[test] can wait for a task spawned onto the plugin's own runtime"
        )]
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn decline_is_sent_before_any_identify() {
    let host = RecordingHost::default();
    let (plugin, _data_dir) = hermetic(host, Platform::Windows);
    let mut message = attached(1, 100, "osu!.exe", Bitness::X86);
    message.argv = None;
    message.command_line = Some("osu!.exe --debug-client-id=1".to_owned());
    plugin
        .dispatch(Message::SessionAttached(message), 0)
        .unwrap();

    assert_eq!(
        plugin.host.sent(),
        vec![Message::SessionDecline(SessionDecline { handle: 1 })]
    );
}

/// Review #3: a detach landing inside `identify_session` must not leave
/// the session registered. A fake host whose `send` immediately dispatches
/// `SESSION_DETACHED` back into the same plugin, from inside the
/// `SessionIdentify` send itself, reproduces the interleaving the
/// host's concurrent worker pool could otherwise produce.
#[test]
fn detach_racing_identify_never_leaves_a_session() {
    #[derive(Default, Clone)]
    struct ReentrantHost {
        sent: Arc<Mutex<Vec<Message>>>,
        plugin: Arc<OnceLock<std::sync::Weak<OsuPlugin<ReentrantHost, OfflineGenerator>>>>,
    }
    impl HostServices for ReentrantHost {
        fn send(&self, message: &Message, _correlation_id: u64) -> vosu_status {
            self.sent.lock().unwrap().push(message.clone());
            if let Message::SessionIdentify(identify) = message
                && let Some(plugin) = self.plugin.get().and_then(std::sync::Weak::upgrade)
            {
                plugin
                    .dispatch(
                        Message::SessionDetached(SessionDetached {
                            handle: identify.handle,
                            reason: DetachReason::Exited,
                        }),
                        0,
                    )
                    .unwrap();
            }
            vosu_status::VOSU_OK
        }
    }

    let (plugin, _data_dir) = hermetic(ReentrantHost::default(), Platform::Linux);
    let plugin = Arc::new(plugin);
    plugin
        .host
        .plugin
        .set(Arc::downgrade(&plugin))
        .unwrap_or_else(|_| panic!("set once"));

    // A named attach: identifies inline, synchronously re-entering
    // `handle_detached` from inside `send`.
    plugin
        .dispatch(
            Message::SessionAttached(attached(1, 100, "osu!.exe", Bitness::X86)),
            0,
        )
        .unwrap();

    assert!(!plugin.state.lock().unwrap().live_handles.contains(&1));
    assert!(!plugin.state.lock().unwrap().sessions.contains_key(&1));
}

/// P3 review #4: a `SESSION_DETACHED` that arrives before its own
/// `SESSION_ATTACHED` (a `WorkerPool` reordering, not a real host
/// sequence) must not leak `live_handles` forever.
#[test]
fn detached_before_attached_does_not_leak_live_handles() {
    let host = RecordingHost::default();
    let (plugin, _data_dir) = hermetic(host, Platform::Linux);

    plugin
        .dispatch(
            Message::SessionDetached(SessionDetached {
                handle: 1,
                reason: DetachReason::Lost,
            }),
            0,
        )
        .unwrap();
    assert!(
        plugin
            .state
            .lock()
            .unwrap()
            .detached_before_attached
            .contains(&1)
    );
    assert!(!plugin.state.lock().unwrap().live_handles.contains(&1));

    plugin
        .dispatch(
            Message::SessionAttached(attached(1, 0, "osu!.exe", Bitness::X86)),
            0,
        )
        .unwrap();
    // The record is consumed by the attach, not left behind, and the
    // handle is never inserted into `live_handles` — nothing will
    // ever remove it, since no further `SESSION_DETACHED` is coming.
    assert!(
        !plugin
            .state
            .lock()
            .unwrap()
            .detached_before_attached
            .contains(&1)
    );
    assert!(!plugin.state.lock().unwrap().live_handles.contains(&1));
}

/// `AttachFacts::from_attached` decodes `argv` into the settings a
/// later session carries forward (P4's session map), even though
/// `SESSION_IDENTIFY` itself has no settings fields on the wire.
#[test]
fn from_attached_decodes_spectator_settings_from_argv() {
    let facts = AttachFacts::from_attached_with(
        &SessionAttached {
            session: "vosu.osu".to_owned(),
            handle: 1,
            generation: 1,
            pid: 1,
            bitness: Bitness::X86,
            name: Some("osu!.exe".to_owned()),
            path: None,
            command_line: None,
            argv: Some(vec![
                "/opt/osu!/osu!".to_owned(),
                "--spectateclient=7".to_owned(),
            ]),
        },
        test_root_resolver,
    );
    let InstanceSettings {
        tournament_ipc_id, ..
    } = facts
        .args
        .as_ref()
        .map(vosu_osu_reader::discovery::instance_settings)
        .unwrap();
    assert_eq!(tournament_ipc_id, Some(7.0));
}

/// P4 acceptance: a stable identify registers a session but never
/// starts a resolver.
#[test]
fn stable_identify_registers_a_session_without_a_resolver() {
    let host = RecordingHost::default();
    let (plugin, _data_dir) = hermetic(host, Platform::Linux);
    plugin
        .dispatch(
            Message::SessionAttached(attached(1, 0, "osu!.exe", Bitness::X86)),
            0,
        )
        .unwrap();
    assert_eq!(identify_for(&plugin.host.sent(), 1).variant, "stable");
    let session = plugin
        .state
        .lock()
        .unwrap()
        .sessions
        .get(&1)
        .cloned()
        .expect("stable identify must register a session");
    assert_eq!(session.client, ClientType::Stable);
    assert!(session.lazer_offsets().is_none());
}

/// P4 acceptance: one resolver per lazer session, and detach joins it
/// (ported from `src/instance/tests.rs`'s
/// `lazer_discovery_starts_one_resolver_and_shutdown_joins_it`: the 1.x
/// original asserted the resolver task was `Some` after discovery, and
/// `None` plus cancelled after the join — P4 review #4).
#[test]
fn lazer_identify_starts_one_resolver_and_detach_joins_it() {
    let host = RecordingHost::default();
    let (plugin, data_dir) = hermetic(host, Platform::Linux);
    install_lazer(data_dir.path(), "2099.1.0");
    plugin
        .dispatch(Message::SessionAttached(native(1, data_dir.path())), 0)
        .unwrap();
    plugin.join_background_lookups();
    assert_eq!(identify_for(&plugin.host.sent(), 1).variant, "lazer");

    let session = plugin
        .state
        .lock()
        .unwrap()
        .sessions
        .get(&1)
        .cloned()
        .expect("lazer identify must register a session");
    wait_until(
        || session.resolver_is_some(),
        "a lazer identify to actually start a resolver task, not just register a session",
    );

    plugin
        .dispatch(
            Message::SessionDetached(SessionDetached {
                handle: 1,
                reason: DetachReason::Exited,
            }),
            0,
        )
        .unwrap();
    // Cancellation is synchronous: `install_lazer_offsets` is refused
    // immediately, before the join even runs.
    assert!(!session.install_lazer_offsets(Arc::new(
        vosu_osu_reader::memory::lazer_offsets::LazerOffsets::embedded().unwrap()
    )));
    assert!(!plugin.state.lock().unwrap().sessions.contains_key(&1));

    plugin.join_background_session_detaches();
    assert!(
        !session.resolver_is_some(),
        "the join must actually take the resolver task, not merely cancel it"
    );
    assert!(session.lifecycle_token().is_cancelled());
}

/// P4 acceptance: `destroy` (here, dropping the plugin) shuts every
/// still-live session down within the grace period — not merely cancels
/// it, but actually joins the resolver task (P4 review #4). The session
/// Arc is cloned out before the drop so its state (held alive by the
/// clone) can still be inspected afterward, even though `Drop` has
/// already removed it from the plugin's own map.
#[test]
fn destroy_joins_every_live_sessions_resolver_within_the_grace_period() {
    let host = RecordingHost::default();
    let (plugin, data_dir) = hermetic(host, Platform::Linux);
    install_lazer(data_dir.path(), "2099.1.0");
    plugin
        .dispatch(Message::SessionAttached(native(1, data_dir.path())), 0)
        .unwrap();
    plugin.join_background_lookups();
    assert_eq!(identify_for(&plugin.host.sent(), 1).variant, "lazer");

    let session = plugin
        .state
        .lock()
        .unwrap()
        .sessions
        .get(&1)
        .cloned()
        .expect("lazer identify must register a session");
    wait_until(
        || session.resolver_is_some(),
        "a lazer identify to actually start a resolver task before destroy",
    );

    // Never detached: still live when the plugin (and so the session) is
    // destroyed.
    let started = std::time::Instant::now();
    drop(plugin);
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "destroy must stay within its grace period, took {elapsed:?}"
    );
    assert!(
        !session.resolver_is_some(),
        "destroy must actually join the resolver task, not just cancel it"
    );
    assert!(session.lifecycle_token().is_cancelled());
}

/// P4 review #2: a lazer-version-lookup thread that only now finishes
/// (after `destroy` already cleared `live_handles`, or for a handle that
/// was never attached at all) must register no session — exactly the
/// check `destroy` relies on to close its own race.
#[test]
fn register_session_refuses_a_handle_that_is_not_live() {
    let host = RecordingHost::default();
    let (plugin, _data_dir) = hermetic(host, Platform::Windows);
    assert!(plugin.state.lock().unwrap().live_handles.is_empty());
    let identified = Identified {
        client: ClientType::Lazer,
        settings: InstanceSettings {
            tournament_spectator: false,
            tournament_ipc_id: None,
            devserver_endpoint: None,
        },
        root: PathBuf::new(),
        executable_root: PathBuf::new(),
        pid: 0,
        generation: 1,
        bitness: Bitness::X64,
    };
    register_session(
        &plugin.host,
        &plugin.state,
        &plugin.scan_waiters,
        &plugin.loader,
        &plugin.runtime_handle,
        42,
        &identified,
        String::new(),
    )
    .unwrap();
    assert!(
        plugin.state.lock().unwrap().sessions.is_empty(),
        "a handle missing from live_handles must never get a session registered"
    );
}

/// Hold a lookup across Drop's session-map take, then let its real
/// identify/register completion path run. Unlike the not-live unit test,
/// the handle starts live: only Drop can revoke it.
#[test]
fn destroy_revokes_a_gated_lazer_lookup_before_it_can_register() {
    let (plugin, _data_dir) = hermetic(RecordingHost::default(), Platform::Linux);
    // A session-map sentinel gives the test an observable shutdown boundary
    // on both the fixed and pre-fix Drop (both take this map).
    plugin
        .dispatch(
            Message::SessionAttached(attached(904, 0, "osu!.exe", Bitness::X86)),
            0,
        )
        .unwrap();
    let state = Arc::clone(&plugin.state);
    assert!(state.lock().unwrap().live_handles.contains(&904));
    assert!(state.lock().unwrap().sessions.contains_key(&904));
    // O6 starts capture even without B1. Quiesce the sentinel's legitimate
    // tasks so the zero-task assertion measures only the late lookup.
    let sentinel = state.lock().unwrap().sessions[&904].clone();
    sentinel.cancel();
    plugin.runtime_handle.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), sentinel.join_resolver())
            .await
            .unwrap();
    });
    wait_until(
        || plugin.runtime_handle.metrics().num_alive_tasks() == 0,
        "sentinel shutdown",
    );

    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    let (result_tx, result_rx) = std::sync::mpsc::sync_channel(1);
    let host = Arc::clone(&plugin.host);
    let lookup_state = Arc::clone(&state);
    let waiters = Arc::clone(&plugin.scan_waiters);
    let loader = Arc::clone(&plugin.loader);
    let runtime = plugin.runtime_handle.clone();
    let lookup = std::thread::spawn(move || {
        entered_tx.send(()).unwrap();
        release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let identified = Identified {
            client: ClientType::Lazer,
            settings: InstanceSettings {
                tournament_spectator: false,
                tournament_ipc_id: None,
                devserver_endpoint: None,
            },
            root: PathBuf::new(),
            executable_root: PathBuf::new(),
            pid: 0,
            generation: 2,
            bitness: Bitness::X64,
        };
        register_session(
            &host,
            &lookup_state,
            &waiters,
            &loader,
            &runtime,
            904,
            &identified,
            String::new(),
        )
        .unwrap();
        // Sample before this thread returns: Drop is still joining us,
        // so the runtime has not been shut down to mask a spawned task.
        result_tx
            .send((
                lookup_state.lock().unwrap().sessions.len(),
                runtime.metrics().num_alive_tasks(),
            ))
            .unwrap();
    });
    plugin.state.lock().unwrap().lookups.push(lookup);
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let destroy = std::thread::spawn(move || drop(plugin));
    wait_until(
        || state.lock().unwrap().sessions.is_empty(),
        "destroy to take the session map while the lookup is gated",
    );
    release_tx.send(()).unwrap();
    let (remaining_sessions, resolver_tasks) =
        result_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    destroy.join().unwrap();
    assert_eq!(remaining_sessions, 0, "late lookup registered a session");
    assert_eq!(resolver_tasks, 0, "late lookup spawned a resolver");
    assert!(state.lock().unwrap().sessions.is_empty());
}

mod bus;
mod capture;
mod stale_session;

//! `OsuPlugin`: the `ConcurrentPlugin` entry point (D22, abi:408 §10). P2
//! wires attach/detach handling through [`crate::classify::decide`] into
//! `SESSION_DECLINE`/`SESSION_IDENTIFY`; a process that only looks like
//! osu! stays an unidentified candidate until `confirmation` finds a real
//! client's files. Also routes `VOSU_OP_SCAN_RESULT` into P3's [`crate::scan::ScanWaiters`].
//! P4 adds the session map ([`crate::session::OsuSession`]) and this
//! plugin's own single-worker Tokio runtime: every identified session gets
//! a `ProcessHandle` backed by P3's `PlanProcessMemory`/`PlanScanBackend`,
//! and a lazer session's offset resolver is started on that runtime, never
//! inline on a dispatch thread. P5 adds session-owned capture workers and
//! state-bus publication and selector-driven sampling.
//!
//! Generic over `H: HostServices` (default [`VtableHostServices`]) and `G:
//! OffsetGenerator` (default [`EmbeddedOffsetGenerator`]), exactly like
//! `PlanProcessMemory` (P3): the exported entry point only ever
//! instantiates `OsuPlugin<VtableHostServices>`, but a test supplies any
//! other `HostServices`/`OffsetGenerator` implementation (a recording fake
//! host, an offline generator) directly, without going through the real
//! ABI vtable or a real lazer install. `host` and `state` are `Arc`-wrapped
//! (not bare fields) so a look at a client's files can run on its own thread
//! (see `confirmation::Lookup`) while still sharing them with the
//! instance that spawned it; `H: Clone` lets `register_session` hand
//! P3's backends their own owned copy, exactly as `PlanProcessMemory`/
//! `PlanScanBackend` already require.
//!
//! Lock order: a single `Mutex<PluginState>` — which, since P4, also owns
//! the session map, so an identify that only now notices a race already
//! lost (review #3) and a detach that races it (P4's analogous race, one
//! step later: between `finish_identify` succeeding and
//! `register_session`'s own insert) serialize on the very same lock
//! rather than needing a second one. Never held across a call into
//! `self.host` (`identify_session`/`send`/`set_timer`/`log`) or into
//! `self.runtime_handle`/`self.runtime` (spawning, joining, or shutting
//! down): every method reads or mutates the state in its own short-lived
//! guard, drops it, and only then calls out.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use bytes::Bytes;
use tokio::runtime::{Handle, Runtime};
use vosu_osu_model::enums::ClientType;
use vosu_osu_reader::assets::DaemonAssets;
use vosu_osu_reader::memory::lazer_loader::{LazerOffsetLoader, LogWarn, OffsetGenerator};
use vosu_osu_reader::offset_generator::EmbeddedOffsetGenerator;
use vosu_osu_reader::process::{ProcessHandle, ScanBackend};
use vosu_plugin_api::{
    CborValue, ConcurrentPlugin, HostServices, Init, LogLevel, Message, PluginError,
    SessionAttached, SessionDecline, SessionDetached, TimerFired, VtableHostServices, vosu_status,
};

use crate::classify::{
    self, AttachDecision, AttachFacts, Identified, Platform, RootResolver, to_process_bitness,
};
use crate::memory::PlanProcessMemory;
use crate::scan::{PlanScanBackend, ScanWaiters};
use crate::session::{OsuSession, SessionScanLifecycle};
use crate::settings::OsuSettings;
mod confirmation;
mod registration;
mod resources;
use confirmation::Candidate;
use registration::register_session;

/// abi:82's destroy grace: `destroy` shuts every still-live session down
/// (cancel, then join) within this budget before shutting the plugin's own
/// runtime down (DG), rather than waiting out a hung resolver forever.
const DESTROY_GRACE: Duration = Duration::from_secs(5);

#[derive(Default)]
struct PendingControls {
    foreground: Option<bool>,
    regular: bool,
    precise: bool,
    collect_errors: bool,
    tourney: (bool, bool),
}

#[derive(Default)]
struct PluginState {
    /// Handles currently attached (inserted at `SESSION_ATTACHED`, removed
    /// at `SESSION_DETACHED`): consulted so [`register_session`] never
    /// registers a session for a handle that already detached.
    live_handles: HashSet<u64>,
    attached_facts: HashMap<u64, SessionAttached>,
    /// Attached handles that only look like osu! so far. Removed once
    /// confirmed, given up on, or detached.
    candidates: HashMap<u64, Candidate>,
    /// Looks at a candidate's files, each on its own thread (§4; review
    /// #6), joined on `Drop` so none outlives this plugin instance's
    /// borrowed `VtableHostServices`, whose raw pointers the ABI
    /// documents as valid only until `destroy` returns (abi:82).
    lookups: Vec<JoinHandle<()>>,
    /// Handles whose `SESSION_DETACHED` arrived before their own
    /// `SESSION_ATTACHED` (P3 review #4): `WorkerPool`'s concurrent
    /// dispatch does not preserve per-handle order, so this reordering is
    /// possible even though a host never actually detaches a handle it
    /// has not yet attached. Recorded here so `handle_attached` skips
    /// inserting the handle into `live_handles` — nothing would ever
    /// remove it otherwise — while still classifying and replying to the
    /// attach as usual.
    detached_before_attached: HashSet<u64>,
    /// Every session a successful identify registered (P4), keyed by
    /// handle, removed by `SESSION_DETACHED` (or `destroy`). Lives under
    /// this same lock specifically to close the identify/detach race
    /// described on the module doc comment.
    sessions: HashMap<u64, Arc<OsuSession>>,
    stream_ids: Arc<std::sync::atomic::AtomicU64>,
    /// A detach's off-thread resolver join (never awaited on the dispatch
    /// thread that handled the detach itself — see `handle_detached`),
    /// joined by `destroy` within the grace period, or by a test's
    /// [`OsuPlugin::join_background_session_detaches`].
    session_detach_joins: Vec<tokio::task::JoinHandle<()>>,
    settings: OsuSettings,
    // Only live, not-yet-registered handles. IDENTIFY may synchronously cause
    // focus/demand deliveries before register_session has inserted the session.
    pending_controls: HashMap<u64, PendingControls>,
    tournament: Arc<crate::publish::tournament::Tournament>,
    #[cfg(test)]
    settings_before_send: Option<std::sync::mpsc::SyncSender<()>>,
}

pub struct OsuPlugin<
    H: HostServices + Send + Sync + Clone + 'static = VtableHostServices,
    G: OffsetGenerator + 'static = EmbeddedOffsetGenerator,
> {
    host: Arc<H>,
    platform: Platform,
    state: Arc<Mutex<PluginState>>,
    root_resolver: RootResolver,
    scan_waiters: Arc<ScanWaiters>,
    /// DH: resolves offsets under `<data_dir>/offsets`, generating with
    /// `<data_dir>/offset-generator` as scratch space.
    loader: Arc<LazerOffsetLoader<G>>,
    /// This plugin's own single-worker Tokio runtime, created in `create`
    /// and shut down (bounded, abi:82) in `destroy`. A cheap `Handle`
    /// clone lets a dispatch thread (which has no runtime context of its
    /// own) or a candidate lookup's OS thread enqueue work on it
    /// without ever locking `runtime` itself; only `Drop` takes the owned
    /// `Runtime` back out, to shut it down.
    runtime_handle: Handle,
    runtime: Mutex<Option<Runtime>>,
    imports: crate::actions::ImportActions,
}

impl<H: HostServices + Send + Sync + Clone + 'static> OsuPlugin<H, EmbeddedOffsetGenerator> {
    pub fn new(host: H, platform: Platform, data_dir: PathBuf) -> Self {
        Self::with_root_resolver(host, platform, classify::resolve_root, data_dir)
    }

    /// Like [`Self::new`], with an injectable root resolver (P3 review
    /// #7): a test uses this to avoid the real `/proc`/env-var reads
    /// `classify::resolve_root` performs; production (`ConcurrentPlugin::
    /// create`) always uses [`Self::new`].
    pub fn with_root_resolver(
        host: H,
        platform: Platform,
        root_resolver: RootResolver,
        data_dir: PathBuf,
    ) -> Self {
        // The reader has no vosu-sys edge (M5 R1); this composer injects the
        // process-wide creation gate (plugin-abi.md §7.4) the generator's
        // children must go through.
        let generator = EmbeddedOffsetGenerator::new(
            data_dir.join("offset-generator"),
            vosu_sys::process_spawn::spawn_tokio,
        );
        Self::with_generator(host, platform, root_resolver, data_dir, generator)
    }
}

impl<H: HostServices + Send + Sync + Clone + 'static, G: OffsetGenerator + 'static>
    OsuPlugin<H, G>
{
    /// Like [`OsuPlugin::<H, EmbeddedOffsetGenerator>::with_root_resolver`],
    /// with an injectable offset generator: a test supplies one that never
    /// touches the network or a real osu!lazer install (P4 acceptance:
    /// "use an offline generator").
    pub fn with_generator(
        host: H,
        platform: Platform,
        root_resolver: RootResolver,
        data_dir: PathBuf,
        generator: G,
    ) -> Self {
        let asset =
            DaemonAssets::get("offsets.json").expect("embedded assets/offsets.json is missing");
        let loader = Arc::new(LazerOffsetLoader::new(
            generator,
            data_dir.join("offsets"),
            Bytes::copy_from_slice(&asset.data),
        ));
        Self::with_loader(host, platform, root_resolver, loader)
    }

    pub fn with_loader(
        host: H,
        platform: Platform,
        root_resolver: RootResolver,
        loader: Arc<LazerOffsetLoader<G>>,
    ) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            // Readers and blocking initialization/join work run off-runtime.
            // A second scheduler worker adds a park/unpark handoff per sample.
            .worker_threads(1)
            .thread_name("vosu-osu")
            .enable_all()
            .build()
            .expect("failed to start the vosu-osu plugin's own runtime");
        let runtime_handle = runtime.handle().clone();
        Self {
            host: Arc::new(host),
            platform,
            state: Arc::new(Mutex::new(PluginState {
                stream_ids: Arc::new(std::sync::atomic::AtomicU64::new(1)),
                ..PluginState::default()
            })),
            root_resolver,
            scan_waiters: ScanWaiters::new(),
            loader,
            runtime_handle,
            runtime: Mutex::new(Some(runtime)),
            imports: crate::actions::ImportActions::default(),
        }
    }

    /// The scan-result waiter map this instance's [`crate::scan::PlanScanBackend`]s
    /// share (wiring item 8): every session's backend is built from this
    /// same instance (see `register_session`).
    #[must_use]
    pub fn scan_waiters(&self) -> &Arc<ScanWaiters> {
        &self.scan_waiters
    }

    /// The real `on_message` logic, independent of `ConcurrentPlugin` so
    /// tests can drive it directly against a fake `H`.
    pub fn dispatch(&self, message: Message, correlation_id: u64) -> Result<(), PluginError> {
        match message {
            Message::ActionInvoke(action) => {
                let session = action.session.and_then(|handle| {
                    self.state
                        .lock()
                        .expect("plugin state mutex poisoned")
                        .sessions
                        .get(&handle)
                        .cloned()
                });
                self.imports.invoke(
                    &self.host,
                    self.runtime_handle.clone(),
                    action,
                    session.as_ref(),
                )
            }
            Message::ActionCancel(cancel) => self.imports.cancel(cancel.invocation),
            message @ (Message::ResourceResolve(_)
            | Message::TreeList(_)
            | Message::TreeLookup(_)
            | Message::StreamRead(_)
            | Message::StreamClose(_)) => self.dispatch_resource(message, correlation_id),
            Message::SessionAttached(attached) => self.handle_attached(&attached),
            Message::SessionDetached(detached) => {
                self.handle_detached(&detached);
                Ok(())
            }
            Message::TimerFired(fired) => {
                self.look_again(&fired);
                Ok(())
            }
            Message::ScanResult(result) => {
                self.scan_waiters.deliver(correlation_id, result);
                Ok(())
            }
            Message::SettingsChanged(changed) => self.update_settings(&changed.values),
            Message::DemandChanged(changed) => {
                let collect_errors = changed.selectors.iter().any(|selector| {
                    selector.ns == "vosu.osu"
                        && ["/play/hitOffsets", "/play/keyHitErrors"]
                            .iter()
                            .any(|path| {
                                selector.pointer.is_empty()
                                    || *path == selector.pointer
                                    || path
                                        .strip_prefix(&selector.pointer)
                                        .is_some_and(|rest| rest.starts_with('/'))
                                    || selector
                                        .pointer
                                        .strip_prefix(path)
                                        .is_some_and(|rest| rest.starts_with('/'))
                            })
                });
                let tourney = crate::demand::tournament_lanes(
                    &changed.selectors,
                    changed.regular,
                    changed.precise,
                );
                let mut state = self.state.lock().expect("plugin state mutex poisoned");
                if let Some(session) = state.sessions.get(&changed.handle)
                    && let Some(publication) = session.publication.get()
                {
                    publication.demand.set_bus_collection(
                        changed.regular,
                        changed.precise,
                        collect_errors,
                    );
                    publication.demand.tournament.request(tourney.0, tourney.1);
                } else if state.live_handles.contains(&changed.handle) {
                    let controls = state.pending_controls.entry(changed.handle).or_default();
                    controls.regular = changed.regular;
                    controls.precise = changed.precise;
                    controls.collect_errors = collect_errors;
                    controls.tourney = tourney;
                }
                let tournament = state.tournament.clone();
                drop(state);
                tournament.demand_changed();
                Ok(())
            }
            Message::FocusChanged(changed) => {
                let bus = {
                    let mut state = self.state.lock().expect("plugin state mutex poisoned");
                    if let Some(session) = state.sessions.get(&changed.handle)
                        && let Some(publication) = session.publication.get()
                    {
                        session
                            .selected
                            .store(changed.focused, std::sync::atomic::Ordering::Release);
                        // Only atomics under PluginState; republish can re-enter
                        // the host and therefore runs after releasing the guard.
                        publication
                            .bus
                            .update_foreground(changed.foreground)
                            .then(|| Arc::clone(&publication.bus))
                    } else {
                        if state.live_handles.contains(&changed.handle) {
                            state
                                .pending_controls
                                .entry(changed.handle)
                                .or_default()
                                .foreground = changed.foreground;
                        }
                        None
                    }
                };
                if let Some(bus) = bus {
                    bus.republish_session_fields();
                }
                let tournament = self
                    .state
                    .lock()
                    .expect("plugin state mutex poisoned")
                    .tournament
                    .clone();
                tournament.focus_changed();
                Ok(())
            }
            // Every other opcode this concurrent dispatch call could see has
            // has no plugin-side action in the current milestone.
            _ => Ok(()),
        }
    }

    fn update_settings(&self, values: &CborValue) -> Result<(), PluginError> {
        let settings =
            OsuSettings::from_cbor(values).map_err(|_| vosu_status::VOSU_ERR_INVALID_ARGUMENT)?;
        let mut state = self.state.lock().expect("plugin state mutex poisoned");
        state.settings = settings;
        // Serialize the effective value and its watch publication. Otherwise a
        // concurrent older update can publish after the newer one. Lock order:
        // PluginState -> watch value; receivers copy settings before calling
        // out, and send_replace invokes no plugin or host callbacks.
        for session in state.sessions.values() {
            #[cfg(test)]
            if let Some(observer) = &state.settings_before_send {
                let _ = observer.try_send(());
            }
            session.osu_settings.send_replace(settings);
        }
        Ok(())
    }

    fn handle_attached(&self, message: &SessionAttached) -> Result<(), PluginError> {
        let facts = AttachFacts::from_attached_with(message, self.root_resolver);
        {
            let mut state = self.state.lock().expect("plugin state mutex poisoned");
            // A `SESSION_DETACHED` that raced this very attach and arrived
            // first (P3 review #4): this handle already detached, so it
            // must never be inserted into `live_handles` — no later
            // `SESSION_DETACHED` is still coming to remove it. Still
            // classified and replied to below, exactly as usual.
            if !state.detached_before_attached.remove(&facts.handle) {
                state.live_handles.insert(facts.handle);
                state.attached_facts.insert(facts.handle, message.clone());
            }
        }
        match classify::decide(&facts, self.platform) {
            AttachDecision::Decline => send_decline(self.host.as_ref(), facts.handle),
            AttachDecision::Identify(identified) => register_session(
                &self.host,
                &self.state,
                &self.scan_waiters,
                &self.loader,
                &self.runtime_handle,
                facts.handle,
                &identified,
                String::new(),
            ),
            AttachDecision::Confirm(identified) => {
                self.start_confirming(facts.handle, facts.name.unwrap_or_default(), identified);
                Ok(())
            }
        }
    }

    fn handle_detached(&self, detached: &SessionDetached) {
        let (session, candidate) = {
            let mut state = self.state.lock().expect("plugin state mutex poisoned");
            let was_live = state.live_handles.remove(&detached.handle);
            state.pending_controls.remove(&detached.handle);
            state.attached_facts.remove(&detached.handle);
            if !was_live {
                state.detached_before_attached.insert(detached.handle);
            }
            (
                state.sessions.remove(&detached.handle),
                state.candidates.remove(&detached.handle),
            )
        };
        if candidate.is_some_and(|candidate| candidate.is_repeating()) {
            let _ = self.host.cancel_timer(detached.handle);
        }
        self.scan_waiters.detach(detached.handle);
        if let Some(session) = session {
            // Synchronous and non-blocking (`CancellationToken::cancel`):
            // safe on this dispatch thread. Actually reclaiming the
            // resolver task is a separate step, on this plugin's own
            // runtime, never awaited here.
            session.cancel();
            let join = self
                .runtime_handle
                .spawn(async move { session.join_resolver().await });
            let mut state = self.state.lock().expect("plugin state mutex poisoned");
            state
                .session_detach_joins
                .retain(|lookup| !lookup.is_finished());
            state.session_detach_joins.push(join);
        }
    }

    /// Test-only: blocks until every candidate lookup spawned so far has
    /// acted on what it found, so a test can assert on a fake host's
    /// recorded messages deterministically instead of racing a background
    /// thread.
    #[cfg(test)]
    fn join_background_lookups(&self) {
        let lookups = std::mem::take(
            &mut self
                .state
                .lock()
                .expect("plugin state mutex poisoned")
                .lookups,
        );
        for lookup in lookups {
            let _ = lookup.join();
        }
    }

    /// Test-only: blocks until every detach-triggered resolver join
    /// spawned so far (see `handle_detached`) has actually completed, so a
    /// test can assert a session's resolver was joined rather than merely
    /// cancelled.
    #[cfg(test)]
    fn join_background_session_detaches(&self) {
        let joins = std::mem::take(
            &mut self
                .state
                .lock()
                .expect("plugin state mutex poisoned")
                .session_detach_joins,
        );
        let runtime = self.runtime.lock().expect("plugin runtime mutex poisoned");
        if let Some(runtime) = runtime.as_ref() {
            runtime.block_on(async {
                tokio::time::timeout(Duration::from_secs(5), async {
                    for join in joins {
                        let _ = join.await;
                    }
                })
                .await
                .expect("session detach join deadline");
            });
        }
    }
}

impl<H: HostServices + Send + Sync + Clone + 'static, G: OffsetGenerator + 'static> Drop
    for OsuPlugin<H, G>
{
    fn drop(&mut self) {
        // Every slot `ScanWaiters` handed out is released here if a
        // session detach did not already release it (wiring item 8).
        self.scan_waiters.shutdown();

        // Reserve 500 ms of the host's grace for dispatch draining and
        // destroy-thread scheduling. Session joins and runtime shutdown
        // share only the remaining budget.
        let deadline = Instant::now() + (DESTROY_GRACE - Duration::from_millis(500));

        // `live_handles` is cleared in the very same critical section
        // that takes `sessions` (review #2): a candidate lookup thread
        // that only finishes later (joined below, before anything else)
        // calls `register_session`, whose own live check now sees an
        // empty `live_handles` and registers nothing — closing the race
        // where such a lookup would otherwise hand a fresh,
        // never-cancelled session to nobody.
        let (sessions, detach_joins, lookups) = {
            let mut state = self.state.lock().expect("plugin state mutex poisoned");
            state.live_handles.clear();
            state.candidates.clear();
            (
                std::mem::take(&mut state.sessions),
                std::mem::take(&mut state.session_detach_joins),
                std::mem::take(&mut state.lookups),
            )
        };
        for session in sessions.values() {
            session.cancel();
        }
        self.imports.shutdown();
        // Resource callbacks borrow the host context. Like candidate lookups,
        // never detach a blocked resource worker when our local grace expires;
        // the host's DestroyTimedOut path retains the whole context instead.
        for session in sessions.values() {
            if let Some(resources) = session
                .publication
                .get()
                .and_then(|p| p.bus.resources.get())
            {
                resources.join();
            }
        }

        // Join lookups first, without a timeout: they retain callable host
        // pointers, so returning while one runs could use freed host state.
        // Reads are size-capped (and O_NONBLOCK on Linux), but a stalled
        // filesystem can still hang. In that case the host's DestroyTimedOut
        // path retains the context rather than freeing it; we must not
        // bypass that protection by detaching the lookup here.
        for lookup in lookups {
            let _ = lookup.join();
        }

        // Shut every still-live session down (cancel already ran above;
        // this joins) within whatever remains of the grace, then shut
        // the runtime itself down (DG, abi:82) with whatever remains
        // after that — exactly what `destroy_concurrent` runs, via this
        // `Drop`.
        if let Some(runtime) = self
            .runtime
            .lock()
            .expect("plugin runtime mutex poisoned")
            .take()
        {
            runtime.block_on(async {
                for join in detach_joins {
                    let _ = join.await;
                }
                let _ = tokio::time::timeout(
                    deadline.saturating_duration_since(Instant::now()),
                    async {
                        for session in sessions.values() {
                            session.join_resolver().await;
                        }
                    },
                )
                .await;
            });
            runtime.shutdown_timeout(deadline.saturating_duration_since(Instant::now()));
        }
    }
}

fn send_decline(host: &impl HostServices, handle: u64) -> Result<(), PluginError> {
    match host.send(&Message::SessionDecline(SessionDecline { handle }), 0) {
        // Discovery can retire the handle before this concurrent attach
        // callback runs. No decline or session work remains in that case.
        vosu_status::VOSU_ERR_TARGET_GONE => Ok(()),
        status => status_to_result(status),
    }
}

/// Sends `SESSION_IDENTIFY`. Free (not a method) so a lookup thread can call
/// it with only the `Arc`s it captured, without borrowing `OsuPlugin` itself.
fn finish_identify<H: HostServices>(
    host: &H,
    state: &Mutex<PluginState>,
    handle: u64,
    variant: &str,
    name: &str,
    version: String,
) -> Result<bool, PluginError> {
    let priority = state
        .lock()
        .expect("plugin state mutex poisoned")
        .sessions
        .get(&handle)
        .is_some_and(|session| session.is_tournament_manager());
    match host.identify_session(handle, "osu", variant, name, &version, priority) {
        // The host may have removed the handle before its queued detach
        // reaches us. This is not a malformed attach, and must not register
        // a reader for an identification the host never accepted.
        vosu_status::VOSU_ERR_TARGET_GONE => return Ok(false),
        status => status_to_result(status)?,
    }
    Ok(true)
}

/// A [`LogWarn`] that reports through `host.log` (`VOSU_OP_LOG_RECORD`),
/// for a lazer session's resolver to report a failed attempt without
/// `vosu-osu-reader` depending on `vosu-core`'s `Logger`.
fn log_warn<H: HostServices + Send + Sync + 'static>(host: &Arc<H>) -> LogWarn {
    let host = Arc::clone(host);
    Arc::new(move |message: String| {
        let _ = host.log(LogLevel::Warn, &message, CborValue::Map(Vec::new()));
    })
}

fn log_error<H: HostServices + Send + Sync + 'static>(host: &Arc<H>) -> LogWarn {
    let host = Arc::clone(host);
    Arc::new(move |message: String| {
        let _ = host.log(LogLevel::Error, &message, CborValue::Map(Vec::new()));
    })
}

impl ConcurrentPlugin for OsuPlugin<VtableHostServices> {
    fn create(host: VtableHostServices, init: Init) -> Result<Self, PluginError> {
        let plugin = Self::new(host, current_platform(), init.data_dir);
        plugin.update_settings(&init.settings)?;
        Ok(plugin)
    }

    fn on_message(&self, message: Message, correlation_id: u64) -> Result<(), PluginError> {
        self.dispatch(message, correlation_id)
    }
}

fn status_to_result(status: vosu_status) -> Result<(), PluginError> {
    match status {
        vosu_status::VOSU_OK => Ok(()),
        status => Err(status.into()),
    }
}

#[cfg(windows)]
fn current_platform() -> Platform {
    Platform::Windows
}

#[cfg(target_os = "linux")]
fn current_platform() -> Platform {
    Platform::Linux
}

#[cfg(test)]
mod tests;

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::{self, JoinHandle};
use std::time::Instant;
use tokio::{
    runtime::Handle,
    sync::{Notify, oneshot},
};

use super::{
    DiscoveryCadence, DiscoveryCounters, DiscoveryState, DiscoveryStats, PluginHost, ProcessSource,
    WakeReason, run_pass, wait_next,
};
/// Owns the discovery background thread
/// (`docs/v2/implementation-plan.md` M1 §4, phase d2b). [`Self::start`]
/// unconditionally starts the thread; whether to call it at all (zero cost
/// when unused: `PluginHost::has_enabled_matchers`) is the caller's own
/// decision (production runtime wiring, a later unit), not this type's.
pub struct DiscoveryService {
    cancel: Arc<AtomicBool>,
    wake: Arc<Notify>,
    thread: Option<JoinHandle<()>>,
    source: Arc<dyn ProcessSource>,
    counters: Arc<DiscoveryCounters>,
    initial_scan: Option<oneshot::Receiver<bool>>,
}

impl DiscoveryService {
    /// Starts the background reconciliation thread, feeding `host` from
    /// `source` until [`Self::stop`] is called (or this value drops, which
    /// stops it the same way, `Drop`'s own doc comment). Holds only a
    /// [`std::sync::Weak`] reference to `host` (`AGENTS.md`: background
    /// tasks hold `Weak`), so this service can never keep the host alive
    /// past its own owner dropping it — the loop exits as soon as the
    /// upgrade fails.
    #[must_use]
    pub fn start(host: &Arc<PluginHost>, source: Arc<dyn ProcessSource>, runtime: Handle) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let wake = Arc::new(Notify::new());
        let counters = Arc::new(DiscoveryCounters::default());
        let cadence = DiscoveryCadence::default();
        let loop_host = Arc::downgrade(host);
        let loop_cancel = Arc::clone(&cancel);
        let loop_wake = Arc::clone(&wake);
        let loop_source = Arc::clone(&source);
        let loop_counters = Arc::clone(&counters);
        let (initial_sender, initial_scan) = oneshot::channel();
        let thread = thread::Builder::new()
            .name("vosu-discovery".to_owned())
            .spawn(move || {
                let mut state = DiscoveryState::default();
                let mut initial_sender = Some(initial_sender);
                // Due immediately: the first pass is always a full
                // reconcile, regardless of what `source` reports before
                // then.
                let mut next_reconcile = Instant::now();
                while !loop_cancel.load(Ordering::Acquire) {
                    let Some(host) = loop_host.upgrade() else {
                        break;
                    };
                    next_reconcile = run_pass(
                        &host,
                        loop_source.as_ref(),
                        &mut state,
                        &cadence,
                        &loop_counters,
                        Instant::now(),
                        next_reconcile,
                    );
                    drop(host);
                    if let Some(sender) = initial_sender.take() {
                        let _ = sender.send(loop_counters.full_scans.load(Ordering::Relaxed) != 0);
                    }
                    if loop_cancel.load(Ordering::Acquire) {
                        break;
                    }
                    let now = Instant::now();
                    // Wakes early for whichever is sooner: the next full
                    // reconcile, or the next due exit-confirmation
                    // backoff retry (module doc comment) — neither
                    // `wait_next`'s own source notifier nor the periodic
                    // timeout alone would otherwise retry a pending exit
                    // on its own fast schedule.
                    let deadline = state
                        .pending_exits
                        .values()
                        .map(|pending| pending.due)
                        .fold(next_reconcile, Instant::min);
                    let timeout = deadline.saturating_duration_since(now);
                    if wait_next(&runtime, loop_source.as_ref(), &loop_wake, timeout)
                        == WakeReason::SourceEvent
                    {
                        loop_counters.event_wakes.fetch_add(1, Ordering::Relaxed);
                    }
                }
            })
            .expect("spawning the discovery thread must not fail");
        Self {
            cancel,
            wake,
            thread: Some(thread),
            source,
            counters,
            initial_scan: Some(initial_scan),
        }
    }

    /// Completes after the first reconciliation; false means enumeration failed.
    pub(crate) fn take_initial_scan(&mut self) -> oneshot::Receiver<bool> {
        self.initial_scan
            .take()
            .expect("initial scan listener already taken")
    }

    /// A snapshot of this service's own lifetime counters
    /// (`DiscoveryStats`'s own doc comment).
    #[must_use]
    pub fn stats(&self) -> DiscoveryStats {
        DiscoveryStats {
            full_scans: self.counters.full_scans.load(Ordering::Relaxed),
            targeted_inspections: self.counters.targeted_inspections.load(Ordering::Relaxed),
            event_wakes: self.counters.event_wakes.load(Ordering::Relaxed),
            reconciliation_requests: self
                .counters
                .reconciliation_requests
                .load(Ordering::Relaxed),
            process_events: self.source.event_count(),
        }
    }

    /// Stops the background thread and joins it (bounded: the loop body
    /// never blocks longer than one `wait_next` timeout/notify, so this
    /// returns promptly). Equivalent to dropping this value; both exist so
    /// a caller that wants to observe the join (tests; orderly runtime
    /// shutdown — discovery stops before plugins are destroyed,
    /// `src/runtime/lifecycle.rs`'s own wiring) can call it explicitly.
    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.cancel.store(true, Ordering::Release);
        // `notify_one` (not `notify_waiters`): a wake between this
        // store and the loop's own next `wait_next` call stores a
        // permit that call consumes immediately, instead of being lost
        // the way `notify_waiters` would lose it for a `Notify` nobody
        // was already awaiting at the moment it fired (P3: `stop` must
        // not stall until the cadence's own timeout).
        self.wake.notify_one();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::warn!("discovery thread panicked during shutdown");
        }
    }
}

impl Drop for DiscoveryService {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

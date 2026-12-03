//! Transport-independent WebSocket routing, publication, and connection lifecycle.

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};
use vosu_surface::filter::Filter;

use arc_swap::ArcSwap;
use bytes::Bytes;
use parking_lot::{Mutex, MutexGuard};
use tokio::sync::{Notify, mpsc, watch};
use tokio_util::sync::CancellationToken;

mod connection;
mod groups;
mod surface;
mod upgrade;

use groups::{ClientGroups, FilterPlan, build_groups};
#[cfg(test)]
use groups::{MAX_SHARED_PROJECTION_BYTES, MAX_SHARED_PROJECTIONS, SharedProjections};

pub use upgrade::{
    MAX_FRAME_BYTES, MAX_MESSAGE_BYTES, UpgradeCallbackTracker, UpgradeDecision, decide_upgrade,
    upgrade_response,
};

pub const MESSAGE_TOO_BIG: u16 = 1009;
pub const GOING_AWAY: u16 = 1001;
pub const PROTOCOL_ERROR: u16 = 1002;

const CLIENT_OPEN: u8 = 0;
const CLIENT_PENDING: u8 = 1;
const CLIENT_CLOSED: u8 = 2;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Endpoint {
    V1,
    StreamCompanion,
    V2,
    V2Precise,
    Commands,
}

impl Endpoint {
    /// Classifies an upgrade target. Call this before `on_upgrade`; `None` must be
    /// returned as the ordinary HTTP 404 response rather than upgraded.
    pub fn classify(path: &str) -> Option<Self> {
        match path {
            "/ws" => Some(Self::V1),
            "/tokens" => Some(Self::StreamCompanion),
            "/websocket/v2" => Some(Self::V2),
            "/websocket/v2/precise" => Some(Self::V2Precise),
            "/websocket/commands" => Some(Self::Commands),
            _ => None,
        }
    }

    pub fn schema(self) -> Option<Schema> {
        match self {
            Self::V1 => Some(Schema::V1),
            Self::StreamCompanion => Some(Schema::StreamCompanion),
            Self::V2 => Some(Schema::V2),
            Self::V2Precise => Some(Schema::V2Precise),
            Self::Commands => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Schema {
    V1,
    StreamCompanion,
    V2,
    V2Precise,
}

/// One immutable state generation. Every projection in one broadcast pass is
/// derived from the same captured object.
pub trait StateSnapshot: Send + Sync + 'static {
    fn generation(&self) -> u64;
    fn encode_unfiltered(&self) -> Result<Bytes, String>;
    fn encode_filtered(&self, filters: &[Filter]) -> Result<Bytes, String>;
}

/// The state boundary used by all four schema hubs.
pub trait StateProvider: Send + Sync + 'static {
    fn poll_rate(&self, schema: Schema) -> Duration;
    fn subscribe(&self, schema: Schema) -> watch::Receiver<u64>;
    fn capture(&self, schema: Schema) -> Option<Arc<dyn StateSnapshot>>;
    /// A lease belongs to exactly one state connection. Non-bus sources have no
    /// sampling authority and return `None`.
    fn demand(
        &self,
        _schema: Schema,
        _filters: &[Filter],
    ) -> Result<Option<Box<dyn StateDemand>>, String> {
        Ok(None)
    }
}

pub trait StateDemand: Send + Sync {
    /// Rejection must leave the old subscription and wire plan intact.
    fn replace_filters(&self, filters: &[Filter]) -> Result<(), String>;
}

pub type ClientId = u64;

pub use vosu_surface::routes::{Inbound, Outbound};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FragmentKind {
    Text,
    Binary,
}

#[derive(Default)]
struct Fragments {
    kind: Option<FragmentKind>,
    bytes: Vec<u8>,
}

struct Client {
    // Hot per-generation dispatch and receive fields packed together.
    state: AtomicU8,
    last_generation: AtomicU64,
    /// Lowest snapshot generation this client may receive next: the image its
    /// last write acknowledgement observed. Set before it becomes writable.
    fresh_from: AtomicU64,
    /// Monotonically incremented on every filter-plan replacement so a
    /// broadcast pass skips a client whose plan changed mid-pass rather than
    /// sending bytes encoded for the previous group.
    plan_version: AtomicU64,
    /// Number of control frames reserved or queued in `control`, letting
    /// pure-state receivers skip `mpsc::Receiver::try_recv` when zero.
    control_pending: AtomicUsize,
    data: DataSlot,
    // Cold lifecycle and control-plane fields.
    publishes_state: bool,
    cleaned: AtomicBool,
    filters: ArcSwap<FilterPlan>,
    control: mpsc::Sender<Outbound>,
    cancellation: CancellationToken,
    terminal: Mutex<Option<Outbound>>,
    demand: Mutex<Option<Box<dyn StateDemand>>>,
}

impl Client {
    fn terminate(&self, terminal: Outbound) {
        if !self.cleaned.swap(true, Ordering::AcqRel) {
            self.state.store(CLIENT_CLOSED, Ordering::Release);
            *lock_unpoisoned(&self.terminal) = Some(terminal);
            drop(lock_unpoisoned(&self.demand).take());
            self.cancellation.cancel();
        }
    }
    fn terminate_for_shutdown(&self, code: u16) {
        self.cleaned.store(true, Ordering::Release);
        drop(lock_unpoisoned(&self.demand).take());
        self.state.store(CLIENT_CLOSED, Ordering::Release);
        *lock_unpoisoned(&self.terminal) = Some(Outbound::Close {
            code,
            reason: "Server shutting down",
        });
        self.cancellation.cancel();
    }

    fn set_filters(&self, filters: Vec<Filter>) {
        self.filters.store(Arc::new(FilterPlan::new(filters)));
        self.plan_version.fetch_add(1, Ordering::Release);
        self.last_generation.store(u64::MAX, Ordering::SeqCst);
    }

    #[inline]
    fn send_data(&self, data: Bytes, generation: u64, only_if_new: bool) -> bool {
        if only_if_new && self.last_generation.load(Ordering::Acquire) == generation {
            return false;
        }
        if self
            .state
            .compare_exchange(
                CLIENT_OPEN,
                CLIENT_PENDING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            return false;
        }
        let previous_generation = self.last_generation.load(Ordering::Relaxed);
        self.last_generation.store(generation, Ordering::Release);
        if self.state.load(Ordering::Acquire) == CLIENT_CLOSED || !self.data.try_send(data) {
            let _ = self.last_generation.compare_exchange(
                generation,
                previous_generation,
                Ordering::Release,
                Ordering::Relaxed,
            );
            let _ = self.state.compare_exchange(
                CLIENT_PENDING,
                CLIENT_OPEN,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            return false;
        }
        true
    }

    async fn send_control(&self, frame: Outbound) -> bool {
        if self.state.load(Ordering::Acquire) == CLIENT_CLOSED {
            return false;
        }
        tokio::select! {
            biased;
            _ = self.cancellation.cancelled() => false,
            permit = self.control.reserve() => match permit {
                Ok(permit) => {
                    self.control_pending.fetch_add(1, Ordering::Release);
                    permit.send(frame);
                    true
                }
                Err(_) => false,
            }
        }
    }

    fn try_send_control(&self, frame: Outbound) -> bool {
        if self.state.load(Ordering::Acquire) == CLIENT_CLOSED {
            return false;
        }
        match self.control.try_reserve() {
            Ok(permit) => {
                self.control_pending.fetch_add(1, Ordering::Release);
                permit.send(frame);
                true
            }
            Err(_) => false,
        }
    }
}

/// The one state frame queued for a client. Delivery reserves the client
/// (`PENDING`) until `write_completed`, so it never needs a second slot; a
/// mutex slot plus `Notify` keeps that bounded contract without a channel's
/// semaphore and block list. The same structure serves the v2 subscription
/// endpoint.
struct DataSlot {
    state: Mutex<DataState>,
    ready: Notify,
}

#[derive(Default)]
struct DataState {
    frame: Option<Bytes>,
    /// True while the receiver is parked on `ready` after observing an empty slot.
    waiting: bool,
    /// The receiver is gone; frames are refused like sends to a closed channel.
    closed: bool,
}

impl DataSlot {
    fn new() -> Self {
        Self {
            state: Mutex::new(DataState::default()),
            ready: Notify::new(),
        }
    }

    /// Queues `frame` unless the slot is occupied or the receiver is gone.
    #[inline]
    fn try_send(&self, frame: Bytes) -> bool {
        let notify = {
            let mut state = self.state.lock();
            if state.closed || state.frame.is_some() {
                return false;
            }
            state.frame = Some(frame);
            std::mem::replace(&mut state.waiting, false)
        };
        if notify {
            self.ready.notify_one();
        }
        true
    }

    #[inline]
    fn try_recv(&self) -> Option<Outbound> {
        self.state.lock().frame.take().map(Outbound::Text)
    }
}

pub struct OutboundReceiver {
    control: mpsc::Receiver<Outbound>,
    terminated: bool,
    connection: ConnectionControl,
}

impl OutboundReceiver {
    #[inline]
    pub async fn recv(&mut self) -> Option<Outbound> {
        if self.terminated {
            return None;
        }
        let client = &self.connection.client;
        // A frame that is already queued is taken in the select's priority order
        // without registering cancellation and channel wakers. A closed channel
        // falls through so the select reports it exactly as before. Cancellation
        // is checked once afterwards: a frame taken from a cancelled receiver is
        // discarded for the terminal frame, which is what the select returns.
        let ready = if client.control_pending.load(Ordering::Acquire) != 0 {
            match self.control.try_recv() {
                Ok(frame) => {
                    client.control_pending.fetch_sub(1, Ordering::AcqRel);
                    Some(frame)
                }
                Err(mpsc::error::TryRecvError::Empty) => client.data.try_recv(),
                Err(mpsc::error::TryRecvError::Disconnected) => None,
            }
        } else {
            client.data.try_recv()
        };
        let frame = match ready {
            Some(frame) => Some(frame),
            // Keep the parked select! state machine out of `recv()`'s fast-path
            // future frame so callers wrapping `recv()` in `timeout` never pay
            // to initialize cancellation/channel/notify futures on ready frames.
            None => Box::pin(self.recv_slow()).await,
        };
        let client = &self.connection.client;
        if client.cancellation.is_cancelled() {
            self.terminated = true;
            return client.terminal.lock().take();
        }
        frame
    }

    #[cold]
    async fn recv_slow(&mut self) -> Option<Outbound> {
        let client = &self.connection.client;
        // The client's senders close together, so a closed control channel
        // also ends data.
        loop {
            let notified = client.data.ready.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if client.control_pending.load(Ordering::Acquire) != 0
                && let Ok(frame) = self.control.try_recv()
            {
                client.control_pending.fetch_sub(1, Ordering::AcqRel);
                break Some(frame);
            }
            {
                let mut state = client.data.state.lock();
                if let Some(frame) = state.frame.take() {
                    state.waiting = false;
                    break Some(Outbound::Text(frame));
                }
                state.waiting = true;
            }
            tokio::select! {
                biased;
                _ = client.cancellation.cancelled() => break None,
                frame = self.control.recv() => {
                    if frame.is_some() {
                        client.control_pending.fetch_sub(1, Ordering::AcqRel);
                    }
                    break frame;
                }
                () = &mut notified => {
                    if let Some(frame) = client.data.try_recv() {
                        break Some(frame);
                    }
                }
            }
        }
    }

    pub fn try_recv(&mut self) -> Option<Outbound> {
        if self.terminated {
            return None;
        }
        let client = &self.connection.client;
        if client.cancellation.is_cancelled() {
            self.terminated = true;
            return client.terminal.lock().take();
        }
        if client.control_pending.load(Ordering::Acquire) != 0
            && let Ok(frame) = self.control.try_recv()
        {
            client.control_pending.fetch_sub(1, Ordering::AcqRel);
            return Some(frame);
        }
        client.data.try_recv()
    }
}

impl Drop for OutboundReceiver {
    fn drop(&mut self) {
        self.connection.cleanup();
        let mut state = self.connection.client.data.state.lock();
        state.closed = true;
        state.waiting = false;
        state.frame = None;
    }
}

#[inline]
fn client_eligible(client: &Client, plan_version: u64, generation: u64, only_new: bool) -> bool {
    client.state.load(Ordering::Acquire) == CLIENT_OPEN
        && client.fresh_from.load(Ordering::Acquire) <= generation
        && client.plan_version.load(Ordering::Acquire) == plan_version
        && (!only_new || client.last_generation.load(Ordering::Acquire) != generation)
}

struct HubInner {
    schema: Schema,
    provider: Arc<dyn StateProvider>,
    groups: ArcSwap<ClientGroups>,
    has_state_clients: AtomicBool,
    /// Upper bound across all clients' `fresh_from` acknowledgements so `run`
    /// can skip its per-client stale-capture pre-scan when `<= generation`.
    max_fresh_from: AtomicU64,
    clients: Mutex<HashMap<ClientId, Arc<Client>>>,
    accepting: AtomicBool,
    next_id: AtomicU64,
    wake: watch::Sender<u64>,
    writable: watch::Sender<u64>,
    /// Set while a `writable` change is published but not yet consumed by
    /// `run`; see `wake_writable`.
    writable_pending: AtomicBool,
    shutdown: CancellationToken,
    #[cfg(feature = "test-harness")]
    replay_tick: std::sync::OnceLock<Arc<Notify>>,
}

#[derive(Clone)]
pub struct WebSocketHub(Arc<HubInner>);

pub struct Connection {
    id: ClientId,
    hub: WebSocketHub,
    client: Arc<Client>,
    fragments: Fragments,
}

/// Cloneable control-plane access that does not require the receive-side
/// `Connection` mutex.
#[derive(Clone)]
pub struct ConnectionControl {
    id: ClientId,
    client: Arc<Client>,
    hub: WebSocketHub,
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock()
}

impl WebSocketHub {
    pub fn new(schema: Schema, provider: Arc<dyn StateProvider>) -> Self {
        let (wake, _) = watch::channel(0);
        let (writable, _) = watch::channel(0);
        Self(Arc::new(HubInner {
            schema,
            provider,
            groups: ArcSwap::from_pointee(ClientGroups::default()),
            has_state_clients: AtomicBool::new(false),
            max_fresh_from: AtomicU64::new(0),
            clients: Mutex::new(HashMap::new()),
            accepting: AtomicBool::new(true),
            next_id: AtomicU64::new(1),
            wake,
            writable,
            writable_pending: AtomicBool::new(false),
            shutdown: CancellationToken::new(),
            #[cfg(feature = "test-harness")]
            replay_tick: std::sync::OnceLock::new(),
        }))
    }

    fn publish_groups_locked(&self, clients: &HashMap<ClientId, Arc<Client>>) {
        let groups = build_groups(clients);
        self.0
            .has_state_clients
            .store(groups.has_state_clients(), Ordering::Release);
        self.0.groups.store(Arc::new(groups));
    }

    /// Select a manually stepped cadence before any replay socket connects.
    #[cfg(feature = "test-harness")]
    pub(crate) fn replay_tick(&self) -> Arc<Notify> {
        Arc::clone(self.0.replay_tick.get_or_init(|| {
            assert_eq!(
                self.client_count(),
                0,
                "set replay cadence before connecting"
            );
            Arc::new(Notify::new())
        }))
    }

    /// Registers a transport writer. The channel is deliberately one frame
    /// deep: data publication never creates a per-client backlog.
    pub fn connect(&self) -> (Connection, OutboundReceiver) {
        self.connect_inner(true)
    }

    pub fn connect_commands(&self) -> (Connection, OutboundReceiver) {
        self.connect_inner(false)
    }

    fn connect_inner(&self, publishes_state: bool) -> (Connection, OutboundReceiver) {
        let id = self.0.next_id.fetch_add(1, Ordering::Relaxed);
        // Allow ordinary command bursts without disconnecting an otherwise
        // healthy recipient before its writer gets scheduled.
        let (control, control_receiver) = mpsc::channel(16);
        let cancellation = CancellationToken::new();
        let client = Arc::new(Client {
            state: AtomicU8::new(CLIENT_OPEN),
            last_generation: AtomicU64::new(u64::MAX),
            fresh_from: AtomicU64::new(0),
            plan_version: AtomicU64::new(0),
            control_pending: AtomicUsize::new(0),
            data: DataSlot::new(),
            publishes_state,
            cleaned: AtomicBool::new(false),
            filters: ArcSwap::from_pointee(FilterPlan::new(Vec::new())),
            control,
            cancellation,
            terminal: Mutex::new(None),
            demand: Mutex::new(None),
        });
        if publishes_state {
            match self.0.provider.demand(self.0.schema, &[]) {
                Ok(demand) => *lock_unpoisoned(&client.demand) = demand,
                Err(_) => client.terminate_for_shutdown(GOING_AWAY),
            }
        }
        {
            let mut clients = lock_unpoisoned(&self.0.clients);
            if self.0.accepting.load(Ordering::Acquire) && !client.cleaned.load(Ordering::Acquire) {
                clients.insert(id, Arc::clone(&client));
                self.publish_groups_locked(&clients);
            } else {
                client.terminate_for_shutdown(1001);
            }
        }
        self.wake();
        (
            Connection {
                id,
                hub: self.clone(),
                client: Arc::clone(&client),
                fragments: Fragments::default(),
            },
            OutboundReceiver {
                control: control_receiver,
                terminated: false,
                connection: ConnectionControl {
                    id,
                    client,
                    hub: self.clone(),
                },
            },
        )
    }

    pub fn client_count(&self) -> usize {
        self.0.groups.load().total
    }

    /// Rebuilds the pre-grouped client snapshot after a filter-plan change.
    fn rebuild_groups(&self) {
        let clients = lock_unpoisoned(&self.0.clients);
        self.publish_groups_locked(&clients);
    }

    pub fn wake(&self) {
        let next = self.0.wake.borrow().wrapping_add(1);
        self.0.wake.send_replace(next);
    }
    /// A transport finished writing `client`'s state frame. The generation
    /// observed here bounds what the client may receive next, so a pass that
    /// captured an older image before this acknowledgement cannot send it.
    fn write_completed(&self, client: &Client) {
        if client.state.load(Ordering::Acquire) != CLIENT_PENDING {
            return;
        }
        let generation = self
            .0
            .has_state_clients
            .load(Ordering::Acquire)
            .then(|| self.0.provider.capture(self.0.schema))
            .flatten()
            .map(|snapshot| snapshot.generation());
        if let Some(generation) = generation
            && client.last_generation.load(Ordering::Acquire) != generation
        {
            if client.fresh_from.load(Ordering::Relaxed) < generation {
                client.fresh_from.fetch_max(generation, Ordering::Release);
            }
            if self.0.max_fresh_from.load(Ordering::Relaxed) < generation {
                self.0
                    .max_fresh_from
                    .fetch_max(generation, Ordering::Release);
            }
        }
        if client
            .state
            .compare_exchange(
                CLIENT_PENDING,
                CLIENT_OPEN,
                Ordering::SeqCst,
                Ordering::Acquire,
            )
            .is_ok()
            && let Some(generation) = generation
        {
            #[cfg(feature = "test-harness")]
            let manual_cadence = self.0.replay_tick.get().is_some();
            #[cfg(not(feature = "test-harness"))]
            let manual_cadence = false;
            // A non-lagging client that already received `generation` needs no
            // immediate catch-up pass: cadence delivery handles the next tick.
            if manual_cadence || client.last_generation.load(Ordering::SeqCst) != generation {
                self.wake_writable(generation);
            }
        }
    }
    fn wake_writable(&self, generation: u64) {
        // An unconsumed change already carrying this ceiling makes `run` read
        // every client's state after this caller's OPEN transition: the SeqCst
        // fences pair with the one after `run` clears the flag. Re-sending it
        // would only repeat the watch's eight-shard waiter notification.
        std::sync::atomic::fence(Ordering::SeqCst);
        if self.0.writable_pending.load(Ordering::SeqCst) && *self.0.writable.borrow() == generation
        {
            return;
        }
        self.0.writable_pending.store(true, Ordering::SeqCst);
        self.0.writable.send_replace(generation);
    }

    /// Marks the observed `writable` change as consumed. Client states are read
    /// only after this fence, so acknowledgements that skipped notifying are seen.
    fn writable_consumed(&self) {
        self.0.writable_pending.store(false, Ordering::SeqCst);
        std::sync::atomic::fence(Ordering::SeqCst);
    }

    /// Seals the hub and closes every registered transport. The registry is
    /// cleared while holding the same lock used by `connect`, so no client can
    /// race into the hub after the seal point.
    pub async fn close_all(&self, code: u16) {
        let clients = {
            let mut map = lock_unpoisoned(&self.0.clients);
            self.0.accepting.store(false, Ordering::Release);
            let clients = std::mem::take(&mut *map);
            self.0.has_state_clients.store(false, Ordering::Release);
            self.0.groups.store(Arc::new(ClientGroups::default()));
            clients
        };
        for client in clients.values() {
            client.terminate_for_shutdown(code);
        }
        self.wake();
    }

    pub fn shutdown(&self) {
        self.0.shutdown.cancel();
        // Publication shutdown is not a transport Close command. Keep the
        // caller's explicit close_all policy while releasing every demand lease.
        let clients = {
            let mut map = lock_unpoisoned(&self.0.clients);
            self.0.accepting.store(false, Ordering::Release);
            let clients = std::mem::take(&mut *map);
            self.0.has_state_clients.store(false, Ordering::Release);
            self.0.groups.store(Arc::new(ClientGroups::default()));
            clients
        };
        for client in clients.values() {
            if !client.cleaned.swap(true, Ordering::AcqRel) {
                client.state.store(CLIENT_CLOSED, Ordering::Release);
                drop(lock_unpoisoned(&client.demand).take());
                client.cancellation.cancel();
            }
        }
    }

    /// Runs the schema publication loop. Spawn exactly one per schema.
    pub async fn run(&self) {
        let state_events = self.0.provider.subscribe(self.0.schema);
        let mut local_wake = self.0.wake.subscribe();
        let mut writable = self.0.writable.subscribe();
        // Subscribing marks any earlier change as seen; nothing will consume it.
        self.writable_consumed();
        let mut cached: Option<(u64, Bytes)> = None;
        let mut next_send_at = tokio::time::Instant::now();
        let sleep = tokio::time::sleep_until(next_send_at);
        tokio::pin!(sleep);
        let mut sleep_deadline = next_send_at;
        let mut only_new_generation = false;
        let mut generation_ceiling = None;
        let mut force_delivery = false;

        loop {
            if self.0.shutdown.is_cancelled() || state_events.has_changed().is_err() {
                break;
            }

            #[cfg(feature = "test-harness")]
            let manual_cadence = if let Some(tick) = self.0.replay_tick.get() {
                if !force_delivery {
                    tokio::select! {
                        _ = self.0.shutdown.cancelled() => break,
                        _ = tick.notified() => {}
                    }
                }
                // A replay tick does not require a changed snapshot, for
                // example after an invalid filter leaves the old plan intact.
                force_delivery = true;
                only_new_generation = false;
                generation_ceiling = None;
                true
            } else {
                false
            };

            if !self.0.has_state_clients.load(Ordering::Acquire) {
                tokio::select! {
                    _ = self.0.shutdown.cancelled() => break,
                    changed = local_wake.changed() => {
                        if changed.is_err() { break; }
                    },
                    changed = writable.changed() => {
                        if changed.is_err() { break; }
                        self.writable_consumed();
                    },
                }
                continue;
            }

            if !force_delivery && tokio::time::Instant::now() < next_send_at {
                if sleep_deadline != next_send_at {
                    sleep.as_mut().reset(next_send_at);
                    sleep_deadline = next_send_at;
                }
                tokio::select! {
                    _ = self.0.shutdown.cancelled() => break,
                    changed = local_wake.changed() => {
                        if changed.is_err() { break; }
                        only_new_generation = true;
                        generation_ceiling = None;
                        force_delivery = true;
                    },
                    changed = writable.changed() => {
                        if changed.is_err() { break; }
                        self.writable_consumed();
                        only_new_generation = true;
                        generation_ceiling = Some(*writable.borrow());
                        force_delivery = true;
                    },
                    () = &mut sleep => {
                        only_new_generation = false;
                        generation_ceiling = None;
                        force_delivery = false;
                    },
                }
                if self.0.shutdown.is_cancelled()
                    || state_events.has_changed().is_err()
                    || !self.0.has_state_clients.load(Ordering::Acquire)
                {
                    continue;
                }
            }

            // If a writer still owns a preceding state frame, keep this
            // explicit tick pending until that write finishes or it leaves.
            #[cfg(feature = "test-harness")]
            {
                let has_pending = manual_cadence
                    && self
                        .0
                        .groups
                        .load()
                        .all_state_clients()
                        .any(|client| client.state.load(Ordering::Acquire) == CLIENT_PENDING);
                if has_pending {
                    tokio::select! {
                        _ = self.0.shutdown.cancelled() => break,
                        changed = writable.changed() => {
                            if changed.is_err() { break; }
                            self.writable_consumed();
                        },
                        changed = local_wake.changed() => {
                            if changed.is_err() { break; }
                        },
                    }
                    continue;
                }
            }

            let cadence_due = !force_delivery;
            let recapture = {
                let groups = self.0.groups.load();
                let has_writable = groups
                    .all_state_clients()
                    .any(|client| client.state.load(Ordering::Acquire) == CLIENT_OPEN);
                if has_writable && let Some(snapshot) = self.0.provider.capture(self.0.schema) {
                    let generation = snapshot.generation();
                    if generation_ceiling.is_some_and(|ceiling| generation > ceiling) {
                        only_new_generation = false;
                        generation_ceiling = None;
                        force_delivery = false;
                        continue;
                    }
                    // A client that became writable during this pass may have
                    // acknowledged a newer image than this capture: recapture
                    // rather than encode or send stale state to anyone.
                    if self.0.max_fresh_from.load(Ordering::Acquire) > generation
                        && groups.all_state_clients().any(|client| {
                            client.state.load(Ordering::Acquire) == CLIENT_OPEN
                                && client.fresh_from.load(Ordering::Acquire) > generation
                        })
                    {
                        true
                    } else {
                        if !groups.plain.is_empty() {
                            let mut plain_payload: Option<Option<Bytes>> = None;
                            for entry in &groups.plain {
                                if !client_eligible(
                                    &entry.client,
                                    entry.plan_version,
                                    generation,
                                    only_new_generation,
                                ) {
                                    continue;
                                }
                                let payload = plain_payload.get_or_insert_with(|| {
                                    if cached.as_ref().is_none_or(|(seen, _)| *seen != generation) {
                                        cached = snapshot
                                            .encode_unfiltered()
                                            .ok()
                                            .map(|bytes| (generation, bytes));
                                    }
                                    cached.as_ref().map(|(_, bytes)| bytes.clone())
                                });
                                if let Some(payload) = payload {
                                    entry.client.send_data(
                                        payload.clone(),
                                        generation,
                                        only_new_generation,
                                    );
                                }
                            }
                        }
                        for group in &groups.shared {
                            let mut group_payload: Option<Option<Bytes>> = None;
                            for entry in &group.clients {
                                if !client_eligible(
                                    &entry.client,
                                    entry.plan_version,
                                    generation,
                                    only_new_generation,
                                ) {
                                    continue;
                                }
                                let payload = group_payload.get_or_insert_with(|| {
                                    snapshot.encode_filtered(&group.plan.filters).ok()
                                });
                                if let Some(payload) = payload {
                                    entry.client.send_data(
                                        payload.clone(),
                                        generation,
                                        only_new_generation,
                                    );
                                }
                            }
                        }
                        for entry in &groups.unique {
                            if !client_eligible(
                                &entry.client,
                                entry.plan_version,
                                generation,
                                only_new_generation,
                            ) {
                                continue;
                            }
                            if let Ok(payload) = snapshot.encode_filtered(&entry.plan.filters) {
                                entry
                                    .client
                                    .send_data(payload, generation, only_new_generation);
                            }
                        }
                        false
                    }
                } else {
                    false
                }
            };
            if recapture {
                force_delivery = true;
                continue;
            }

            generation_ceiling = None;
            force_delivery = false;
            only_new_generation = false;
            if cadence_due {
                next_send_at =
                    tokio::time::Instant::now() + self.0.provider.poll_rate(self.0.schema);
            }
        }
        self.shutdown();
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod demand_tests;

#[cfg(test)]
#[path = "websocket/tests/stale_capture.rs"]
mod stale_capture_tests;

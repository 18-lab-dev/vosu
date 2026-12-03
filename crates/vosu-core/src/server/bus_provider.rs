//! Production bus-backed provider. The adapter owns selectors, typed decoding and
//! wire semantics; this module owns latest-only caches and connection demand.
//! Adapter-backed behavior is pinned by the root `tests/bus_provider.rs`.
mod demand;
pub mod identity;
use crate::server::{
    routes::{CachedJson, StateJsonProvider, StateRoute},
    websocket::{Schema, StateDemand, StateProvider, StateSnapshot},
};
use bytes::Bytes;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::watch;
use vosu_surface::filter::Filter;
use vosu_surface::{
    projection::{Projection, ProjectionError, ProjectionView},
    requester::BundledRequester,
    state::{
        CapturedSelection, IdentifiedRoster, IdentifiedSession, SessionTarget, SurfaceSubscription,
    },
};

type Adapter = dyn Projection<Filter, Bytes>;
type View = dyn ProjectionView<Filter, Bytes>;
/// Longest an HTTP read waits for retained derived work (the streamCompanion
/// chart job) already in flight for its exact inputs, before falling back to
/// the pinned chart-less bytes. 1.x always served chart facts, so one-shot
/// readers must not race their own release. Measured 2026-11-24, release
/// build, Ryzen 9 9950X3D pinned to CPUs 0-7 (non-exclusive), 60 cold
/// `BeatmapCache::load` + projection runs each: oracle fixture chart p99
/// 0.23 ms; 33 KB `2785319.osu` p99 4.62 ms; 243 KB / 7,052-line
/// "The Unforgiving \[Marathon\]" p99 40.08 ms. Bound = 2 × the marathon p99,
/// well under the 500 ms cap (docs/testing/benchmarks.md, M4a section).
pub const DERIVED_HTTP_WAIT: Duration = Duration::from_millis(80);

pub struct BusStateProvider {
    schema: Schema,
    requester: Arc<dyn BundledRequester>,
    adapter: Arc<Adapter>,
    selectors: Vec<vosu_plugin_api::Selector>,
    cadence: Duration,
    events: watch::Sender<u64>,
    latest: parking_lot::Mutex<Latest>,
    demand: Arc<demand::Registry>,
}
#[derive(Default)]
struct Latest {
    generation: u64,
    snapshot: Option<Arc<Snapshot>>,
    checked: Option<CheckedMetadata>,
}
/// Coherent session/roster/bus-revision identity last verified to match
/// `Latest::snapshot`. An empty-selector probe returns these fields without
/// projecting or cloning the full selected CBOR tree; when they match, the
/// selected values of a real bus requester cannot have changed.
struct CheckedMetadata {
    session: Option<IdentifiedSession>,
    focus_revision: u64,
    roster: IdentifiedRoster,
    revision: u64,
}
impl CheckedMetadata {
    fn from_capture(capture: &CapturedSelection) -> Self {
        Self {
            session: capture.session.clone(),
            focus_revision: capture.focus_revision,
            roster: capture.roster.clone(),
            revision: capture.revision,
        }
    }

    fn matches(&self, capture: &CapturedSelection) -> bool {
        self.revision == capture.revision
            && self.focus_revision == capture.focus_revision
            && self.roster.revision == capture.roster.revision
            && self.session == capture.session
            && self.roster.sessions == capture.roster.sessions
    }
}
struct Snapshot {
    capture: CapturedSelection,
    derived: u64,
    view: Result<Arc<View>, ProjectionError>,
    generation: u64,
    unfiltered: OnceLock<Result<Bytes, String>>,
    http: OnceLock<CachedJson>,
}
impl StateSnapshot for Snapshot {
    fn generation(&self) -> u64 {
        self.generation
    }
    fn encode_unfiltered(&self) -> Result<Bytes, String> {
        self.unfiltered
            .get_or_init(|| self.view.as_ref().map_err(ToString::to_string)?.encode(&[]))
            .clone()
    }
    fn encode_filtered(&self, filters: &[Filter]) -> Result<Bytes, String> {
        self.view
            .as_ref()
            .map_err(ToString::to_string)?
            .encode(filters)
    }
}
impl Snapshot {
    /// The production HTTP result of exactly this snapshot, shared by the state
    /// route and the test-harness capture.
    fn http(&self) -> CachedJson {
        self.http
            .get_or_init(|| {
                if self.capture.session.is_none()
                    || matches!(self.view, Err(ProjectionError::NotReady))
                {
                    return CachedJson::NotReady;
                }
                match self.encode_unfiltered() {
                    Ok(bytes) => CachedJson::Ready(bytes),
                    Err(error) => failed(error),
                }
            })
            .clone()
    }
}
impl BusStateProvider {
    pub fn new(
        schema: Schema,
        requester: Arc<dyn BundledRequester>,
        adapter: Arc<Adapter>,
        cadence: Duration,
    ) -> Self {
        let selectors = adapter.selectors();
        let events = watch::channel(0).0;
        let demand = demand::Registry::new(adapter.clone(), requester.clone(), events.clone());
        Self {
            schema,
            requester,
            adapter,
            cadence,
            events,
            demand,
            latest: parking_lot::Mutex::new(Latest::default()),
            selectors,
        }
    }
    fn finish_snapshot(&self, latest: &mut Latest, capture: CapturedSelection) -> Arc<Snapshot> {
        let derived = self.adapter.revision();
        if let Some(snapshot) = &latest.snapshot
            && snapshot.derived == derived
            && same_inputs(self.adapter.as_ref(), &snapshot.capture, &capture)
        {
            let snapshot = Arc::clone(snapshot);
            latest.checked = Some(CheckedMetadata::from_capture(&capture));
            return snapshot;
        }
        latest.generation = latest.generation.wrapping_add(1);
        let view = self.adapter.decode(capture.clone());
        let derived = view.as_ref().map_or(derived, |view| view.revision());
        latest.checked = Some(CheckedMetadata::from_capture(&capture));
        let snapshot = Arc::new(Snapshot {
            view,
            capture,
            derived,
            generation: latest.generation,
            unfiltered: OnceLock::new(),
            http: OnceLock::new(),
        });
        latest.snapshot = Some(Arc::clone(&snapshot));
        snapshot
    }

    fn snapshot(&self) -> Result<Arc<Snapshot>, String> {
        // Serialize captures as well as replacements: a delayed old capture must
        // not evict a newer one. This is not a host/state-bus lock.
        let mut latest_guard = self.latest.lock();
        let latest = &mut *latest_guard;
        let derived = self.adapter.revision();
        let capture = if let Some(snapshot) = &latest.snapshot
            && snapshot.derived == derived
            && !self.selectors.is_empty()
            && !snapshot.capture.values.is_empty()
        {
            let probe = self
                .requester
                .capture(SessionTarget::Focused, &[])
                .map_err(|e| e.to_string())?;
            if probe.values.is_empty() {
                if latest
                    .checked
                    .as_ref()
                    .is_some_and(|checked| checked.matches(&probe))
                    && self.adapter.revision() == snapshot.derived
                {
                    return Ok(Arc::clone(snapshot));
                }
                self.requester
                    .capture(SessionTarget::Focused, &self.selectors)
                    .map_err(|e| e.to_string())?
            } else {
                // Requesters that ignore selector filtering already returned
                // the full selection in `probe`; reuse it directly.
                probe
            }
        } else {
            self.requester
                .capture(SessionTarget::Focused, &self.selectors)
                .map_err(|e| e.to_string())?
        };
        Ok(self.finish_snapshot(latest, capture))
    }

    /// Synchronous HTTP read fast path for adapters without background derived
    /// work: returns the already-encoded `CachedJson` directly on a metadata
    /// probe hit without cloning `Arc<Snapshot>` or boxing an async timeout.
    fn snapshot_http(&self) -> CachedJson {
        let mut latest_guard = self.latest.lock();
        let latest = &mut *latest_guard;
        let derived = self.adapter.revision();
        let capture = if let Some(snapshot) = &latest.snapshot
            && snapshot.derived == derived
            && !self.selectors.is_empty()
            && !snapshot.capture.values.is_empty()
        {
            let probe = match self.requester.capture(SessionTarget::Focused, &[]) {
                Ok(probe) => probe,
                Err(error) => return failed(error.to_string()),
            };
            if probe.values.is_empty() {
                if latest
                    .checked
                    .as_ref()
                    .is_some_and(|checked| checked.matches(&probe))
                    && self.adapter.revision() == snapshot.derived
                {
                    if let Some(cached) = snapshot.http.get() {
                        return cached.clone();
                    }
                    let snapshot = Arc::clone(snapshot);
                    drop(latest_guard);
                    return snapshot.http();
                }
                match self.requester.capture(SessionTarget::Focused, &self.selectors) {
                    Ok(capture) => capture,
                    Err(error) => return failed(error.to_string()),
                }
            } else {
                probe
            }
        } else {
            match self.requester.capture(SessionTarget::Focused, &self.selectors) {
                Ok(capture) => capture,
                Err(error) => return failed(error.to_string()),
            }
        };
        let snapshot = self.finish_snapshot(latest, capture);
        drop(latest_guard);
        snapshot.http()
    }

    /// Observes the existing cache without capturing, decoding or encoding.
    #[cfg(feature = "bench-harness")]
    pub(crate) fn cached_generation(&self) -> u64 {
        self.latest.lock().generation
    }
    /// The exact selection this provider's adapter decoded for one snapshot,
    /// with the production HTTP result of that same snapshot. Derived work is
    /// retained exactly as by a one-shot HTTP read, but never awaited: there is
    /// one `snapshot()` call, no second capture, subscription, sampling demand
    /// or retained history. Envelope encoding happens later, outside the
    /// provider lock.
    #[cfg(feature = "test-harness")]
    pub fn capture_for_harness(
        &self,
    ) -> Result<super::adapter_capture::AdapterCaptureSample, String> {
        use super::adapter_capture::{AdapterCaptureSample, DerivedStatus};
        let _retained = self.adapter.retain(&[]);
        let snapshot = self.snapshot()?;
        let http = snapshot.http();
        let derived = if self.adapter.changes().is_none() {
            DerivedStatus::None
        } else if self.adapter.pending() || self.adapter.revision() != snapshot.derived {
            DerivedStatus::Pending
        } else {
            DerivedStatus::Ready
        };
        Ok(AdapterCaptureSample {
            schema: self.schema,
            provider_generation: snapshot.generation,
            capture: snapshot.capture.clone(),
            derived_revision: snapshot.derived,
            derived,
            http,
        })
    }
}
fn same_inputs(adapter: &Adapter, left: &CapturedSelection, right: &CapturedSelection) -> bool {
    // Namespace revisions are too broad: precise-only publications must not
    // discard a regular view. Compare exactly the authorized selected image.
    left.session == right.session
        && left.focus_revision == right.focus_revision
        && left.roster == right.roster
        && (Arc::ptr_eq(&left.values, &right.values)
            || identity::same_entries(&left.values, &right.values, |entry, field| {
                adapter.observes_field(entry, field)
            }))
}

impl StateProvider for BusStateProvider {
    fn poll_rate(&self, _: Schema) -> Duration {
        self.cadence
    }
    fn subscribe(&self, _: Schema) -> watch::Receiver<u64> {
        self.events.subscribe()
    }
    fn capture(&self, schema: Schema) -> Option<Arc<dyn StateSnapshot>> {
        if schema != self.schema {
            return None;
        }
        self.snapshot()
            .ok()
            .map(|snapshot| snapshot as Arc<dyn StateSnapshot>)
    }
    fn demand(
        &self,
        schema: Schema,
        filters: &[Filter],
    ) -> Result<Option<Box<dyn StateDemand>>, String> {
        if schema != self.schema {
            return Err("provider schema mismatch".into());
        }
        self.demand.acquire(filters).map(Some)
    }
}
impl StateJsonProvider for BusStateProvider {
    fn cached_json(
        &self,
        route: StateRoute,
    ) -> crate::server::routes::ProviderFuture<'_, CachedJson> {
        let schema = match route {
            StateRoute::V1 => Schema::V1,
            StateRoute::V2 => Schema::V2,
            StateRoute::V2Precise => Schema::V2Precise,
            StateRoute::StreamCompanion => Schema::StreamCompanion,
        };
        if schema != self.schema {
            return Box::pin(std::future::ready(CachedJson::NotReady));
        }
        let retained = self.adapter.retain(&[]);
        // Subscribe before checking, so a completion cannot slip between.
        let Some(mut changes) = self.adapter.changes() else {
            let cached = self.snapshot_http();
            drop(retained);
            return Box::pin(std::future::ready(cached));
        };
        Box::pin(async move {
            let _retained = retained;
            let mut snapshot = self.snapshot();
            if snapshot.is_ok() {
                if self.adapter.pending() {
                    let _ = tokio::time::timeout(DERIVED_HTTP_WAIT, async {
                        while self.adapter.pending() {
                            if changes.changed().await.is_err() {
                                break;
                            }
                        }
                    })
                    .await;
                }
                // Work may also have completed between decode and the check.
                if snapshot
                    .as_ref()
                    .is_ok_and(|current| current.derived != self.adapter.revision())
                {
                    snapshot = self.snapshot();
                }
            }
            match snapshot {
                Ok(snapshot) => snapshot.http(),
                Err(error) => failed(error),
            }
        })
    }
}
fn failed(error: String) -> CachedJson {
    CachedJson::Failed {
        status: axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        body: Bytes::from(
            serde_json::to_vec(&serde_json::json!({"error": error}))
                .expect("error JSON serializes"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use vosu_plugin_api::{CborValue, Selector, StateEntry};
    use vosu_surface::{
        files::{FileError, FilesRequester, OpenedFile, Operation, RootLease},
        resources::{PublishedResource, ResourceRequester},
        routes::{RegistrationError, RegistrationLease, RouteDescriptor, RouteProvider},
        state::SurfaceError,
    };

    struct ProbeRequester {
        image: Mutex<CapturedSelection>,
        honors_empty: bool,
        probe_captures: AtomicUsize,
        full_captures: AtomicUsize,
    }

    impl ProbeRequester {
        fn new(image: CapturedSelection, honors_empty: bool) -> Arc<Self> {
            Arc::new(Self {
                image: Mutex::new(image),
                honors_empty,
                probe_captures: AtomicUsize::new(0),
                full_captures: AtomicUsize::new(0),
            })
        }
    }

    impl FilesRequester for ProbeRequester {
        fn declared_root(&self, _: &IdentifiedSession, _: &str) -> Result<RootLease, FileError> {
            Err(FileError::PermissionDenied)
        }
        fn open_calculation_path(
            &self,
            _: &IdentifiedSession,
            _: &str,
        ) -> Operation<'_, OpenedFile> {
            Box::pin(async { Err(FileError::PermissionDenied) })
        }
    }

    impl ResourceRequester for ProbeRequester {
        fn open_published_resource(
            &self,
            _: &IdentifiedSession,
            _: &str,
        ) -> Operation<'_, PublishedResource> {
            Box::pin(async { Err(FileError::NotFound) })
        }
    }

    impl BundledRequester for ProbeRequester {
        fn capture(
            &self,
            _: SessionTarget,
            selectors: &[Selector],
        ) -> Result<CapturedSelection, SurfaceError> {
            let mut image = self.image.lock().unwrap().clone();
            if selectors.is_empty() {
                self.probe_captures.fetch_add(1, Ordering::SeqCst);
                if self.honors_empty {
                    image.namespace_revisions = Arc::from([]);
                    image.values = Arc::from([]);
                }
            } else {
                self.full_captures.fetch_add(1, Ordering::SeqCst);
            }
            Ok(image)
        }
        fn capture_roster(&self, _: &str) -> Result<IdentifiedRoster, SurfaceError> {
            Ok(self.image.lock().unwrap().roster.clone())
        }
        fn subscribe(
            &self,
            _: SessionTarget,
            _: Vec<Selector>,
        ) -> Result<SurfaceSubscription, SurfaceError> {
            Err(SurfaceError::UnknownReader)
        }
        fn register_routes(
            &self,
            _: Vec<(RouteDescriptor, Arc<dyn RouteProvider>)>,
        ) -> Result<RegistrationLease, RegistrationError> {
            Err(RegistrationError::UnknownRequester)
        }
    }

    struct StubAdapter {
        decodes: AtomicUsize,
        derived: AtomicU64,
    }

    struct StubView {
        score: i128,
        revision: u64,
    }

    impl Projection<Filter, Bytes> for StubAdapter {
        fn selectors(&self) -> Vec<Selector> {
            vec![Selector {
                ns: "vosu.osu".into(),
                pointer: "/play/score".into(),
            }]
        }
        fn demand_selectors(&self, _: &[Filter]) -> Vec<Selector> {
            self.selectors()
        }
        fn decode(&self, capture: CapturedSelection) -> Result<Arc<View>, ProjectionError> {
            self.decodes.fetch_add(1, Ordering::SeqCst);
            let score = match capture.values.first().and_then(|e| e.value.as_ref()) {
                Some(CborValue::Integer(value)) => i128::from(*value),
                _ => -1,
            };
            Ok(Arc::new(StubView {
                score,
                revision: self.revision(),
            }))
        }
        fn revision(&self) -> u64 {
            self.derived.load(Ordering::SeqCst)
        }
    }

    impl ProjectionView<Filter, Bytes> for StubView {
        fn revision(&self) -> u64 {
            self.revision
        }
        fn encode(&self, _: &[Filter]) -> Result<Bytes, String> {
            Ok(Bytes::from(format!("{{\"score\":{}}}", self.score)))
        }
    }

    fn sample_image(score: i64, revision: u64) -> CapturedSelection {
        let session = IdentifiedSession {
            session: "s1".into(),
            generation: 1,
            owner: "vosu.osu".into(),
            owner_instance: 1,
            game: "osu".into(),
            variant: "stable".into(),
            foreground: Some(true),
        };
        CapturedSelection {
            session: Some(session.clone()),
            focus_revision: 1,
            roster: IdentifiedRoster {
                revision: 1,
                sessions: Arc::from([session]),
            },
            revision,
            namespace_revisions: Arc::from([("vosu.osu".to_owned(), revision)]),
            values: Arc::from([StateEntry {
                ns: "vosu.osu".into(),
                pointer: "/play/score".into(),
                value: Some(CborValue::Integer(score.into())),
                error: None,
            }]),
        }
    }

    #[test]
    fn metadata_probe_avoids_full_capture_when_unchanged_and_tracks_irrelevant_revisions() {
        let requester = ProbeRequester::new(sample_image(10, 1), true);
        let adapter = Arc::new(StubAdapter {
            decodes: AtomicUsize::new(0),
            derived: AtomicU64::new(0),
        });
        let provider = BusStateProvider::new(
            Schema::V2,
            requester.clone(),
            adapter.clone(),
            Duration::from_secs(1),
        );

        let first = provider.snapshot().unwrap();
        assert_eq!(requester.full_captures.load(Ordering::SeqCst), 1);
        assert_eq!(requester.probe_captures.load(Ordering::SeqCst), 0);
        assert_eq!(adapter.decodes.load(Ordering::SeqCst), 1);

        // Unchanged metadata hits the probe fast path without a full capture.
        let second = provider.snapshot().unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(requester.full_captures.load(Ordering::SeqCst), 1);
        assert_eq!(requester.probe_captures.load(Ordering::SeqCst), 1);

        // A revision bump whose selected values are unchanged re-checks once,
        // keeps the existing snapshot, and caches the new checked revision.
        requester.image.lock().unwrap().revision = 2;
        let third = provider.snapshot().unwrap();
        assert!(Arc::ptr_eq(&first, &third));
        assert_eq!(requester.full_captures.load(Ordering::SeqCst), 2);
        assert_eq!(requester.probe_captures.load(Ordering::SeqCst), 2);
        assert_eq!(adapter.decodes.load(Ordering::SeqCst), 1);

        let fourth = provider.snapshot().unwrap();
        assert!(Arc::ptr_eq(&first, &fourth));
        assert_eq!(requester.full_captures.load(Ordering::SeqCst), 2);
        assert_eq!(requester.probe_captures.load(Ordering::SeqCst), 3);

        // A real value change or derived revision change refreshes the snapshot.
        *requester.image.lock().unwrap() = sample_image(20, 3);
        let fifth = provider.snapshot().unwrap();
        assert_eq!(fifth.generation(), first.generation() + 1);
        assert_eq!(fifth.encode_unfiltered().unwrap(), r#"{"score":20}"#);
        assert_eq!(requester.full_captures.load(Ordering::SeqCst), 3);
        assert_eq!(adapter.decodes.load(Ordering::SeqCst), 2);

        adapter.derived.store(1, Ordering::SeqCst);
        let sixth = provider.snapshot().unwrap();
        assert_eq!(sixth.generation(), fifth.generation() + 1);
        assert_eq!(requester.full_captures.load(Ordering::SeqCst), 4);
        assert_eq!(adapter.decodes.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn probe_fallback_supports_requesters_that_ignore_empty_selectors() {
        let requester = ProbeRequester::new(sample_image(10, 1), false);
        let adapter = Arc::new(StubAdapter {
            decodes: AtomicUsize::new(0),
            derived: AtomicU64::new(0),
        });
        let provider = BusStateProvider::new(
            Schema::V2,
            requester.clone(),
            adapter.clone(),
            Duration::from_secs(1),
        );

        let first = provider.snapshot().unwrap();
        assert_eq!(requester.full_captures.load(Ordering::SeqCst), 1);
        assert_eq!(requester.probe_captures.load(Ordering::SeqCst), 0);

        // Mutate the value without changing revision: because the mock ignored
        // `&[]` and returned values, `same_inputs` runs directly in one call.
        *requester.image.lock().unwrap() = sample_image(99, 1);
        let second = provider.snapshot().unwrap();
        assert_eq!(requester.full_captures.load(Ordering::SeqCst), 1);
        assert_eq!(requester.probe_captures.load(Ordering::SeqCst), 1);
        assert_eq!(second.generation(), first.generation() + 1);
        assert_eq!(second.encode_unfiltered().unwrap(), r#"{"score":99}"#);
    }
}

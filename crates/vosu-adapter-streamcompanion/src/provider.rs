//! Unmounted streamCompanion provider with consumer-owned chart work.
use crate::{
    derived::{ChartKey, ChartWorker, Counts, DerivedChart, Job},
    view::View,
};
use bytes::Bytes;
use std::sync::{Arc, Mutex, OnceLock};
use vosu_adapter_support::filtered::{project_to_bytes, selects_path};
use vosu_plugin_api::Selector;
use vosu_surface::filter::Filter;
use vosu_surface::{
    projection::{Projection, ProjectionError, ProjectionView},
    requester::BundledRequester,
    state::CapturedSelection,
};

pub struct Provider {
    state: Arc<Mutex<State>>,
}
struct State {
    worker: Option<ChartWorker>,
    dependents: usize,
    last: Option<Result<Option<Job>, crate::Error>>,
    key: Option<ChartKey>,
    chart: Option<Arc<DerivedChart>>,
    revision: u64,
}
impl State {
    fn refresh(&mut self) -> Option<Arc<DerivedChart>> {
        let chart = self
            .key
            .as_ref()
            .and_then(|key| self.worker.as_ref()?.current_for(key));
        let same = match (&chart, &self.chart) {
            (None, None) => true,
            (Some(left), Some(right)) => Arc::ptr_eq(left, right),
            _ => false,
        };
        if !same {
            self.revision = self.revision.wrapping_add(1);
            self.chart = chart;
        }
        self.chart.clone()
    }
}
impl Provider {
    pub fn new(requester: Arc<dyn BundledRequester>) -> Self {
        Self::with_worker(ChartWorker::new(requester))
    }
    #[cfg(any(test, feature = "test-harness"))]
    pub fn with_fixture_engine(
        requester: Arc<dyn BundledRequester>,
        engine: Arc<dyn vosu_osu_calc::beatmap::BeatmapEngine + Send + Sync>,
    ) -> Self {
        Self::with_worker(ChartWorker::with_fixture_engine(requester, engine))
    }
    fn with_worker(worker: ChartWorker) -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                worker: Some(worker),
                dependents: 0,
                last: None,
                key: None,
                chart: None,
                revision: 0,
            })),
        }
    }
    /// Composition must await this before dropping the provider.
    pub async fn shutdown(&self) -> Result<Counts, crate::Error> {
        let worker = {
            let mut state = self.state.lock().unwrap();
            state.key = None;
            state.chart = None;
            state.last = None;
            state.revision = state.revision.wrapping_add(1);
            state.worker.take()
        };
        match worker {
            Some(worker) => worker.shutdown().await,
            None => Ok(Counts::default()),
        }
    }
    pub fn counts(&self) -> Counts {
        self.state
            .lock()
            .unwrap()
            .worker
            .as_ref()
            .map_or(Counts::default(), ChartWorker::counts)
    }
}
struct Retained(Arc<Mutex<State>>);
impl Drop for Retained {
    fn drop(&mut self) {
        let mut state = self.0.lock().unwrap();
        state.dependents -= 1;
        if state.dependents == 0 {
            // The worker keeps the selected key's in-flight job and completed
            // chart: a one-shot reader releasing early must not cancel it.
            state.key = None;
            state.refresh();
        }
    }
}
const CHART_FIELDS: &[&str] = &[
    "mStars",
    "ar",
    "mAR",
    "od",
    "mOD",
    "cs",
    "mCS",
    "hp",
    "mHP",
    "bpm",
    "mainBpm",
    "maxBpm",
    "minBpm",
    "mMainBpm",
    "mMaxBpm",
    "mMinBpm",
    "mBpm",
    "previewtime",
    "totaltime",
    "timeLeft",
    "drainingtime",
    "firstHitObjectTime",
    "mapStrains",
    "mapBreaks",
    "mapTimingPoints",
    "sliders",
    "circles",
    "spinners",
    "maxCombo",
];
fn needs_chart(filters: &[Filter]) -> bool {
    CHART_FIELDS
        .iter()
        .any(|field| selects_path(filters, &[field]))
}
impl Projection<Filter, Bytes> for Provider {
    fn selectors(&self) -> Vec<Selector> {
        crate::view::selectors()
    }
    fn demand_selectors(&self, filters: &[Filter]) -> Vec<Selector> {
        self.selectors()
            .into_iter()
            .filter(|selector| match selector.pointer.as_str() {
                "/keys/overlay" => selects_path(filters, &["keyOverlay"]),
                "/play/hitErrors/all" => selects_path(filters, &["hitErrors"]),
                "/play/preciseUnstableRate" => {
                    selects_path(filters, &["unstableRate"])
                        || selects_path(filters, &["convertedUnstableRate"])
                }
                "/resources/file" => needs_chart(filters),
                _ => true,
            })
            .collect()
    }
    fn retain(&self, filters: &[Filter]) -> Option<Box<dyn Send + Sync>> {
        if !needs_chart(filters) {
            return None;
        }
        let mut state = self.state.lock().unwrap();
        state.worker.as_ref()?;
        state.dependents += 1;
        if state.dependents == 1
            && let Some(candidate) = state.last.clone()
        {
            state.key = state
                .worker
                .as_mut()
                .and_then(|worker| worker.select_job(candidate).ok().flatten());
        }
        Some(Box::new(Retained(Arc::clone(&self.state))))
    }
    fn revision(&self) -> u64 {
        let mut state = self.state.lock().unwrap();
        state.refresh();
        state.revision
    }
    fn pending(&self) -> bool {
        let state = self.state.lock().unwrap();
        match (&state.key, &state.worker) {
            (Some(key), Some(worker)) => worker.pending_for(key),
            _ => false,
        }
    }
    fn changes(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        self.state
            .lock()
            .unwrap()
            .worker
            .as_ref()
            .map(ChartWorker::subscribe)
    }
    fn decode(
        &self,
        capture: CapturedSelection,
    ) -> Result<Arc<dyn ProjectionView<Filter, Bytes>>, ProjectionError> {
        // Keep the fast decoder allocation-free for ordinary captures. For
        // anything it cannot decode, the canonical decoder owns diagnostics,
        // pointer precedence, and support for richer CBOR such as tagged values.
        let input = match crate::parse_capture(&capture) {
            Ok(parsed) => Ok(parsed),
            Err(_) => match View::decode(capture.clone()) {
                Ok(view) => Err(Box::new(view)),
                Err(error) => {
                    let mut state = self.state.lock().unwrap();
                    state.last = None;
                    if let Some(worker) = state.worker.as_mut() {
                        worker.invalidate();
                    }
                    state.key = None;
                    state.refresh();
                    return Err(match error {
                        crate::Error::NotReady => ProjectionError::NotReady,
                        other => ProjectionError::Failed(other.to_string()),
                    });
                }
            },
        };
        // Chart read/calculation errors intentionally use the pinned not-ready
        // defaults. current_for never pairs an old completion with a new view.
        let job_candidate = match &input {
            Ok(parsed) => {
                let (mode, audio_length, mods) = parsed.chart_inputs();
                Job::from_capture(&capture, mode, audio_length, mods)
            }
            Err(view) => Job::from_view(view),
        };
        let key = job_candidate
            .as_ref()
            .ok()
            .and_then(|job| job.as_ref().map(|j| j.key.clone()));
        let (chart, revision) = {
            let mut state = self.state.lock().unwrap();
            if state.worker.is_none() {
                return Err(ProjectionError::Failed("provider is shut down".into()));
            }
            let dependent = state.dependents != 0;
            let state = &mut *state;
            let worker = state.worker.as_mut().unwrap();
            if !dependent {
                // No consumer: start nothing, but a different map cancels and
                // clears the previous key's job/result instead of keeping it.
                if worker.key().is_some_and(|selected| Some(selected) != key) {
                    worker.invalidate();
                }
                state.key = None;
            } else if key != state.key {
                state.key = worker.select_job(job_candidate.clone()).ok().flatten();
            }
            let chart = state.refresh();
            state.last = Some(job_candidate);
            (chart, state.revision)
        };
        let facts = chart.as_ref().map(|c| &c.facts);
        let encoded = match input {
            Ok(parsed) => parsed.encode(facts).map(Bytes::from),
            Err(view) => crate::encode(&view, facts),
        }
        .map_err(|error| error.to_string());
        Ok(Arc::new(Snapshot {
            capture,
            chart,
            revision,
            encoded,
            response: OnceLock::new(),
        }))
    }
}
struct Snapshot {
    capture: CapturedSelection,
    chart: Option<Arc<DerivedChart>>,
    revision: u64,
    encoded: Result<Bytes, String>,
    response: OnceLock<Result<crate::dto::Response, String>>,
}
impl ProjectionView<Filter, Bytes> for Snapshot {
    fn revision(&self) -> u64 {
        self.revision
    }
    fn encode(&self, filters: &[Filter]) -> Result<Bytes, String> {
        if filters.is_empty() {
            return self.encoded.clone();
        }
        let chart = self.chart.as_ref().map(|chart| &chart.facts);
        let response = self.response.get_or_init(|| {
            let view = View::decode(self.capture.clone()).map_err(|e| e.to_string())?;
            crate::build(&view, chart).map_err(|e| e.to_string())
        });
        Ok(project_to_bytes(
            response.as_ref().map_err(Clone::clone)?,
            filters,
        ))
    }
}

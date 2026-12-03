use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::{
    BeatmapCalculationUpdate, CalculationPhase, StateCalculationBackend, StateCalculationFuture,
    StateCalculationRequest, StateCalculationResult, StateWorkerError,
};
mod progressive;

use progressive::{GameplayTick, LiveGameplayState, PreparedLive};
use vosu_osu_calc::beatmap::{
    AppliedMod, BeatmapCache, BeatmapInput, ModSet, ParsedBeatmap, Ruleset as BeatmapRuleset,
    ScoringMode,
};
use vosu_osu_calc::live_beatmap::LiveBeatmapEngine;
use vosu_osu_calc::progressive::{
    CalculationOutcome, ClientScoring, GameplayGate, HitStatistics, LiveProgressiveBeatmap,
    ResultCalculator, ResultFrame, Ruleset,
};
#[cfg(test)]
use vosu_osu_calc::progressive::{GameplayCacheKey, GameplayCalculator, GameplayFrame};
use vosu_osu_model::enums::ClientType;
use vosu_osu_model::states::{CalculateMods, Mod, Statistics};
use vosu_osu_model::{mods_checksum, mods_for_calculation, safe_join};

fn applied_mods(mods: &[Mod]) -> Vec<AppliedMod> {
    mods.iter()
        .map(|value| AppliedMod {
            acronym: value.acronym.clone(),
            settings_json: value
                .settings
                .as_ref()
                .and_then(|settings| serde_json::to_string(settings).ok()),
        })
        .collect()
}

struct PreparedMods {
    source: Vec<Mod>,
    rate_bits: u64,
    client: ClientType,
    checksum: String,
    mod_set: ModSet,
    generation: u64,
}

impl PreparedMods {
    fn matches(&self, mods: &CalculateMods, client: ClientType) -> bool {
        self.client == client && self.rate_bits == mods.rate.to_bits() && self.source == mods.array
    }
}

struct PreparedMap {
    path: PathBuf,
    memory_identity: String,
    requested_mode: i64,
    scoring: ScoringMode,
    mods_generation: u64,
    parsed: Arc<ParsedBeatmap>,
    mode: Ruleset,
    first_object: f64,
    reset_fc_pp: f64,
    background_filename: Option<String>,
}

impl PreparedMap {
    fn matches(
        &self,
        request: &StateCalculationRequest,
        scoring: ScoringMode,
        mods_generation: u64,
    ) -> bool {
        self.path == request.input.beatmap_path
            && self.memory_identity == request.input.checksum
            && self.requested_mode == request.input.mode
            && self.scoring == scoring
            && self.mods_generation == mods_generation
    }
}

struct BackendState {
    cache: BeatmapCache<LiveBeatmapEngine>,
    prepared_mods: Option<PreparedMods>,
    prepared_map: Option<PreparedMap>,
    #[cfg(any(test, feature = "bench-harness"))]
    mods_preparation_count: u64,
    #[cfg(any(test, feature = "bench-harness"))]
    map_preparation_count: u64,
    live_key: Option<String>,
    live: Option<Arc<LiveProgressiveBeatmap>>,
    prepared_live: Option<PreparedLive>,
    reset_generation_seen: Option<u64>,
    reset_baseline_pending: bool,
    gameplay: LiveGameplayState,
    result: ResultCalculator,
    gameplay_error_count: u64,
    result_error_count: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BeatmapReadiness {
    Load,
    RetainTheme,
    RetainEventAndRetry,
    Retry,
}

fn beatmap_readiness(
    game_folder: &Path,
    beatmap_path: &Path,
    menu_folder: Option<&str>,
    filename: Option<&str>,
    client: ClientType,
) -> BeatmapReadiness {
    if client == ClientType::Stable {
        if game_folder.as_os_str().is_empty() {
            return BeatmapReadiness::RetainEventAndRetry;
        }
        let Some(filename) = filename else {
            return BeatmapReadiness::RetainEventAndRetry;
        };
        if !filename.ends_with(".osu") {
            return BeatmapReadiness::RetainEventAndRetry;
        }
        let Some(menu_folder) = menu_folder.filter(|folder| !folder.is_empty()) else {
            return BeatmapReadiness::Retry;
        };
        if menu_folder == "." {
            return BeatmapReadiness::RetainTheme;
        }
        return if beatmap_path.as_os_str().is_empty() {
            BeatmapReadiness::Retry
        } else {
            BeatmapReadiness::Load
        };
    }

    if game_folder.as_os_str().is_empty() {
        BeatmapReadiness::Retry
    } else if filename.is_none_or(str::is_empty) {
        BeatmapReadiness::RetainTheme
    } else if beatmap_path.as_os_str().is_empty() || menu_folder.is_none_or(str::is_empty) {
        BeatmapReadiness::Retry
    } else {
        BeatmapReadiness::Load
    }
}

fn parsed_background_filename(client: ClientType, background_file: &str) -> Option<String> {
    (client == ClientType::Stable).then(|| safe_join([background_file]))
}

fn retained_update(
    request: &StateCalculationRequest,
    rebuild_graph: bool,
    retry_state_key: bool,
) -> Option<BeatmapCalculationUpdate> {
    let previous = &request.current.regular.beatmap;
    previous.parsed.as_ref().map(|parsed| {
        let mut update = BeatmapCalculationUpdate::from_parsed_reusing(
            Arc::clone(parsed),
            request.play_time,
            if rebuild_graph {
                request.current.regular.menu.mp3_length
            } else {
                previous.graph_mp3_length
            },
            Some(previous),
        );
        update.event_only = !rebuild_graph;
        update.graph_event_only = rebuild_graph;
        update.retry_state_key = retry_state_key;
        update
    })
}

impl Default for BackendState {
    fn default() -> Self {
        Self {
            cache: BeatmapCache::new(LiveBeatmapEngine),
            prepared_mods: None,
            prepared_map: None,
            #[cfg(any(test, feature = "bench-harness"))]
            mods_preparation_count: 0,
            #[cfg(any(test, feature = "bench-harness"))]
            map_preparation_count: 0,
            live_key: None,
            live: None,
            prepared_live: None,
            reset_generation_seen: None,
            reset_baseline_pending: false,
            gameplay: LiveGameplayState::default(),
            result: ResultCalculator::default(),
            gameplay_error_count: 0,
            result_error_count: 0,
        }
    }
}

/// Stateful production backend. Construct one per reducer/instance so gradual
/// cursors, retry epochs, result cache omissions, and max-achieved PP cannot leak
/// between osu! processes.
pub struct LiveStateCalculationBackend {
    state: Arc<Mutex<BackendState>>,
}

impl Default for LiveStateCalculationBackend {
    fn default() -> Self {
        Self {
            state: Arc::new(Mutex::new(BackendState::default())),
        }
    }
}

impl LiveStateCalculationBackend {
    pub fn new() -> Self {
        Self::default()
    }

    /// Runs the production kernel without the runtime's blocking handoff.
    #[cfg(feature = "bench-harness")]
    pub fn calculate_for_bench(
        &self,
        request: StateCalculationRequest,
    ) -> Result<StateCalculationResult, StateWorkerError> {
        Self::calculate_sync(&self.state, request)
    }

    /// Detects an unintended map or mod re-preparation in a warmed fixture.
    #[cfg(feature = "bench-harness")]
    pub fn preparation_counts_for_bench(&self) -> (u64, u64) {
        let state = self.state.lock().expect("backend state lock");
        (state.mods_preparation_count, state.map_preparation_count)
    }

    fn calculate_sync(
        state: &Mutex<BackendState>,
        request: StateCalculationRequest,
    ) -> Result<StateCalculationResult, StateWorkerError> {
        let mut state = state
            .lock()
            .map_err(|_| StateWorkerError::Transition("calculation lock poisoned".into()))?;
        let calculation_reset =
            state.reset_generation_seen != Some(request.calculation_reset_generation);
        if calculation_reset {
            // Persist reset observation before any fallible map work so stale
            // gradual/result caches cannot survive a transient load failure.
            state.reset_generation_seen = Some(request.calculation_reset_generation);
            state.gameplay.reset_all_retaining_gradual();
            state.reset_baseline_pending = true;
            state.result.reset();
            state.gameplay_error_count = 0;
            state.result_error_count = 0;
        }
        match beatmap_readiness(
            &request.input.game_folder,
            &request.input.beatmap_path,
            request.input.menu_folder.as_deref(),
            request.input.filename.as_deref(),
            request.input.client_scoring,
        ) {
            BeatmapReadiness::Retry => {
                return Err(StateWorkerError::Transition(
                    "beatmap folder or filename is not ready".to_owned(),
                ));
            }
            BeatmapReadiness::RetainTheme => {
                let beatmap = retained_update(&request, true, false);
                return Ok(StateCalculationResult {
                    key: request.key,
                    beatmap,
                    gameplay: None,
                    result: None,
                });
            }
            BeatmapReadiness::RetainEventAndRetry => {
                let beatmap = retained_update(&request, false, true).unwrap_or_else(|| {
                    BeatmapCalculationUpdate {
                        event_only: true,
                        retry_state_key: true,
                        ..BeatmapCalculationUpdate::default()
                    }
                });
                return Ok(StateCalculationResult {
                    key: request.key,
                    beatmap: Some(beatmap),
                    gameplay: None,
                    result: None,
                });
            }
            BeatmapReadiness::Load => {}
        }

        let scoring = scoring_mode(request.input.client_scoring);
        let prepared_hit = state
            .prepared_mods
            .as_ref()
            .filter(|prepared| prepared.matches(&request.input.mods, request.input.client_scoring))
            .and_then(|mods| {
                state
                    .prepared_map
                    .as_ref()
                    .filter(|map| map.matches(&request, scoring, mods.generation))
            })
            .is_some();

        if !prepared_hit {
            let requested_mode = ruleset(request.input.mode)?;
            let beatmap_mode = beatmap_ruleset(requested_mode);
            let mods_hit = state.prepared_mods.as_ref().is_some_and(|prepared| {
                prepared.matches(&request.input.mods, request.input.client_scoring)
            });
            let candidate_mods = if mods_hit {
                None
            } else {
                let sanitized = mods_for_calculation(
                    &request.input.mods.array,
                    request.input.client_scoring == ClientType::Lazer,
                );
                let checksum = mods_checksum(&sanitized);
                let mod_set = ModSet::new(
                    checksum.clone(),
                    applied_mods(&sanitized),
                    request.input.mods.rate,
                )
                .map_err(transition_error)?;
                let generation = state
                    .prepared_mods
                    .as_ref()
                    .map_or(0, |prepared| prepared.generation.wrapping_add(1));
                Some(PreparedMods {
                    source: request.input.mods.array.clone(),
                    rate_bits: request.input.mods.rate.to_bits(),
                    client: request.input.client_scoring,
                    checksum,
                    mod_set,
                    generation,
                })
            };

            let parsed = {
                let BackendState {
                    cache,
                    prepared_mods,
                    ..
                } = &mut *state;
                let mod_set = candidate_mods
                    .as_ref()
                    .map(|prepared| &prepared.mod_set)
                    .or_else(|| prepared_mods.as_ref().map(|prepared| &prepared.mod_set))
                    .expect("prepared mods exist before loading a beatmap");
                cache
                    .load(
                        BeatmapInput::PathWithIdentity {
                            path: &request.input.beatmap_path,
                            memory_identity: &request.input.checksum,
                        },
                        beatmap_mode,
                        mod_set,
                        scoring,
                    )
                    .map_err(transition_error)?
            };
            let mode = progressive_ruleset(parsed.effective_mode);
            let prepared_mods = candidate_mods
                .as_ref()
                .or(state.prepared_mods.as_ref())
                .expect("prepared mods exist after loading a beatmap");
            let live_key = format!(
                "{}:{}:{}:{}:{:?}",
                parsed.cache_key().source_checksum,
                parsed.effective_mode as u8,
                prepared_mods.checksum,
                prepared_mods.rate_bits,
                scoring
            );
            let replacement_live = if state.live_key.as_deref() == Some(&live_key) {
                None
            } else {
                let prepared = Arc::clone(
                    parsed
                        .engine
                        .live_prepared
                        .as_ref()
                        .expect("live engine always retains its prepared beatmap"),
                );
                let live = LiveProgressiveBeatmap::from_prepared(Arc::clone(&prepared));
                let prepared_live = PreparedLive::new(prepared);
                Some((Arc::new(live), prepared_live, live_key))
            };

            if let Some(candidate) = candidate_mods {
                state.prepared_mods = Some(candidate);
                #[cfg(any(test, feature = "bench-harness"))]
                {
                    state.mods_preparation_count += 1;
                }
            }
            if let Some((live, prepared_live, live_key)) = replacement_live {
                state.live = Some(live);
                state.prepared_live = Some(prepared_live);
                state.live_key = Some(live_key);
                state.gameplay.reset_for_new_map();
                state.reset_baseline_pending = true;
                state.result.reset();
            }
            let mods_generation = state
                .prepared_mods
                .as_ref()
                .expect("prepared mods exist after loading a beatmap")
                .generation;
            let first_object = f64::from(parsed.times.first_object);
            let reset_fc_pp = parsed
                .engine
                .pp_by_accuracy
                .get(&100)
                .copied()
                .unwrap_or_default();
            state.prepared_map = Some(PreparedMap {
                path: request.input.beatmap_path.clone(),
                memory_identity: request.input.checksum.clone(),
                requested_mode: request.input.mode,
                scoring,
                mods_generation,
                mode,
                first_object,
                reset_fc_pp,
                background_filename: parsed_background_filename(
                    request.input.client_scoring,
                    &parsed.metadata.background_file,
                ),
                parsed,
            });
            #[cfg(any(test, feature = "bench-harness"))]
            {
                state.map_preparation_count += 1;
            }
        }

        let mp3_length = request.current.regular.menu.mp3_length;
        let (mode, first_object, reset_fc_pp, beatmap_update) = {
            let prepared = state
                .prepared_map
                .as_ref()
                .expect("successful preparation stores a beatmap");
            let mut beatmap_update = BeatmapCalculationUpdate::from_parsed_reusing(
                Arc::clone(&prepared.parsed),
                request.play_time,
                mp3_length,
                Some(&request.current.regular.beatmap),
            );
            beatmap_update.background_filename = prepared.background_filename.clone();
            (
                prepared.mode,
                prepared.first_object,
                prepared.reset_fc_pp,
                beatmap_update,
            )
        };
        if state.reset_baseline_pending {
            state.gameplay.reset_for_retry(reset_fc_pp);
            state.reset_baseline_pending = false;
        }

        let mut gameplay_result = None;
        let mut result_result = None;
        let BackendState {
            live,
            prepared_live,
            gameplay,
            result,
            gameplay_error_count,
            result_error_count,
            ..
        } = &mut *state;
        match request.phase {
            CalculationPhase::Gameplay => {
                if let (Some(score), Some(prepared_live)) =
                    (request.gameplay.as_ref(), prepared_live.as_ref())
                {
                    let before_first = match request.input.client_scoring {
                        ClientType::Stable => request.play_time < first_object,
                        ClientType::Lazer => request.play_time <= first_object,
                    };
                    let retry = request.entry.regular.global.play_time
                        > request.current.regular.global.play_time;
                    if retry {
                        gameplay.reset_for_retry(reset_fc_pp);
                    }
                    if before_first {
                        gameplay.reset_quick();
                    }
                    let lazer_combo_rewind = request.input.client_scoring == ClientType::Lazer
                        && request.entry.regular.gameplay.combo
                            > request.current.regular.gameplay.combo;
                    let gate = if !request.calculate_pp {
                        GameplayGate::CalculationDisabled
                    } else if request.input.game_folder.as_os_str().is_empty() {
                        GameplayGate::MissingGameFolder
                    } else {
                        GameplayGate::Active
                    };
                    let outcome = gameplay.update(
                        prepared_live,
                        GameplayTick {
                            gate,
                            reset_fc_pp,
                            beatmap_checksum: &request.input.checksum,
                            mods_checksum: &request.input.mods.checksum,
                            mp3_length: mp3_length.unwrap_or_default(),
                            play_time: request.play_time,
                            mode,
                            client: client_scoring(request.input.client_scoring),
                            score: calculator_long(score.score),
                            combo: score.combo,
                            max_combo: score.max_combo,
                            statistics: statistics(&score.statistics),
                        },
                    );
                    match outcome {
                        CalculationOutcome::Updated => {
                            *gameplay_error_count = 0;
                            gameplay_result = Some(*gameplay.attributes());
                        }
                        CalculationOutcome::RetainedError(error) => {
                            report_retained_error(
                                "gameplay progressive calculation",
                                gameplay_error_count,
                                &error,
                            );
                        }
                        CalculationOutcome::Unchanged | CalculationOutcome::Skipped(_) => {}
                    }
                    if retry && gameplay_result.is_none() {
                        gameplay_result = Some(*gameplay.attributes());
                    }
                    if lazer_combo_rewind {
                        // lazerInstance publishes this transition first, then
                        // invalidates the cursor so the next tick rebuilds it.
                        gameplay.reset_quick();
                    }
                }
            }
            CalculationPhase::Result => {
                if let (Some(raw_result), Some(live)) = (request.result.as_ref(), live.as_deref()) {
                    let frame = ResultFrame {
                        beatmap_checksum: &request.input.checksum,
                        mods_checksum: &raw_result.mods.checksum,
                        mode,
                        player_name: &raw_result.player_name,
                        tournament_rank: None,
                        client: client_scoring(request.input.client_scoring),
                        score: calculator_long(raw_result.score),
                        max_combo: raw_result.max_combo,
                        statistics: statistics(&raw_result.statistics),
                    };
                    match result.update(Some(live), &frame) {
                        CalculationOutcome::Updated => {
                            *result_error_count = 0;
                            result_result = Some(result.performance());
                        }
                        CalculationOutcome::RetainedError(error) => {
                            report_retained_error(
                                "result screen calculation",
                                result_error_count,
                                &error,
                            );
                        }
                        CalculationOutcome::Unchanged | CalculationOutcome::Skipped(_) => {}
                    }
                }
            }
            CalculationPhase::Menu | CalculationPhase::Editor => {}
        }

        Ok(StateCalculationResult {
            key: request.key,
            beatmap: Some(beatmap_update),
            gameplay: gameplay_result,
            result: result_result,
        })
    }
}

impl StateCalculationBackend for LiveStateCalculationBackend {
    fn calculate<'a>(&'a self, request: StateCalculationRequest) -> StateCalculationFuture<'a> {
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || Self::calculate_sync(&state, request))
                .await
                .map_err(|error| {
                    StateWorkerError::Transition(format!(
                        "calculation worker terminated unexpectedly: {error}"
                    ))
                })?
        })
    }
}

fn report_retained_error(kind: &'static str, count: &mut u64, error: &str) {
    *count = count.saturating_add(1);
    if *count <= 10 {
        tracing::debug!(calculation = kind, failure_count = *count, %error);
    } else if *count == 11 {
        tracing::error!(calculation = kind, failure_count = *count, %error);
    }
}

fn transition_error(error: impl std::fmt::Display) -> StateWorkerError {
    StateWorkerError::Transition(error.to_string())
}
/// Mirrors the N-API / C# conversion used when JavaScript `Number` scores
/// cross into the calculator's signed 64-bit score model.
fn calculator_long(value: f64) -> i64 {
    if value.is_nan() {
        0
    } else if value >= i64::MAX as f64 {
        i64::MAX
    } else if value <= i64::MIN as f64 {
        i64::MIN
    } else {
        value.trunc() as i64
    }
}

fn ruleset(mode: i64) -> Result<Ruleset, StateWorkerError> {
    match mode {
        0 => Ok(Ruleset::Osu),
        1 => Ok(Ruleset::Taiko),
        2 => Ok(Ruleset::Catch),
        3 => Ok(Ruleset::Mania),
        _ => Err(StateWorkerError::Transition(format!(
            "unsupported ruleset {mode}"
        ))),
    }
}

fn beatmap_ruleset(mode: Ruleset) -> BeatmapRuleset {
    match mode {
        Ruleset::Osu => BeatmapRuleset::Osu,
        Ruleset::Taiko => BeatmapRuleset::Taiko,
        Ruleset::Catch => BeatmapRuleset::Catch,
        Ruleset::Mania => BeatmapRuleset::Mania,
    }
}
fn progressive_ruleset(mode: BeatmapRuleset) -> Ruleset {
    match mode {
        BeatmapRuleset::Osu => Ruleset::Osu,
        BeatmapRuleset::Taiko => Ruleset::Taiko,
        BeatmapRuleset::Catch => Ruleset::Catch,
        BeatmapRuleset::Mania => Ruleset::Mania,
    }
}

fn scoring_mode(client: ClientType) -> ScoringMode {
    match client {
        ClientType::Stable => ScoringMode::Stable,
        ClientType::Lazer => ScoringMode::Lazer,
    }
}

fn client_scoring(client: ClientType) -> ClientScoring {
    match client {
        ClientType::Stable => ClientScoring::Stable,
        ClientType::Lazer => ClientScoring::Lazer,
    }
}

fn statistics(value: &Statistics) -> HitStatistics {
    HitStatistics {
        perfect: value.perfect,
        great: value.great,
        good: value.good,
        ok: value.ok,
        meh: value.meh,
        miss: value.miss,
        small_tick_miss: value.small_tick_miss,
        small_tick_hit: value.small_tick_hit,
        large_tick_miss: value.large_tick_miss,
        large_tick_hit: value.large_tick_hit,
        small_bonus: value.small_bonus,
        large_bonus: value.large_bonus,
        ignore_miss: value.ignore_miss,
        ignore_hit: value.ignore_hit,
        combo_break: value.combo_break,
        slider_tail_hit: value.slider_tail_hit,
    }
}

#[cfg(test)]
mod hit_window_tests {
    use super::*;
    use vosu_osu_calc::beatmap::{BeatmapEngine, EngineRequest};

    const OSU_OD5: &str = r#"osu file format v14

[General]
Mode:0

[Difficulty]
HPDrainRate:5
CircleSize:4
OverallDifficulty:5
ApproachRate:5

[TimingPoints]
0,500,4,2,1,80,1,0

[HitObjects]
256,192,1000,1,0,0:0:0:0:
"#;

    #[test]
    fn live_engine_scales_map_aware_hit_windows_once_for_dt() {
        let output = LiveBeatmapEngine
            .calculate(EngineRequest {
                content: OSU_OD5,
                original_mode: BeatmapRuleset::Osu,
                effective_mode: BeatmapRuleset::Osu,
                mods: &[AppliedMod {
                    acronym: "DT".to_owned(),
                    settings_json: None,
                }],
                clock_rate: 1.5,
                scoring_mode: ScoringMode::Lazer,
            })
            .unwrap();

        let windows = output.hit_windows;
        assert_eq!(windows.great, Some(33.0));
        assert_eq!(output.difficulty.hit_window, windows.great);
        assert!((windows.ok.unwrap() - 66.333_333_333_333_33).abs() < 1e-9);
        assert!((windows.meh.unwrap() - 99.666_666_666_666_67).abs() < 1e-9);
        assert!((windows.miss.unwrap() - 266.666_666_666_666_7).abs() < 1e-9);
        assert_eq!(windows.good, None);
        assert_eq!(windows.perfect, None);
    }
}

#[cfg(test)]
mod tests;

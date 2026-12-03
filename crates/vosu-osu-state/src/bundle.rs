use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

use indexmap::IndexMap;
use serde_json::{Value, json};

use super::{
    PreciseTransition, ReadContext, RegularCapturePlan, RegularTransition, SnapshotTransition,
    StateWorkerError, TransitionFuture,
};
use vosu_osu_calc::beatmap::{
    EventStatus, ManiaJudgementEvent, ManiaJudgementKind, ParsedBeatmap, StrainGraph,
};
use vosu_osu_calc::progressive::{ProgressiveAttributes, ResultPerformance};
use vosu_osu_model::enums::{ClientType, GameState};
use vosu_osu_model::memory::{
    LazerRoom as RawLazerRoom, LazerSpectator, Menu as RawMenu, MenuFull,
    RankedPlay as RawRankedPlay, ResultScreen as RawResultScreen, Score, StableReplayFrameBatch,
    Tourney as RawTourney, User as RawUser,
};
use vosu_osu_model::states::{
    CalculateMods, HitErrorArray, KeyOverlayButton, KeypressButton, LeaderboardPlayer,
    SettingsObject, Statistics, TourneyManagerChatItem,
};
use vosu_osu_model::{calculate_grade, default_calculated_mods, safe_join};
use vosu_osu_reader::memory::snapshot::{RawPreciseSnapshot, RawRegularSnapshot};
use vosu_plugin_api::memory::{MemoryRead, ReadStatus};

fn ready<T>(read: &MemoryRead<T>) -> Option<&T> {
    match read {
        Ok(ReadStatus::Ready(value)) => Some(value),
        _ => None,
    }
}

fn default_statistics() -> Statistics {
    Statistics {
        legacy_combo_increase: Some(0),
        ..vosu_osu_model::empty_statistics()
    }
}

fn default_pp_acc() -> BTreeMap<u8, f64> {
    (90..=100).map(|accuracy| (accuracy, 0.0)).collect()
}

#[path = "bundle/calculation.rs"]
mod calculation;
#[path = "bundle/gameplay.rs"]
mod gameplay;
#[path = "bundle/helpers.rs"]
mod helpers;
#[path = "bundle/hit_offsets.rs"]
mod hit_offsets;
#[path = "bundle/models.rs"]
mod models;
#[path = "bundle/publication.rs"]
mod publication;
#[path = "bundle/reducer.rs"]
mod reducer;
#[path = "bundle/resources.rs"]
mod resources;
#[path = "bundle/stable_keys.rs"]
mod stable_keys;

pub use calculation::*;
pub use gameplay::*;
pub use models::*;
pub use resources::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CalculationApplyOutcome {
    Mismatched,
    MatchedEmpty,
    Applied,
    AppliedRetryable,
}

struct PendingRegularCalculation {
    status: i64,
    mode: i64,
    mods: CalculateMods,
    key: StateCalculationKey,
    entry: Option<Arc<StateBundleSnapshot>>,
}

type RegularCalculationFuture<'a> = Pin<
    Box<
        dyn Future<Output = Result<Option<Arc<StateBundleSnapshot>>, StateWorkerError>> + Send + 'a,
    >,
>;

pub struct StateBundle {
    source: ClientType,
    generation: u64,
    reset_epoch: u64,
    calculation_reset_generation: u64,
    instance_root: PathBuf,
    global: GlobalState,
    settings: SettingsState,
    beatmap: BeatmapPPState,
    menu: MenuState,
    bass_density: BassDensityState,
    gameplay: GameplayState,
    stable_mania_hit_errors: StableManiaHitErrorState,
    stable_keys: stable_keys::StableKeys,
    stable_offsets: hit_offsets::StableHitOffsets,
    result_screen: ResultScreenState,
    tourney: TourneyManagerState,
    user: UserState,
    lazer_multi_spectating: LazerMultiSpectatingState,
    accepted_precise_sequence: u64,
    latest_precise_global_sequence: u64,
    ranked_play: RankedPlayState,
    room: RoomState,
    previous_state_key: String,
    previous_mp3_length: Option<f64>,
    previous_time: f64,
    /// True after play_time has advanced forward while continuously in Play.
    /// Gates the stall-based `paused` heuristic so map start/retry clock holds
    /// do not look like pause-menu freezes.
    play_clock_armed: bool,
    /// play_time at the last API cadence capture; the stall heuristic compares
    /// against it so pause detection does not depend on sampling frequency.
    stall_reference_play_time: f64,
    is_tourney_manager: bool,
    is_tourney_spectator: bool,
    calculate_pp: bool,
    read_mania_scroll_speed: bool,
    show_mp_commands: bool,
    calculation: Arc<dyn StateCalculationBackend>,
    calculation_failures: u64,
    published_regular: Option<Arc<RegularState>>,
    published_precise: Option<Arc<PreciseState>>,
    precise_dirty: bool,
    config_updates: Option<watch::Receiver<super::ReaderSettings>>,
}

#[cfg(test)]
#[path = "bundle/tests/mod.rs"]
mod tests;

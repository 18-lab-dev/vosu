//! Input dependencies of the fixed publication partition, not sampling lanes.
//! Status/progress deliberately span both capture lanes. Keep this table in sync
//! with projection reads; the dependency/convergence tests exercise isolated inputs.
use super::OsuPointer as P;
use std::sync::Arc;
use vosu_osu_calc::{
    beatmap::{EventStatus, GraphSeries, StrainGraph},
    progressive::{PerformanceAttributes, ProgressiveAttributes},
};
use vosu_osu_model::{
    memory::{Catcher, ClientRenderState, PlaybackClock, ResultScreen},
    states::{CalculateMods, HitErrorArray, KeyHitErrors, KeypressButton, LeaderboardPlayer},
};
use vosu_osu_state::{
    BassDensityState, BeatmapPPState, GameplayState, GlobalState, LeaderboardPlayerState,
    PreciseState, RegularState, ResultScreenState, StateBundleSnapshot,
};

pub(super) const SESSION_FACTS: u64 = 1 << 0;
pub(super) const TOURNEY_AGG: u64 = 1 << 1;

pub(super) const STATUS: u64 = 1 << 2;
pub(super) const PRECISE_TIME: u64 = 1 << 3;
pub(super) const PRECISE_MODE: u64 = 1 << 4;
pub(super) const PRECISE_UR: u64 = 1 << 5;
pub(super) const PRECISE_KEYS_OVERLAY: u64 = 1 << 6;
pub(super) const PRECISE_KEYS_ALL: u64 = 1 << 7;
pub(super) const PRECISE_HIT_ERRORS_MAIN: u64 = 1 << 8;
pub(super) const PRECISE_HIT_ERRORS_OFFSETS: u64 = 1 << 9;
pub(super) const PRECISE_HIT_ERRORS_KEY: u64 = 1 << 10;
pub(super) const PRECISE_CATCHER: u64 = 1 << 11;

pub(super) const GLOBAL_CLOCK: u64 = 1 << 12;
pub(super) const GLOBAL_PLAY: u64 = 1 << 13;
pub(super) const GLOBAL_UI_PATHS: u64 = 1 << 14;
pub(super) const SETTINGS: u64 = 1 << 15;

pub(super) const BEATMAP_PARSED: u64 = 1 << 16;
pub(super) const BEATMAP_EVENT: u64 = 1 << 17;
pub(super) const BEATMAP_ATTRS: u64 = 1 << 18;
pub(super) const BEATMAP_PP_ACC: u64 = 1 << 19;
pub(super) const BEATMAP_GRAPH: u64 = 1 << 20;

pub(super) const MENU: u64 = 1 << 21;
pub(super) const BASS: u64 = 1 << 22;

pub(super) const GP_SCORE: u64 = 1 << 23;
pub(super) const GP_COMBO: u64 = 1 << 24;
pub(super) const GP_ACCURACY: u64 = 1 << 25;
pub(super) const GP_HEALTH: u64 = 1 << 26;
pub(super) const GP_JUDGEMENTS: u64 = 1 << 27;
pub(super) const GP_RETRIES: u64 = 1 << 28;
pub(super) const GP_FAILED: u64 = 1 << 29;
pub(super) const GP_PLAYER_NAME: u64 = 1 << 30;
pub(super) const GP_MODE: u64 = 1 << 31;
pub(super) const GP_MODS: u64 = 1 << 32;
pub(super) const GP_RANK: u64 = 1 << 33;
pub(super) const GP_UR: u64 = 1 << 34;
pub(super) const GP_LB_VISIBLE: u64 = 1 << 35;
pub(super) const GP_LB_PLAYER: u64 = 1 << 36;
pub(super) const GP_LB_SCORES: u64 = 1 << 37;

pub(super) const RESULT: u64 = 1 << 38;
pub(super) const USER: u64 = 1 << 39;
pub(super) const TOURNEY: u64 = 1 << 40;
pub(super) const RANKED: u64 = 1 << 41;
pub(super) const ROOM: u64 = 1 << 42;

// Coarse group unions retained for section masks and group_cost diagnostics.
#[cfg(test)]
const GLOBAL: u64 = GLOBAL_CLOCK | GLOBAL_PLAY | GLOBAL_UI_PATHS;
#[cfg(test)]
const BEATMAP: u64 =
    BEATMAP_PARSED | BEATMAP_EVENT | BEATMAP_ATTRS | BEATMAP_PP_ACC | BEATMAP_GRAPH;
#[cfg(test)]
const GAMEPLAY: u64 = GP_SCORE
    | GP_COMBO
    | GP_ACCURACY
    | GP_HEALTH
    | GP_JUDGEMENTS
    | GP_RETRIES
    | GP_FAILED
    | GP_PLAYER_NAME
    | GP_MODE
    | GP_MODS
    | GP_RANK
    | GP_UR
    | GP_LB_VISIBLE
    | GP_LB_PLAYER
    | GP_LB_SCORES;

// Section guards must follow the same dependencies as their outputs.
const fn mask(pointers: &[P]) -> u64 {
    let mut bits = 0;
    let mut index = 0;
    while index < pointers.len() {
        bits |= dependencies(pointers[index]);
        index += 1;
    }
    bits
}

pub(super) const SESSION_MASK: u64 = mask(&[
    P::OsuSessionPlayTime,
    P::OsuSessionPlayCount,
    P::OsuSessionPaused,
    P::OsuInternalPlayClock,
    P::OsuSessionWatchingReplay,
    P::OsuSessionFocused,
    P::OsuSessionIpcId,
    P::OsuSessionState,
    P::OsuSessionServer,
]);
pub(super) const BEATMAP_NON_TIME_MASK: u64 = mask(&[
    P::OsuBeatmapIsKiai,
    P::OsuBeatmapIsBreak,
    P::OsuBeatmapIsConvert,
    P::OsuBeatmapTimeRate,
    P::OsuBeatmapTimeRunning,
    P::OsuBeatmapTimeFirstObject,
    P::OsuBeatmapTimeLastObject,
    P::OsuBeatmapTimeMp3Length,
    P::OsuBeatmapSelectionMode,
    P::OsuBeatmapTimeFirstHitObject,
    P::OsuBeatmapTimePreview,
    P::OsuBeatmapStatus,
    P::OsuBeatmapChecksum,
    P::OsuBeatmapArtist,
    P::OsuBeatmapArtistUnicode,
    P::OsuBeatmapTitle,
    P::OsuBeatmapTitleUnicode,
    P::OsuBeatmapMapper,
    P::OsuBeatmapVersion,
    P::OsuBeatmapId,
    P::OsuBeatmapSet,
    P::OsuBeatmapMode,
    P::OsuBeatmapSource,
    P::OsuBeatmapTags,
    P::OsuBeatmapStats,
]);
pub(super) const CHART_NAMES_MASK: u64 = mask(&[
    P::ChartTitle,
    P::ChartArtist,
    P::ChartCharter,
    P::ChartDifficultyName,
]);
pub(super) const CHART_META_MASK: u64 = mask(&[P::ChartLength, P::ChartBpm, P::ChartKeyCount]);
pub(super) const COMMON_PLAY_MASK: u64 = mask(&[
    P::PlayScore,
    P::PlayCombo,
    P::PlayMaxCombo,
    P::PlayAccuracy,
    P::PlayHealth,
    P::PlayAccuracyKind,
    P::PlayProgress,
    P::PlayRate,
    P::PlayJudgements,
]);
pub(super) const KEYS_MASK: u64 = mask(&[
    P::OsuPlayPreciseUnstableRate,
    P::OsuKeysOverlay,
    P::OsuPlayHitErrors,
    P::OsuPlayHitOffsets,
    P::OsuPlayKeyHitErrors,
    P::OsuPlayCatcher,
    P::OsuKeysAll,
]);
pub(super) const LEADERBOARD_MASK: u64 = mask(&[P::OsuLeaderboardState, P::OsuLeaderboard]);
pub(super) const PERFORMANCE_MASK: u64 = mask(&[P::OsuPerformanceAccuracy, P::OsuPerformanceGraph]);
pub(super) const PLAY_CORE_MASK: u64 = mask(&[
    P::OsuPlayScore,
    P::OsuPlayAccuracyPercent,
    P::OsuPlayRetries,
    P::OsuPlayCombo,
    P::OsuPlayHealthRaw,
    P::OsuPlayJudgements,
]);
pub(super) const PLAY_EXTRA_MASK: u64 = mask(&[
    P::OsuPlaySource,
    P::OsuPlayFailed,
    P::OsuPlayPlayerName,
    P::OsuPlayMode,
    P::OsuPlayHealthBar,
    P::OsuPlayStatistics,
    P::OsuPlayMods,
    P::OsuPlayRank,
    P::OsuPlayPp,
    P::OsuPlayUnstableRate,
]);
pub(super) const PLAY_MODULE_MASK: u64 = KEYS_MASK
    | LEADERBOARD_MASK
    | PERFORMANCE_MASK
    | dependencies(P::OsuResult)
    | PLAY_CORE_MASK
    | PLAY_EXTRA_MASK;
pub(super) const SETTINGS_VISIBILITY_MASK: u64 = mask(&[
    P::OsuSettingsInterfaceVisible,
    P::OsuSettingsReplayUIVisible,
    P::OsuSettingsChatVisibilityStatus,
]);
pub(super) const SETTINGS_VALUES_MASK: u64 = mask(&[
    P::OsuSettingsProgressBar,
    P::OsuSettingsResolution,
    P::OsuSettingsClient,
    P::OsuSettingsScoreMeter,
    P::OsuSettingsCursor,
    P::OsuSettingsMouse,
    P::OsuSettingsTablet,
    P::OsuSettingsMania,
    P::OsuSettingsSort,
    P::OsuSettingsGroup,
    P::OsuSettingsAudio,
    P::OsuSettingsBackground,
    P::OsuSettingsKeybinds,
    P::OsuSettingsVisual,
    P::OsuSettingsSkin,
]);
pub(super) const SETTINGS_MASK: u64 = SETTINGS_VISIBILITY_MASK
    | SETTINGS_VALUES_MASK
    | mask(&[
        P::OsuSettingsBassDensity,
        P::OsuSettingsMode,
        P::OsuSettingsLeaderboard,
    ]);
pub(super) const ROOM_MASK: u64 = mask(&[P::OsuRoom, P::OsuRankedPlay]);
pub(super) const SETTINGS_ALL_MASK: u64 =
    SETTINGS_MASK | ROOM_MASK | mask(&[P::OsuProfile, P::OsuInternalPaths]);
pub(super) const TOURNEY_ANY_MASK: u64 = mask(&[P::OsuTourney, P::OsuTourneyAvailability]);
pub(super) const SKIN_PATHS_MASK: u64 = mask(&[
    P::OsuSkinBuiltin,
    P::OsuSkinBase,
    P::OsuSkinVariant,
    P::OsuSkinFiles,
]);

#[derive(Clone, Copy)]
pub(crate) struct Dirty(u64);

impl Dirty {
    pub(crate) const ALL: Self = Self(u64::MAX);

    #[cfg(test)]
    pub(crate) fn between(
        previous: Option<&StateBundleSnapshot>,
        next: &StateBundleSnapshot,
    ) -> Self {
        Self::between_with_session(previous, next, false, false)
    }

    pub(crate) fn between_with_session(
        previous: Option<&StateBundleSnapshot>,
        next: &StateBundleSnapshot,
        session_dirty: bool,
        tourney_agg_dirty: bool,
    ) -> Self {
        let Some(previous) = previous else {
            return Self::ALL;
        };
        let StateBundleSnapshot {
            generation,
            reset_epoch,
            regular,
            precise,
            source: _,
        } = previous;
        if *generation != next.generation || *reset_epoch != next.reset_epoch {
            return Self::ALL;
        }
        let mut bits = 0u64;
        if session_dirty {
            bits |= SESSION_FACTS;
        }
        if tourney_agg_dirty {
            bits |= TOURNEY_AGG;
        }
        if !Arc::ptr_eq(precise, &next.precise) {
            bits |= precise_diff(precise, &next.precise);
        }
        if !Arc::ptr_eq(regular, &next.regular) {
            bits |= regular_diff(regular, &next.regular);
        }
        Self(bits)
    }

    #[inline]
    pub(crate) const fn contains(self, pointer: P) -> bool {
        self.0 & dependencies(pointer) != 0
    }

    #[inline]
    pub(crate) const fn intersects(self, mask: u64) -> bool {
        self.0 & mask != 0
    }
}

#[inline]
fn regular_diff(a: &RegularState, b: &RegularState) -> u64 {
    // Stable tournament state is published separately via the aggregate revision.
    let RegularState {
        global,
        settings,
        beatmap,
        menu,
        bass_density,
        gameplay,
        result_screen,
        tourney: _,
        user,
        lazer_multi_spectating,
        ranked_play,
        room,
    } = a;
    let BassDensityState {
        density,
        current_audio_velocity: _,
    } = bass_density;
    let mut bits = 0;
    if !f64_eq(*density, b.bass_density.density) {
        bits |= BASS;
    }
    if *room != b.room {
        bits |= ROOM;
    }
    if *ranked_play != b.ranked_play {
        bits |= RANKED;
    }
    if *user != b.user {
        bits |= USER;
    }
    if *lazer_multi_spectating != b.lazer_multi_spectating {
        bits |= TOURNEY;
    }
    if *settings != b.settings {
        bits |= SETTINGS;
    }
    bits |= global_diff(global, &b.global);
    bits |= beatmap_diff(beatmap, &b.beatmap);
    if !menu.projected_eq(&b.menu) {
        bits |= MENU;
    }
    if !result_eq(result_screen, &b.result_screen) {
        bits |= RESULT;
    }
    bits | gameplay_diff(gameplay, &b.gameplay)
}

#[inline]
fn f64_eq(a: f64, b: f64) -> bool {
    a.to_bits() == b.to_bits()
}

#[inline]
fn opt_f64_eq(a: Option<f64>, b: Option<f64>) -> bool {
    a.map(f64::to_bits) == b.map(f64::to_bits)
}

#[inline]
fn f64_slice_eq(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

#[inline]
fn f64_nested_eq(a: &[Vec<f64>], b: &[Vec<f64>]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| f64_slice_eq(x, y))
}

#[inline]
fn opt_arc_ptr_eq<T>(a: &Option<Arc<T>>, b: &Option<Arc<T>>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => Arc::ptr_eq(x, y),
        (None, None) => true,
        _ => false,
    }
}

#[inline]
fn mods_eq(a: &CalculateMods, b: &CalculateMods) -> bool {
    let CalculateMods {
        number,
        rate,
        checksum,
        name,
        array,
    } = a;
    *number == b.number
        && f64_eq(*rate, b.rate)
        && *checksum == b.checksum
        && *name == b.name
        && *array == b.array
}

#[inline]
fn render_eq(a: Option<ClientRenderState>, b: Option<ClientRenderState>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(ClientRenderState { spectating, clock }), Some(y)) => {
            spectating == y.spectating
                && match (clock, y.clock) {
                    (None, None) => true,
                    (Some(PlaybackClock { running, rate }), Some(cy)) => {
                        running == cy.running && f64_eq(rate, cy.rate)
                    }
                    _ => false,
                }
        }
        _ => false,
    }
}

#[inline]
fn catcher_eq(a: Option<Catcher>, b: Option<Catcher>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(Catcher { dashing, x }), Some(y)) => {
            dashing == y.dashing && x.to_bits() == y.x.to_bits()
        }
        _ => false,
    }
}

fn keypresses_eq(a: &[KeypressButton], b: &[KeypressButton]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(
            |(
                KeypressButton {
                    is_pressed,
                    count,
                    pressed_at,
                    released_at,
                    name,
                },
                y,
            )| {
                *is_pressed == y.is_pressed
                    && *count == y.count
                    && opt_f64_eq(*pressed_at, y.pressed_at)
                    && opt_f64_eq(*released_at, y.released_at)
                    && *name == y.name
            },
        )
}

fn precise_diff(a: &PreciseState, b: &PreciseState) -> u64 {
    let PreciseState {
        status,
        play_time,
        mode,
        unstable_rate,
        catcher,
        key_overlay,
        keypresses,
        hit_errors,
        total_hit_errors: _,
        committed_hit_error_index: _,
    } = a;
    let mut bits = 0u64;
    if *status != b.status {
        bits |= STATUS;
    }
    if !f64_eq(*play_time, b.play_time) {
        bits |= PRECISE_TIME;
    }
    if *mode != b.mode {
        bits |= PRECISE_MODE;
    }
    if !f64_eq(*unstable_rate, b.unstable_rate) {
        bits |= PRECISE_UR;
    }
    if !catcher_eq(*catcher, b.catcher) {
        bits |= PRECISE_CATCHER;
    }
    if !Arc::ptr_eq(key_overlay, &b.key_overlay) && *key_overlay != b.key_overlay {
        bits |= PRECISE_KEYS_OVERLAY;
    }
    if !Arc::ptr_eq(keypresses, &b.keypresses) && !keypresses_eq(keypresses, &b.keypresses) {
        bits |= PRECISE_KEYS_ALL;
    }
    if !Arc::ptr_eq(hit_errors, &b.hit_errors) {
        let HitErrorArray {
            all,
            press,
            release,
            offsets,
            key,
        } = hit_errors.as_ref();
        if !f64_slice_eq(all, &b.hit_errors.all)
            || !f64_slice_eq(press, &b.hit_errors.press)
            || !f64_slice_eq(release, &b.hit_errors.release)
        {
            bits |= PRECISE_HIT_ERRORS_MAIN;
        }
        if !f64_slice_eq(offsets, &b.hit_errors.offsets) {
            bits |= PRECISE_HIT_ERRORS_OFFSETS;
        }
        let key_same = match (key, &b.hit_errors.key) {
            (None, None) => true,
            (
                Some(KeyHitErrors {
                    press,
                    release,
                    press_columns: _,
                }),
                Some(y),
            ) => f64_nested_eq(press, &y.press) && f64_nested_eq(release, &y.release),
            _ => false,
        };
        if !key_same {
            bits |= PRECISE_HIT_ERRORS_KEY;
        }
    }
    bits
}

fn global_diff(a: &GlobalState, b: &GlobalState) -> u64 {
    let GlobalState {
        game_time,
        play_clock,
        paused,
        is_watching_replay,
        is_multi_spectating,
        render,
        menu_mods,
        current_skin,
        show_interface,
        is_replay_ui_hidden,
        chat_status,
        game_folder,
        songs_folder,
        skin_folder,
        status: _,
        play_time: _,
        memory_songs_folder: _,
    } = a;
    let mut bits = 0u64;
    if *game_time != b.game_time
        || !f64_eq(play_clock[0], b.play_clock[0])
        || !f64_eq(play_clock[1], b.play_clock[1])
    {
        bits |= GLOBAL_CLOCK;
    }
    if *paused != b.paused
        || *is_watching_replay != b.is_watching_replay
        || *is_multi_spectating != b.is_multi_spectating
        || !render_eq(*render, b.render)
        || !mods_eq(menu_mods, &b.menu_mods)
    {
        bits |= GLOBAL_PLAY;
    }
    let skin_same = match (current_skin, &b.current_skin) {
        (None, None) => true,
        (Some(x), Some(y)) => Arc::ptr_eq(x, y) || x == y,
        _ => false,
    };
    if *show_interface != b.show_interface
        || *is_replay_ui_hidden != b.is_replay_ui_hidden
        || *chat_status != b.chat_status
        || *game_folder != b.game_folder
        || *songs_folder != b.songs_folder
        || *skin_folder != b.skin_folder
        || !skin_same
    {
        bits |= GLOBAL_UI_PATHS;
    }
    bits
}

fn attrs_eq(a: &Option<ProgressiveAttributes>, b: &Option<ProgressiveAttributes>) -> bool {
    match (a, b) {
        (None, None) => true,
        (
            Some(ProgressiveAttributes {
                stars,
                pp,
                max_achieved,
                max_achievable,
                fc_pp,
                current,
                fc,
            }),
            Some(y),
        ) => {
            f64_eq(*stars, y.stars)
                && f64_eq(*pp, y.pp)
                && f64_eq(*max_achieved, y.max_achieved)
                && f64_eq(*max_achievable, y.max_achievable)
                && f64_eq(*fc_pp, y.fc_pp)
                && perf_eq(current, &y.current)
                && perf_eq(fc, &y.fc)
        }
        _ => false,
    }
}

fn perf_eq(a: &PerformanceAttributes, b: &PerformanceAttributes) -> bool {
    let PerformanceAttributes {
        pp,
        accuracy,
        aim,
        difficulty,
        flashlight,
        speed,
        reading,
    } = a;
    f64_eq(*pp, b.pp)
        && f64_eq(*accuracy, b.accuracy)
        && f64_eq(*aim, b.aim)
        && f64_eq(*difficulty, b.difficulty)
        && f64_eq(*flashlight, b.flashlight)
        && f64_eq(*speed, b.speed)
        && f64_eq(*reading, b.reading)
}

fn beatmap_diff(a: &BeatmapPPState, b: &BeatmapPPState) -> u64 {
    let BeatmapPPState {
        mode,
        first_object_time,
        parsed,
        event_status,
        attributes,
        pp_acc,
        graph,
        checksum: _,
        mods: _,
        full_pp: _,
        source_key: _,
        graph_mp3_length: _,
    } = a;
    let mut bits = 0u64;
    if *mode != b.mode
        || *first_object_time != b.first_object_time
        || !opt_arc_ptr_eq(parsed, &b.parsed)
    {
        bits |= BEATMAP_PARSED;
    }
    let EventStatus {
        kiai,
        break_time,
        bpm,
    } = event_status;
    if *kiai != b.event_status.kiai
        || *break_time != b.event_status.break_time
        || !f64_eq(*bpm, b.event_status.bpm)
    {
        bits |= BEATMAP_EVENT;
    }
    if !attrs_eq(attributes, &b.attributes) {
        bits |= BEATMAP_ATTRS;
    }
    if pp_acc.len() != b.pp_acc.len()
        || pp_acc
            .iter()
            .zip(&b.pp_acc)
            .any(|((k1, v1), (k2, v2))| k1 != k2 || !f64_eq(*v1, *v2))
    {
        bits |= BEATMAP_PP_ACC;
    }
    if !Arc::ptr_eq(graph, &b.graph) && !strain_graph_eq(graph, &b.graph) {
        bits |= BEATMAP_GRAPH;
    }
    bits
}

fn strain_graph_eq(a: &StrainGraph, b: &StrainGraph) -> bool {
    let StrainGraph {
        primary,
        x_axis,
        series,
    } = a;
    f64_slice_eq(primary, &b.primary)
        && f64_slice_eq(x_axis, &b.x_axis)
        && series.len() == b.series.len()
        && series
            .iter()
            .zip(&b.series)
            .all(|(GraphSeries { name, data }, y)| *name == y.name && f64_slice_eq(data, &y.data))
}

fn result_eq(a: &ResultScreenState, b: &ResultScreenState) -> bool {
    let ResultScreenState {
        raw,
        pp,
        fc_pp,
        grade,
        previous_beatmap: _,
    } = a;
    let ResultScreen {
        mode,
        max_combo,
        online_id,
        score,
        accuracy,
        player_name,
        date,
        statistics,
        mods,
        maximum_statistics: _,
    } = raw;
    let y = &b.raw;
    *mode == y.mode
        && *max_combo == y.max_combo
        && f64_eq(*online_id, y.online_id)
        && f64_eq(*score, y.score)
        && f64_eq(*accuracy, y.accuracy)
        && f64_eq(*pp, b.pp)
        && f64_eq(*fc_pp, b.fc_pp)
        && *grade == b.grade
        && *player_name == y.player_name
        && *date == y.date
        && *statistics == y.statistics
        && mods_eq(mods, &y.mods)
}

fn lb_player_state_eq(a: &LeaderboardPlayerState, b: &LeaderboardPlayerState) -> bool {
    let LeaderboardPlayerState {
        combo,
        max_combo,
        team,
        position,
        is_passing,
        score,
        name,
        statistics,
        mods,
        user_id: _,
        accuracy: _,
    } = a;
    *combo == b.combo
        && *max_combo == b.max_combo
        && *team == b.team
        && *position == b.position
        && *is_passing == b.is_passing
        && f64_eq(*score, b.score)
        && *name == b.name
        && *statistics == b.statistics
        && mods_eq(mods, &b.mods)
}

fn lb_scores_eq(a: &[LeaderboardPlayer], b: &[LeaderboardPlayer]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            let LeaderboardPlayer {
                is_passing,
                position,
                team,
                user_id,
                combo,
                max_combo,
                score,
                accuracy,
                name,
                statistics,
                mods,
            } = x;
            *is_passing == y.is_passing
                && *position == y.position
                && *team == y.team
                && *user_id == y.user_id
                && *combo == y.combo
                && *max_combo == y.max_combo
                && f64_eq(*score, y.score)
                && f64_eq(*accuracy, y.accuracy)
                && *name == y.name
                && *statistics == y.statistics
                && mods_eq(mods, &y.mods)
        })
}

fn gameplay_diff(a: &GameplayState, b: &GameplayState) -> u64 {
    let GameplayState {
        score,
        combo,
        max_combo,
        accuracy,
        player_hp,
        player_hp_smooth,
        slider_breaks,
        statistics,
        retries,
        failed,
        player_name,
        mode,
        mods,
        grade_current,
        grade_expected,
        unstable_rate,
        leaderboard_visible,
        leaderboard_player,
        leaderboard_scores,
        is_default_state: _,
        is_key_overlay_default_state: _,
        keypress_mode: _,
        maximum_statistics: _,
        combo_previous: _,
        hit_miss_previous: _,
        key_overlay: _,
        keypresses: _,
        keypress_identity_mode: _,
        hit_errors: _,
        catcher: _,
        total_hit_errors: _,
        total_hit_error_squares: _,
        previous_hit_error_index: _,
        previous_play_time: _,
        calculated: _,
    } = a;
    let mut bits = 0u64;
    if !f64_eq(*score, b.score) {
        bits |= GP_SCORE;
    }
    if *combo != b.combo || *max_combo != b.max_combo {
        bits |= GP_COMBO;
    }
    if !f64_eq(*accuracy, b.accuracy) {
        bits |= GP_ACCURACY;
    }
    if !f64_eq(*player_hp, b.player_hp) || !f64_eq(*player_hp_smooth, b.player_hp_smooth) {
        bits |= GP_HEALTH;
    }
    if *slider_breaks != b.slider_breaks || *statistics != b.statistics {
        bits |= GP_JUDGEMENTS;
    }
    if *retries != b.retries {
        bits |= GP_RETRIES;
    }
    if *failed != b.failed {
        bits |= GP_FAILED;
    }
    if *player_name != b.player_name {
        bits |= GP_PLAYER_NAME;
    }
    if *mode != b.mode {
        bits |= GP_MODE;
    }
    if !mods_eq(mods, &b.mods) {
        bits |= GP_MODS;
    }
    if *grade_current != b.grade_current || *grade_expected != b.grade_expected {
        bits |= GP_RANK;
    }
    if !f64_eq(*unstable_rate, b.unstable_rate) {
        bits |= GP_UR;
    }
    if *leaderboard_visible != b.leaderboard_visible {
        bits |= GP_LB_VISIBLE;
    }
    if !lb_player_state_eq(leaderboard_player, &b.leaderboard_player) {
        bits |= GP_LB_PLAYER;
    }
    if !lb_scores_eq(leaderboard_scores, &b.leaderboard_scores) {
        bits |= GP_LB_SCORES;
    }
    bits
}

pub(super) const fn dependencies(p: P) -> u64 {
    use P::*;
    match p {
        StatusStatus => GLOBAL_PLAY | STATUS,
        ChartTitle | ChartArtist | ChartDifficultyName | ChartCharter => MENU,
        ChartLength | ChartBpm => BEATMAP_PARSED,
        ChartKeyCount => BEATMAP_PARSED | MENU | GP_MODE | RESULT | STATUS,
        PlayScore => GP_SCORE | STATUS,
        PlayCombo | PlayMaxCombo => GP_COMBO | STATUS,
        PlayAccuracy => GP_ACCURACY | STATUS,
        PlayAccuracyKind => GP_MODE | STATUS,
        PlayHealth => GP_HEALTH | STATUS,
        PlayJudgements => GP_JUDGEMENTS | STATUS,
        PlayProgress => BEATMAP_PARSED | PRECISE_TIME | STATUS,
        PlayRate | OsuBeatmapTimeRate | OsuPlaySource | OsuPlayMods => {
            GLOBAL_PLAY | GP_MODS | RESULT | STATUS
        }
        SkinName => SETTINGS,
        OsuSessionPlayTime | OsuInternalPlayClock => GLOBAL_CLOCK,
        OsuSessionPaused | OsuSessionWatchingReplay => GLOBAL_PLAY,
        OsuSessionPlayCount | OsuSessionFocused | OsuSessionIpcId | OsuSessionServer => {
            SESSION_FACTS
        }
        OsuSessionState => STATUS,
        OsuProfile => USER,
        OsuBeatmapIsKiai | OsuBeatmapIsBreak => BEATMAP_EVENT,
        OsuBeatmapTimeFirstObject
        | OsuBeatmapTimeLastObject
        | OsuBeatmapTimeFirstHitObject
        | OsuBeatmapTimePreview
        | OsuBeatmapMode
        | OsuBeatmapSource
        | OsuBeatmapTags => BEATMAP_PARSED,
        OsuBeatmapStats => BEATMAP_PARSED | BEATMAP_EVENT | BEATMAP_ATTRS,
        OsuPlayPp => BEATMAP_ATTRS,
        OsuPerformanceAccuracy => BEATMAP_PP_ACC,
        OsuPerformanceGraph => BEATMAP_GRAPH,
        OsuBeatmapIsConvert => BEATMAP_PARSED | MENU | GP_MODE | RESULT | STATUS,
        OsuBeatmapTimeLive => PRECISE_TIME,
        OsuPlayHitErrors => PRECISE_HIT_ERRORS_MAIN,
        OsuPlayHitOffsets => PRECISE_HIT_ERRORS_OFFSETS | STATUS | PRECISE_MODE,
        OsuPlayKeyHitErrors => PRECISE_HIT_ERRORS_KEY,
        OsuPlayCatcher => PRECISE_CATCHER | STATUS | PRECISE_MODE,
        OsuKeysAll => PRECISE_KEYS_ALL,
        OsuKeysOverlay => PRECISE_KEYS_OVERLAY,
        OsuPlayPreciseUnstableRate => PRECISE_UR,
        OsuBeatmapTimeRunning => GLOBAL_PLAY,
        OsuSkinBuiltin | OsuSkinBase | OsuSkinVariant | OsuSkinFiles => GLOBAL_UI_PATHS,
        OsuBeatmapTimeMp3Length
        | OsuBeatmapSelectionMode
        | OsuBeatmapStatus
        | OsuBeatmapChecksum
        | OsuBeatmapId
        | OsuBeatmapSet
        | OsuBeatmapArtist
        | OsuBeatmapArtistUnicode
        | OsuBeatmapTitle
        | OsuBeatmapTitleUnicode
        | OsuBeatmapMapper
        | OsuBeatmapVersion => MENU,
        OsuPlayFailed => GP_FAILED,
        OsuPlayPlayerName => GP_PLAYER_NAME,
        OsuPlayMode => GP_MODE,
        OsuPlayHealthBar | OsuPlayHealthRaw => GP_HEALTH,
        OsuPlayStatistics | OsuPlayJudgements => GP_JUDGEMENTS,
        OsuPlayRank => GP_RANK,
        OsuPlayUnstableRate => GP_UR,
        OsuLeaderboard => GP_LB_SCORES,
        OsuLeaderboardState => GP_LB_VISIBLE | GP_LB_PLAYER,
        OsuPlayScore => GP_SCORE,
        OsuPlayCombo => GP_COMBO,
        OsuPlayAccuracyPercent => GP_ACCURACY,
        OsuPlayRetries => GP_RETRIES,
        OsuResult => RESULT,
        OsuSettingsInterfaceVisible
        | OsuSettingsReplayUIVisible
        | OsuSettingsChatVisibilityStatus => GLOBAL_UI_PATHS,
        OsuSettingsLeaderboard => SETTINGS | GP_LB_VISIBLE,
        OsuSettingsBassDensity => BASS,
        OsuSettingsMode => MENU,
        OsuSettingsProgressBar
        | OsuSettingsResolution
        | OsuSettingsClient
        | OsuSettingsScoreMeter
        | OsuSettingsCursor
        | OsuSettingsMouse
        | OsuSettingsTablet
        | OsuSettingsMania
        | OsuSettingsSort
        | OsuSettingsGroup
        | OsuSettingsAudio
        | OsuSettingsBackground
        | OsuSettingsKeybinds
        | OsuSettingsVisual
        | OsuSettingsSkin => SETTINGS,
        OsuRankedPlay => RANKED,
        OsuRoom => ROOM,
        OsuTourney | OsuTourneyAvailability => {
            TOURNEY | GLOBAL_PLAY | BEATMAP_PARSED | STATUS | TOURNEY_AGG
        }
        OsuInternalPaths => GLOBAL_UI_PATHS | MENU,
    }
}

#[cfg(test)]
#[path = "tests/group_cost.rs"]
mod group_cost;

#[cfg(test)]
#[path = "tests/dirty_equivalence.rs"]
mod tests;

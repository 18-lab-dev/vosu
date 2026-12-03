//! Input dependencies of the fixed publication partition, not sampling lanes.
//! Status/progress deliberately span both capture lanes. Keep this table in sync
//! with projection reads; the dependency/convergence tests exercise isolated inputs.
use super::OsuPointer as P;
use std::sync::Arc;
use vosu_osu_model::{
    memory::{Catcher, ClientRenderState},
    states::{CalculateMods, KeypressButton, LeaderboardPlayer},
};
use vosu_osu_state::{
    BeatmapPPState, GameplayState, GlobalState, LeaderboardPlayerState, MenuState, PreciseState,
    ResultScreenState, StateBundleSnapshot,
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

// Exact union masks for module-level early returns.
pub(super) const SESSION_MASK: u64 = GLOBAL_CLOCK | GLOBAL_PLAY | SESSION_FACTS | STATUS;
pub(super) const BEATMAP_NON_TIME_MASK: u64 = BEATMAP_PARSED
    | BEATMAP_EVENT
    | BEATMAP_ATTRS
    | GLOBAL_PLAY
    | GP_MODE
    | GP_MODS
    | MENU
    | RESULT
    | STATUS;
pub(super) const CHART_META_MASK: u64 = BEATMAP_PARSED | MENU | GP_MODE | RESULT | STATUS;
pub(super) const COMMON_PLAY_MASK: u64 = GP_SCORE
    | GP_COMBO
    | GP_ACCURACY
    | GP_HEALTH
    | GP_JUDGEMENTS
    | GP_MODE
    | GP_MODS
    | BEATMAP_PARSED
    | PRECISE_TIME
    | GLOBAL_PLAY
    | RESULT
    | STATUS;
pub(super) const KEYS_MASK: u64 = STATUS
    | PRECISE_MODE
    | PRECISE_UR
    | PRECISE_KEYS_OVERLAY
    | PRECISE_KEYS_ALL
    | PRECISE_HIT_ERRORS_MAIN
    | PRECISE_HIT_ERRORS_OFFSETS
    | PRECISE_HIT_ERRORS_KEY
    | PRECISE_CATCHER;
pub(super) const LEADERBOARD_MASK: u64 = GP_LB_VISIBLE | GP_LB_PLAYER | GP_LB_SCORES;
pub(super) const PERFORMANCE_MASK: u64 = BEATMAP_PP_ACC | BEATMAP_GRAPH;
pub(super) const PLAY_CORE_MASK: u64 =
    GP_SCORE | GP_ACCURACY | GP_RETRIES | GP_COMBO | GP_HEALTH | GP_JUDGEMENTS;
pub(super) const PLAY_EXTRA_MASK: u64 = GLOBAL_PLAY
    | GP_MODS
    | RESULT
    | STATUS
    | GP_FAILED
    | GP_PLAYER_NAME
    | GP_MODE
    | GP_HEALTH
    | GP_JUDGEMENTS
    | GP_RANK
    | BEATMAP_ATTRS
    | GP_UR;
pub(super) const PLAY_MODULE_MASK: u64 =
    KEYS_MASK | LEADERBOARD_MASK | PERFORMANCE_MASK | RESULT | PLAY_CORE_MASK | PLAY_EXTRA_MASK;
pub(super) const SETTINGS_MASK: u64 = GLOBAL_UI_PATHS | SETTINGS | MENU | GP_LB_VISIBLE | BASS;
pub(super) const SETTINGS_ALL_MASK: u64 = SETTINGS_MASK | USER | ROOM | RANKED;
pub(super) const TOURNEY_ANY_MASK: u64 =
    TOURNEY | GLOBAL_PLAY | BEATMAP_PARSED | STATUS | TOURNEY_AGG;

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
        if previous.generation != next.generation || previous.reset_epoch != next.reset_epoch {
            return Self::ALL;
        }
        let mut bits = 0u64;
        if session_dirty {
            bits |= SESSION_FACTS;
        }
        if tourney_agg_dirty {
            bits |= TOURNEY_AGG;
        }
        if !Arc::ptr_eq(&previous.precise, &next.precise) {
            bits |= precise_diff(&previous.precise, &next.precise);
        }
        if !Arc::ptr_eq(&previous.regular, &next.regular) {
            let a = &previous.regular;
            let b = &next.regular;
            if !f64_eq(a.bass_density.density, b.bass_density.density) {
                bits |= BASS;
            }
            if a.room != b.room {
                bits |= ROOM;
            }
            if a.ranked_play != b.ranked_play {
                bits |= RANKED;
            }
            if a.user != b.user {
                bits |= USER;
            }
            if a.lazer_multi_spectating != b.lazer_multi_spectating {
                bits |= TOURNEY;
            }
            if !Arc::ptr_eq(&a.settings.values, &b.settings.values) && a.settings != b.settings {
                bits |= SETTINGS;
            }
            bits |= global_diff(&a.global, &b.global);
            bits |= beatmap_diff(&a.beatmap, &b.beatmap);
            if !menu_eq(&a.menu, &b.menu) {
                bits |= MENU;
            }
            if !result_eq(&a.result_screen, &b.result_screen) {
                bits |= RESULT;
            }
            bits |= gameplay_diff(&a.gameplay, &b.gameplay);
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
    a.number == b.number
        && f64_eq(a.rate, b.rate)
        && a.checksum == b.checksum
        && a.name == b.name
        && a.array == b.array
}

#[inline]
fn render_eq(a: Option<ClientRenderState>, b: Option<ClientRenderState>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => {
            x.spectating == y.spectating
                && match (x.clock, y.clock) {
                    (None, None) => true,
                    (Some(cx), Some(cy)) => cx.running == cy.running && f64_eq(cx.rate, cy.rate),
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
        (Some(x), Some(y)) => x.dashing == y.dashing && x.x.to_bits() == y.x.to_bits(),
        _ => false,
    }
}

fn keypresses_eq(a: &[KeypressButton], b: &[KeypressButton]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.is_pressed == y.is_pressed
                && x.count == y.count
                && opt_f64_eq(x.pressed_at, y.pressed_at)
                && opt_f64_eq(x.released_at, y.released_at)
                && x.name == y.name
        })
}

fn precise_diff(a: &PreciseState, b: &PreciseState) -> u64 {
    let mut bits = 0u64;
    if a.status != b.status {
        bits |= STATUS;
    }
    if !f64_eq(a.play_time, b.play_time) {
        bits |= PRECISE_TIME;
    }
    if a.mode != b.mode {
        bits |= PRECISE_MODE;
    }
    if !f64_eq(a.unstable_rate, b.unstable_rate) {
        bits |= PRECISE_UR;
    }
    if !catcher_eq(a.catcher, b.catcher) {
        bits |= PRECISE_CATCHER;
    }
    if !Arc::ptr_eq(&a.key_overlay, &b.key_overlay) && a.key_overlay != b.key_overlay {
        bits |= PRECISE_KEYS_OVERLAY;
    }
    if !Arc::ptr_eq(&a.keypresses, &b.keypresses) && !keypresses_eq(&a.keypresses, &b.keypresses) {
        bits |= PRECISE_KEYS_ALL;
    }
    if !Arc::ptr_eq(&a.hit_errors, &b.hit_errors) {
        if !f64_slice_eq(&a.hit_errors.all, &b.hit_errors.all)
            || !f64_slice_eq(&a.hit_errors.press, &b.hit_errors.press)
            || !f64_slice_eq(&a.hit_errors.release, &b.hit_errors.release)
        {
            bits |= PRECISE_HIT_ERRORS_MAIN;
        }
        if !f64_slice_eq(&a.hit_errors.offsets, &b.hit_errors.offsets) {
            bits |= PRECISE_HIT_ERRORS_OFFSETS;
        }
        let key_same = match (&a.hit_errors.key, &b.hit_errors.key) {
            (None, None) => true,
            (Some(x), Some(y)) => {
                f64_nested_eq(&x.press, &y.press) && f64_nested_eq(&x.release, &y.release)
            }
            _ => false,
        };
        if !key_same {
            bits |= PRECISE_HIT_ERRORS_KEY;
        }
    }
    bits
}

fn global_diff(a: &GlobalState, b: &GlobalState) -> u64 {
    let mut bits = 0u64;
    if a.game_time != b.game_time
        || !f64_eq(a.play_clock[0], b.play_clock[0])
        || !f64_eq(a.play_clock[1], b.play_clock[1])
    {
        bits |= GLOBAL_CLOCK;
    }
    if a.paused != b.paused
        || a.is_watching_replay != b.is_watching_replay
        || a.is_multi_spectating != b.is_multi_spectating
        || !render_eq(a.render, b.render)
        || !mods_eq(&a.menu_mods, &b.menu_mods)
    {
        bits |= GLOBAL_PLAY;
    }
    let skin_same = match (&a.current_skin, &b.current_skin) {
        (None, None) => true,
        (Some(x), Some(y)) => Arc::ptr_eq(x, y) || x == y,
        _ => false,
    };
    if a.show_interface != b.show_interface
        || a.is_replay_ui_hidden != b.is_replay_ui_hidden
        || a.chat_status != b.chat_status
        || a.game_folder != b.game_folder
        || a.songs_folder != b.songs_folder
        || a.skin_folder != b.skin_folder
        || !skin_same
    {
        bits |= GLOBAL_UI_PATHS;
    }
    bits
}

fn attrs_eq(a: &BeatmapPPState, b: &BeatmapPPState) -> bool {
    match (&a.attributes, &b.attributes) {
        (None, None) => true,
        (Some(x), Some(y)) => {
            f64_eq(x.stars, y.stars)
                && f64_eq(x.pp, y.pp)
                && f64_eq(x.max_achieved, y.max_achieved)
                && f64_eq(x.max_achievable, y.max_achievable)
                && f64_eq(x.fc_pp, y.fc_pp)
                && f64_eq(x.current.pp, y.current.pp)
                && f64_eq(x.current.accuracy, y.current.accuracy)
                && f64_eq(x.current.aim, y.current.aim)
                && f64_eq(x.current.difficulty, y.current.difficulty)
                && f64_eq(x.current.flashlight, y.current.flashlight)
                && f64_eq(x.current.speed, y.current.speed)
                && f64_eq(x.current.reading, y.current.reading)
                && f64_eq(x.fc.pp, y.fc.pp)
                && f64_eq(x.fc.accuracy, y.fc.accuracy)
                && f64_eq(x.fc.aim, y.fc.aim)
                && f64_eq(x.fc.difficulty, y.fc.difficulty)
                && f64_eq(x.fc.flashlight, y.fc.flashlight)
                && f64_eq(x.fc.speed, y.fc.speed)
                && f64_eq(x.fc.reading, y.fc.reading)
        }
        _ => false,
    }
}

fn beatmap_diff(a: &BeatmapPPState, b: &BeatmapPPState) -> u64 {
    let mut bits = 0u64;
    if a.mode != b.mode
        || a.first_object_time != b.first_object_time
        || !opt_arc_ptr_eq(&a.parsed, &b.parsed)
    {
        bits |= BEATMAP_PARSED;
    }
    if a.event_status.kiai != b.event_status.kiai
        || a.event_status.break_time != b.event_status.break_time
        || !f64_eq(a.event_status.bpm, b.event_status.bpm)
    {
        bits |= BEATMAP_EVENT;
    }
    if !attrs_eq(a, b) {
        bits |= BEATMAP_ATTRS;
    }
    if a.pp_acc.len() != b.pp_acc.len()
        || a.pp_acc
            .iter()
            .zip(b.pp_acc.iter())
            .any(|((k1, v1), (k2, v2))| k1 != k2 || !f64_eq(*v1, *v2))
    {
        bits |= BEATMAP_PP_ACC;
    }
    if !Arc::ptr_eq(&a.graph, &b.graph) && !strain_graph_eq(a, b) {
        bits |= BEATMAP_GRAPH;
    }
    bits
}

fn strain_graph_eq(a: &BeatmapPPState, b: &BeatmapPPState) -> bool {
    let x = &a.graph;
    let y = &b.graph;
    f64_slice_eq(&x.primary, &y.primary)
        && f64_slice_eq(&x.x_axis, &y.x_axis)
        && x.series.len() == y.series.len()
        && x.series
            .iter()
            .zip(&y.series)
            .all(|(sx, sy)| sx.name == sy.name && f64_slice_eq(&sx.data, &sy.data))
}

fn menu_eq(a: &MenuState, b: &MenuState) -> bool {
    a.gamemode == b.gamemode
        && a.map_id == b.map_id
        && a.set_id == b.set_id
        && opt_f64_eq(a.mp3_length, b.mp3_length)
        && opt_f64_eq(a.ranked_status, b.ranked_status)
        && a.checksum == b.checksum
        && a.title == b.title
        && a.title_original == b.title_original
        && a.artist == b.artist
        && a.artist_original == b.artist_original
        && a.creator == b.creator
        && a.difficulty == b.difficulty
        && a.folder == b.folder
        && a.filename == b.filename
        && a.background_filename == b.background_filename
        && a.audio_filename == b.audio_filename
}

fn result_eq(a: &ResultScreenState, b: &ResultScreenState) -> bool {
    let x = &a.raw;
    let y = &b.raw;
    x.mode == y.mode
        && x.max_combo == y.max_combo
        && f64_eq(x.online_id, y.online_id)
        && f64_eq(x.score, y.score)
        && f64_eq(x.accuracy, y.accuracy)
        && f64_eq(a.pp, b.pp)
        && f64_eq(a.fc_pp, b.fc_pp)
        && a.grade == b.grade
        && x.player_name == y.player_name
        && x.date == y.date
        && x.statistics == y.statistics
        && mods_eq(&x.mods, &y.mods)
}

fn lb_player_state_eq(a: &LeaderboardPlayerState, b: &LeaderboardPlayerState) -> bool {
    a.combo == b.combo
        && a.max_combo == b.max_combo
        && a.team == b.team
        && a.position == b.position
        && a.is_passing == b.is_passing
        && f64_eq(a.score, b.score)
        && a.name == b.name
        && a.statistics == b.statistics
        && mods_eq(&a.mods, &b.mods)
}

fn lb_scores_eq(a: &[LeaderboardPlayer], b: &[LeaderboardPlayer]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.is_passing == y.is_passing
                && x.position == y.position
                && x.team == y.team
                && x.user_id == y.user_id
                && x.combo == y.combo
                && x.max_combo == y.max_combo
                && f64_eq(x.score, y.score)
                && f64_eq(x.accuracy, y.accuracy)
                && x.name == y.name
                && x.statistics == y.statistics
                && mods_eq(&x.mods, &y.mods)
        })
}

fn gameplay_diff(a: &GameplayState, b: &GameplayState) -> u64 {
    let mut bits = 0u64;
    if !f64_eq(a.score, b.score) {
        bits |= GP_SCORE;
    }
    if a.combo != b.combo || a.max_combo != b.max_combo {
        bits |= GP_COMBO;
    }
    if !f64_eq(a.accuracy, b.accuracy) {
        bits |= GP_ACCURACY;
    }
    if !f64_eq(a.player_hp, b.player_hp) || !f64_eq(a.player_hp_smooth, b.player_hp_smooth) {
        bits |= GP_HEALTH;
    }
    if a.slider_breaks != b.slider_breaks || a.statistics != b.statistics {
        bits |= GP_JUDGEMENTS;
    }
    if a.retries != b.retries {
        bits |= GP_RETRIES;
    }
    if a.failed != b.failed {
        bits |= GP_FAILED;
    }
    if a.player_name != b.player_name {
        bits |= GP_PLAYER_NAME;
    }
    if a.mode != b.mode {
        bits |= GP_MODE;
    }
    if !mods_eq(&a.mods, &b.mods) {
        bits |= GP_MODS;
    }
    if a.grade_current != b.grade_current || a.grade_expected != b.grade_expected {
        bits |= GP_RANK;
    }
    if !f64_eq(a.unstable_rate, b.unstable_rate) {
        bits |= GP_UR;
    }
    if a.leaderboard_visible != b.leaderboard_visible {
        bits |= GP_LB_VISIBLE;
    }
    if !lb_player_state_eq(&a.leaderboard_player, &b.leaderboard_player) {
        bits |= GP_LB_PLAYER;
    }
    if !lb_scores_eq(&a.leaderboard_scores, &b.leaderboard_scores) {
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
mod tests {
    use super::*;
    use crate::project::{DiffSink, LastValues, ProjectionSink, o5_tests};
    use vosu_osu_model::memory::Catcher;
    use vosu_plugin_api::PublishBatchWriter;

    #[test]
    fn untouched_groups_never_invoke_the_encoder() {
        let initial = o5_tests::sample();
        let mut next = initial.clone();
        Arc::make_mut(&mut next.regular).menu.title = Some("changed".into());
        let dirty = Dirty::between(Some(&initial), &next);
        assert!(dirty.contains(P::ChartTitle));
        assert!(!dirty.contains(P::OsuBeatmapStats));
        assert!(!dirty.contains(P::OsuProfile));
        assert!(!dirty.contains(P::OsuKeysAll));
        assert!(!dirty.contains(P::OsuSettingsResolution));
        let mut last = LastValues::default();
        let mut writer = PublishBatchWriter::new();
        writer.begin(10);
        let mut sink = DiffSink::filtered(&mut last, &mut writer, dirty);
        let mut called = false;
        sink.put_cbor(P::OsuBeatmapStats, &mut |_| called = true);
        assert!(!called, "unchanged groups must not encode before diffing");
        sink.put_cbor(P::ChartTitle, &mut |out| {
            called = true;
            out.push(0xf6);
        });
        assert!(called, "changed groups must reach their encoder");
    }

    #[test]
    fn fine_grained_score_and_precise_time_isolate_unrelated_encoders() {
        let initial = o5_tests::sample();

        let mut score_next = initial.clone();
        Arc::make_mut(&mut score_next.regular).gameplay.score = 42.0;
        let dirty = Dirty::between(Some(&initial), &score_next);
        assert!(dirty.contains(P::PlayScore));
        assert!(dirty.contains(P::OsuPlayScore));
        assert!(!dirty.contains(P::OsuResult));
        assert!(!dirty.contains(P::OsuTourney));
        assert!(!dirty.contains(P::OsuPlayCombo));
        assert!(!dirty.contains(P::OsuPlayJudgements));
        assert!(!dirty.contains(P::OsuPlayStatistics));
        assert!(!dirty.contains(P::OsuLeaderboard));
        assert!(!dirty.contains(P::OsuSessionFocused));

        let mut time_next = initial.clone();
        Arc::make_mut(&mut time_next.precise).play_time = 123.5;
        let dirty = Dirty::between(Some(&initial), &time_next);
        assert!(dirty.contains(P::OsuBeatmapTimeLive));
        assert!(dirty.contains(P::PlayProgress));
        assert!(!dirty.contains(P::OsuKeysAll));
        assert!(!dirty.contains(P::OsuKeysOverlay));
        assert!(!dirty.contains(P::OsuPlayHitErrors));
        assert!(!dirty.contains(P::OsuPlayCatcher));
        assert!(!dirty.contains(P::OsuTourney));
        assert!(!dirty.contains(P::OsuSessionFocused));
    }

    #[test]
    fn float_sign_bit_result_catcher_and_session_flags_mark_exact_targets() {
        let initial = o5_tests::sample();

        // Negative zero vs positive zero must be detected for DiffSink bitwise parity.
        let mut neg_zero = initial.clone();
        Arc::make_mut(&mut neg_zero.regular).gameplay.accuracy = -0.0;
        let mut pos_zero = initial.clone();
        Arc::make_mut(&mut pos_zero.regular).gameplay.accuracy = 0.0;
        let dirty = Dirty::between(Some(&pos_zero), &neg_zero);
        assert!(dirty.contains(P::OsuPlayAccuracyPercent));
        assert!(dirty.contains(P::PlayAccuracy));
        assert!(!dirty.contains(P::OsuPlayScore));

        // Result screen changes mark OsuResult and dependent cross-lane pointers.
        let mut res_next = initial.clone();
        Arc::make_mut(&mut res_next.regular).result_screen.pp = 512.25;
        let dirty = Dirty::between(Some(&initial), &res_next);
        assert!(dirty.contains(P::OsuResult));
        assert!(!dirty.contains(P::OsuPlayScore));

        // Catcher change marks only OsuPlayCatcher.
        let mut catcher_next = initial.clone();
        Arc::make_mut(&mut catcher_next.precise).catcher = Some(Catcher {
            x: 10.0,
            dashing: false,
        });
        let dirty = Dirty::between(Some(&initial), &catcher_next);
        assert!(dirty.contains(P::OsuPlayCatcher));
        assert!(!dirty.contains(P::OsuBeatmapTimeLive));
        assert!(!dirty.contains(P::OsuPlayHitErrors));

        // Explicit session/tournament flags mark only their respective targets.
        let dirty = Dirty::between_with_session(Some(&initial), &initial, true, false);
        assert!(dirty.contains(P::OsuSessionFocused));
        assert!(!dirty.contains(P::OsuTourney));

        let dirty = Dirty::between_with_session(Some(&initial), &initial, false, true);
        assert!(dirty.contains(P::OsuTourney));
        assert!(dirty.contains(P::OsuTourneyAvailability));
        assert!(!dirty.contains(P::OsuSessionFocused));

        // Distinct Arc instances with equal empty StrainGraphs do not trigger graph encoding.
        let mut same_graph = initial.clone();
        Arc::make_mut(&mut same_graph.regular).beatmap.graph =
            Arc::new((*initial.regular.beatmap.graph).clone());
        let dirty = Dirty::between(Some(&initial), &same_graph);
        assert!(!dirty.contains(P::OsuPerformanceGraph));

        let mut diff_graph = initial.clone();
        Arc::make_mut(&mut Arc::make_mut(&mut diff_graph.regular).beatmap.graph)
            .primary
            .push(1.0);
        let dirty = Dirty::between(Some(&initial), &diff_graph);
        assert!(dirty.contains(P::OsuPerformanceGraph));
    }
}

mod parse;
mod random;
use crate::{
    BeatmapDifficultyData, DifficultyAttrsData, DifficultyConfig, Error, ModValue, ParsedMapView,
    Ruleset, ScoreInfoData, StructuredMod, ruleset,
};
use random::apply_random;
use rosu_map::section::{general::GameMode, hit_objects::hit_samples::HitSoundType};
use rosu_pp::{
    Beatmap, GameMods,
    model::hit_object::{HitObject, HitObjectKind, HoldNote},
};
use std::borrow::Cow;
use std::sync::{
    Arc, RwLock,
    atomic::{AtomicU64, Ordering},
};

/// AR, CS, OD and HP after the applied mods.
///
/// They are kept beside the maps, whose own values stay those of the file. A calculation gets
/// them as already adjusted, so no mod can change a value twice, while osu!'s legacy score
/// estimate still finds the unmodified ones in the map.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ModdedValues {
    pub ar: f32,
    pub cs: f32,
    pub od: f32,
    pub hp: f32,
}

impl From<&Beatmap> for ModdedValues {
    fn from(map: &Beatmap) -> Self {
        Self {
            ar: map.ar,
            cs: map.cs,
            od: map.od,
            hp: map.hp,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct BeatmapState {
    // Clones and gradual snapshots retain immutable graphs; mods replace playable.
    pub original: Arc<Beatmap>,
    pub base: Arc<Beatmap>,
    pub playable: Arc<Beatmap>,
    pub values: ModdedValues,
    pub mode: Ruleset,
    pub mods: Vec<StructuredMod>,
    pub game_mods: GameMods,
}

// Performance consumes metadata, not another copy of the playable object graph.
pub(crate) struct PerformanceState<'a> {
    pub mode: Ruleset,
    pub original: &'a Beatmap,
    // Consumed only by original taiko hit-window adjustment.
    pub taiko_mods: Cow<'a, [StructuredMod]>,
}

impl BeatmapState {
    pub(crate) fn classic_scoring(&self) -> bool {
        self.mods
            .iter()
            .any(|m| m.acronym.eq_ignore_ascii_case("CL"))
    }

    pub(crate) fn performance_state(&self) -> PerformanceState<'_> {
        PerformanceState {
            mode: self.mode,
            original: &self.original,
            taiko_mods: Cow::Borrowed(&self.mods),
        }
    }
}

#[derive(Debug)]
pub struct ParsedBeatmap {
    pub(crate) state: BeatmapState,
    pub(crate) shared: Arc<RwLock<BeatmapState>>,
    pub(crate) generation: Arc<AtomicU64>,
}

impl Clone for ParsedBeatmap {
    fn clone(&self) -> Self {
        Self::from_state(self.state.clone())
    }
}

impl ParsedBeatmap {
    pub(crate) fn from_state(state: BeatmapState) -> Self {
        Self {
            shared: Arc::new(RwLock::new(state.clone())),
            state,
            generation: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn mode(&self) -> Ruleset {
        self.state.mode
    }

    pub fn mode_id(&self) -> u8 {
        self.mode().mode_id()
    }

    pub fn object_count(&self) -> u32 {
        self.state.playable.hit_objects.len() as u32
    }

    /// Version-aware osu! stacking, including HR's displayed-coordinate reflection.
    pub fn osu_stacked_heads(&self, legacy_mods: u32) -> Vec<(f64, f32, f32)> {
        let difficulty = rosu_pp::Difficulty::new().mods(legacy_mods);
        rosu_pp::osu::Osu::stacked_heads(&difficulty, &self.state.original)
    }

    pub fn structured_mods(&self) -> &[StructuredMod] {
        &self.state.mods
    }

    pub fn classic_scoring(&self) -> bool {
        self.state.classic_scoring()
    }

    pub fn score_v2(&self) -> bool {
        self.state
            .mods
            .iter()
            .any(|m| m.acronym.eq_ignore_ascii_case("SV2"))
    }

    pub fn convert(&self, mode: Ruleset) -> Result<Self, Error> {
        LiveLazerEngine.convert(self, mode)
    }

    #[cfg(any(test, feature = "oracle-debug"))]
    pub fn debug_playable_map(&self) -> &Beatmap {
        &self.state.playable
    }

    #[cfg(any(test, feature = "oracle-debug"))]
    pub fn debug_game_mods(&self) -> &GameMods {
        &self.state.game_mods
    }

    #[cfg(any(test, feature = "oracle-debug"))]
    pub fn debug_original_map(&self) -> &Beatmap {
        &self.state.original
    }

    #[cfg(any(test, feature = "oracle-debug"))]
    pub fn debug_resolved_config_mods(&self, mods: &[StructuredMod]) -> Vec<StructuredMod> {
        resolve_random_seeds(mods)
    }
}
/// Immutable live calculation preparation shared by snapshot and progressive paths.
#[derive(Debug, Clone)]
pub struct PreparedBeatmap {
    map: Arc<ParsedBeatmap>,
    config: DifficultyConfig,
    difficulty: DifficultyAttrsData,
    max_score: ScoreInfoData,
}

impl PreparedBeatmap {
    pub fn new(
        map: ParsedBeatmap,
        config: DifficultyConfig,
        difficulty: DifficultyAttrsData,
        max_score: ScoreInfoData,
    ) -> Self {
        Self {
            map: Arc::new(map),
            config,
            difficulty,
            max_score,
        }
    }

    pub fn map(&self) -> &Arc<ParsedBeatmap> {
        &self.map
    }

    pub fn config(&self) -> &DifficultyConfig {
        &self.config
    }

    pub fn difficulty(&self) -> &DifficultyAttrsData {
        &self.difficulty
    }

    pub fn max_score(&self) -> &ScoreInfoData {
        &self.max_score
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct LiveLazerEngine;

impl LiveLazerEngine {
    /// Parse a beatmap from bytes, rejecting inputs above the facade's 64 MiB
    /// budget before the parser allocates object and metadata structures.
    pub fn parse(&self, bytes: &[u8]) -> Result<ParsedBeatmap, Error> {
        const MAX_BEATMAP_BYTES: usize = 64 * 1024 * 1024;
        if bytes.len() > MAX_BEATMAP_BYTES {
            return Err(Error::Calculation(
                "beatmap exceeds the 64 MiB input limit".into(),
            ));
        }
        let map = parse::parse_beatmap_fast(bytes).map_err(Error::Parse)?;
        if map.hit_objects.len() > 250_000
            || map.hit_objects.iter().any(|object| {
                !object.start_time.is_finite() || object.start_time.abs() > 10_000_000.0
            })
        {
            return Err(Error::Calculation(
                "beatmap exceeds the supported object or timestamp budget".into(),
            ));
        }
        Ok(parsed(map))
    }

    pub fn parse_str(&self, content: &str) -> Result<ParsedBeatmap, Error> {
        self.parse(content.as_bytes())
    }

    pub fn convert(&self, map: &ParsedBeatmap, mode: Ruleset) -> Result<ParsedBeatmap, Error> {
        if map.state.mode == mode {
            return Ok(map.clone());
        }

        let source_mode = map.state.mode;
        let mut base = if source_mode == Ruleset::Mania && mode == Ruleset::Taiko {
            let mut base = map.state.original.as_ref().clone();
            base.mode = GameMode::Taiko;
            base.is_convert = true;
            base
        } else {
            convert_map(
                map.state.original.as_ref().clone(),
                mode,
                &GameMods::default().into_core(),
            )
            .map_err(|_| Error::Convert {
                from: source_mode,
                to: mode,
            })?
        };
        if source_mode == Ruleset::Mania && mode == Ruleset::Taiko {
            group_taiko_simultaneous(&mut base);
        }
        let base = Arc::new(base);
        Ok(ParsedBeatmap::from_state(BeatmapState {
            original: map.state.original.clone(),
            playable: Arc::clone(&base),
            values: ModdedValues::from(base.as_ref()),
            base,
            mode,
            mods: Vec::new(),
            game_mods: GameMods::Lazer(rosu_mods::GameMods::new()),
        }))
    }

    pub fn apply_mods(&self, map: &mut ParsedBeatmap, mods: &[StructuredMod]) -> Result<(), Error> {
        let resolved = resolve_random_seeds(mods);
        let typed_input = resolved
            .iter()
            .filter(|game_mod| !is_consumed_mod(map.state.mode, &game_mod.acronym));
        let typed = GameMods::from(crate::decode_mods(map.state.mode, typed_input)?);

        map.state.values =
            ModdedValues::from(map.state.base.as_ref()).with_mods(map.state.mode, &resolved);
        map.state.playable = apply_mods_to_map(
            &map.state.base,
            map.state.mode,
            map.state.values.cs,
            &resolved,
        );
        map.state.mods = resolved;
        map.state.game_mods = typed;
        let mut shared = map.shared.write().unwrap_or_else(|p| p.into_inner());
        *shared = map.state.clone();
        map.generation.fetch_add(1, Ordering::Release);
        Ok(())
    }

    pub fn original_beatmap_difficulty(&self, map: &ParsedBeatmap) -> BeatmapDifficultyData {
        raw_difficulty(&map.state.original)
    }

    pub fn beatmap_difficulty(&self, map: &ParsedBeatmap) -> BeatmapDifficultyData {
        let values = map.state.values;
        let mut builder = map.state.playable.attributes();

        if map.state.mode == Ruleset::Mania {
            builder.mods(map.state.game_mods.clone().into_core());
            builder
                .ar(values.ar, true)
                .cs(map.state.base.cs, true)
                .hp(values.hp, true);
        } else {
            builder
                .ar(values.ar.clamp(0.0, 10.0), false)
                .cs(values.cs, false)
                .od(values.od.clamp(0.0, 10.0), false)
                .hp(values.hp, false)
                .clock_rate(clock_rate_for_mods(&map.state.mods));
        }

        let attrs = builder.build().apply_clock_rate();

        BeatmapDifficultyData {
            approach_rate: attrs.ar as f32,
            circle_size: attrs.cs,
            overall_difficulty: attrs.od as f32,
            drain_rate: attrs.hp,
        }
    }
}

/// Resolve omitted seeds without consulting wall-clock time. This is
/// intentionally deterministic: a config is often evaluated several times
/// (difficulty, strains, gradual, performance) and all evaluations must see
/// one random map.
pub(crate) fn resolve_random_seeds(mods: &[StructuredMod]) -> Vec<StructuredMod> {
    mods.iter()
        .cloned()
        .enumerate()
        .map(|(index, mut m)| {
            if (m.acronym.eq_ignore_ascii_case("RD") || m.acronym.eq_ignore_ascii_case("TP"))
                && m.setting("seed").is_none()
            {
                let mut seed = 0x6d2b_79f5_u32 ^ index as u32;
                for byte in m.acronym.bytes() {
                    seed = seed.rotate_left(5) ^ u32::from(byte);
                }
                m.settings.insert(
                    "seed".into(),
                    ModValue::Number(f64::from(seed & 0x7fff_ffff)),
                );
            }
            m
        })
        .collect()
}

fn convert_map(
    map: Beatmap,
    mode: Ruleset,
    mods: &GameMods,
) -> Result<Beatmap, rosu_pp::model::mode::ConvertError> {
    if map.mode == mode.game_mode() {
        return Ok(map);
    }

    map.convert(mode.game_mode(), mods)
}

fn parsed(map: Beatmap) -> ParsedBeatmap {
    let mode = ruleset(map.mode);
    let original = Arc::new(map);
    ParsedBeatmap::from_state(BeatmapState {
        original: Arc::clone(&original),
        base: Arc::clone(&original),
        values: ModdedValues::from(original.as_ref()),
        playable: original,
        mode,
        mods: Vec::new(),
        game_mods: GameMods::Lazer(rosu_mods::GameMods::new()),
    })
}

fn raw_difficulty(map: &Beatmap) -> BeatmapDifficultyData {
    BeatmapDifficultyData {
        approach_rate: map.ar,
        circle_size: map.cs,
        overall_difficulty: map.od,
        drain_rate: map.hp,
    }
}

fn group_taiko_simultaneous(map: &mut Beatmap) {
    if map.hit_objects.is_empty() {
        return;
    }

    let old_sounds = std::mem::take(&mut map.hit_sounds);
    let mut objects = Vec::with_capacity(map.hit_objects.len());
    let mut sounds = Vec::with_capacity(old_sounds.len());
    let mut last_time = None;
    let mut first_can_be_strong = false;
    for (index, object) in map.hit_objects.drain(..).enumerate() {
        if last_time == Some(object.start_time) {
            if first_can_be_strong && let Some(sound) = sounds.last_mut() {
                *sound = HitSoundType::from(u8::from(*sound) | HitSoundType::FINISH);
            }
            continue;
        }
        last_time = Some(object.start_time);
        first_can_be_strong = object.is_circle();
        objects.push(object);
        if let Some(sound) = old_sounds.get(index).copied() {
            sounds.push(sound);
        }
    }
    map.hit_objects = objects;
    map.hit_sounds = sounds;
}

pub(crate) fn clock_rate_for_mods(mods: &[StructuredMod]) -> f64 {
    mods.iter().fold(1.0, |clock_rate, game_mod| {
        let ac = game_mod.acronym.as_str();
        let rate = if ac.eq_ignore_ascii_case("DT") || ac.eq_ignore_ascii_case("NC") {
            game_mod.number("speed_change").unwrap_or(1.5)
        } else if ac.eq_ignore_ascii_case("HT") || ac.eq_ignore_ascii_case("DC") {
            game_mod.number("speed_change").unwrap_or(0.75)
        } else if ac.eq_ignore_ascii_case("WU")
            || ac.eq_ignore_ascii_case("WD")
            || ac.eq_ignore_ascii_case("AS")
        {
            game_mod.number("initial_rate").unwrap_or(1.0)
        } else {
            1.0
        };

        clock_rate * rate
    })
}

pub(crate) fn is_consumed_mod(mode: Ruleset, acronym: &str) -> bool {
    match mode {
        Ruleset::Osu => acronym.eq_ignore_ascii_case("RD") || acronym.eq_ignore_ascii_case("TP"),
        // The committed taiko wrapper vectors require SW as an explicit
        // target no-op during PlayBeatmap.applyMods.
        Ruleset::Taiko => {
            acronym.eq_ignore_ascii_case("RD")
                || acronym.eq_ignore_ascii_case("SW")
                || acronym.eq_ignore_ascii_case("SR")
        }
        Ruleset::Mania => {
            acronym.eq_ignore_ascii_case("RD")
                || acronym.eq_ignore_ascii_case("MR")
                || acronym.eq_ignore_ascii_case("HO")
                || acronym.eq_ignore_ascii_case("IN")
        }
        Ruleset::Catch => false,
    }
}

pub(crate) fn apply_taiko_od_mods(mut od: f32, mods: &[StructuredMod]) -> f32 {
    for game_mod in mods {
        let ac = game_mod.acronym.as_str();
        if ac.eq_ignore_ascii_case("EZ") {
            od *= 0.5;
        } else if ac.eq_ignore_ascii_case("HR") {
            od = (od * 1.4).min(10.0);
        } else if ac.eq_ignore_ascii_case("DA")
            && let Some(value) = game_mod.number("overall_difficulty")
        {
            let max = if game_mod.boolean("extended_limits").unwrap_or(false) {
                11.0
            } else {
                10.0
            };
            od = value.clamp(0.0, max) as f32;
        }
    }
    od
}

impl ModdedValues {
    pub(crate) fn with_mods(mut self, mode: Ruleset, mods: &[StructuredMod]) -> Self {
        for game_mod in mods {
            let ac = game_mod.acronym.as_str();
            if ac.eq_ignore_ascii_case("EZ") {
                self.ar *= 0.5;
                self.hp *= 0.5;
                if mode != Ruleset::Mania {
                    self.cs *= 0.5;
                    self.od *= 0.5;
                }
            } else if ac.eq_ignore_ascii_case("HR") {
                self.hp = (self.hp * 1.4).min(10.0);
                if mode != Ruleset::Mania {
                    self.od = (self.od * 1.4).min(10.0);
                }
                if matches!(mode, Ruleset::Osu | Ruleset::Catch) {
                    self.cs = (self.cs * 1.3).min(10.0);
                    self.ar = (self.ar * 1.4).min(10.0);
                }
            } else if ac.eq_ignore_ascii_case("DA") {
                self.apply_difficulty_adjust(mode, game_mod);
            }
        }
        self
    }

    fn apply_difficulty_adjust(&mut self, mode: Ruleset, game_mod: &StructuredMod) {
        let extended = game_mod.boolean("extended_limits").unwrap_or(false);
        let max = if extended { 11.0 } else { 10.0 };
        let mania_od_max = if extended { 15.0 } else { 10.0 };
        let clamp = |value: f64, min: f64, max: f64| value.clamp(min, max) as f32;

        if matches!(mode, Ruleset::Osu | Ruleset::Catch) {
            if let Some(value) = game_mod.number("approach_rate") {
                let min = if extended && mode == Ruleset::Osu {
                    -10.0
                } else {
                    0.0
                };
                self.ar = clamp(value, min, max);
            }
            if let Some(value) = game_mod.number("circle_size") {
                self.cs = clamp(value, 0.0, max);
            }
        }
        if let Some(value) = game_mod.number("overall_difficulty") {
            let (min, max) = if extended && mode == Ruleset::Mania {
                (-15.0, mania_od_max)
            } else {
                (0.0, max)
            };
            self.od = clamp(value, min, max);
        }
        if let Some(value) = game_mod.number("drain_rate") {
            self.hp = clamp(value, 0.0, max);
        }
    }
}

pub(crate) fn apply_mods_to_map(
    base: &Arc<Beatmap>,
    mode: Ruleset,
    cs: f32,
    mods: &[StructuredMod],
) -> Arc<Beatmap> {
    let mut playable = Arc::clone(base);
    for game_mod in mods {
        let [a, b] = game_mod.acronym.as_bytes() else {
            continue;
        };
        match &[a.to_ascii_uppercase(), b.to_ascii_uppercase()] {
            acronym if acronym == b"RD" || (acronym == b"TP" && mode == Ruleset::Osu) => {
                apply_random(
                    Arc::make_mut(&mut playable),
                    mode,
                    cs,
                    game_mod.number("seed").unwrap_or(0.0) as i32,
                    game_mod.number("angle_sharpness").unwrap_or(7.0) as f32,
                )
            }
            b"SW" if mode == Ruleset::Taiko => {
                // Explicit target no-op: SW does not mutate taiko hit sounds/types.
            }
            b"SR" if mode == Ruleset::Taiko => {
                apply_simplified_rhythm(Arc::make_mut(&mut playable), game_mod);
            }
            b"MR" if mode == Ruleset::Mania => apply_mirror_mania(Arc::make_mut(&mut playable)),
            b"HO" if mode == Ruleset::Mania => apply_hold_off_mania(Arc::make_mut(&mut playable)),
            b"IN" if mode == Ruleset::Mania => apply_invert_mania(Arc::make_mut(&mut playable)),
            _ => {}
        }
    }
    playable
}

fn apply_mirror_mania(map: &mut Beatmap) {
    let columns = map.cs.max(1.0).round() as usize;
    for object in &mut map.hit_objects {
        object.pos.x = ((columns - 1 - mania_column(object.pos.x, columns)) as f32
            * (512.0 / columns as f32))
            .ceil();
    }
}

fn apply_hold_off_mania(map: &mut Beatmap) {
    let mut objects = Vec::with_capacity(map.hit_objects.len());
    for object in &map.hit_objects {
        if object.is_circle() {
            objects.push(HitObject {
                pos: object.pos,
                start_time: object.start_time,
                new_combo: object.new_combo,
                index_in_current_combo: object.index_in_current_combo,
                kind: HitObjectKind::Circle,
            });
        }
    }
    for object in &map.hit_objects {
        if object.is_hold_note() {
            objects.push(HitObject {
                pos: object.pos,
                start_time: object.start_time,
                new_combo: object.new_combo,
                index_in_current_combo: object.index_in_current_combo,
                kind: HitObjectKind::Circle,
            });
        }
    }
    objects.sort_by(|a, b| a.start_time.total_cmp(&b.start_time));
    map.hit_objects = objects;
    map.hit_sounds.clear();
}

fn apply_invert_mania(map: &mut Beatmap) {
    let columns = map.cs.max(1.0).round() as usize;
    let mut grouped: Vec<Vec<(f64, rosu_pp::model::hit_object::Pos)>> = vec![Vec::new(); columns];

    for object in &map.hit_objects {
        let column = mania_column(object.pos.x, columns);
        match &object.kind {
            HitObjectKind::Circle => grouped[column].push((object.start_time, object.pos)),
            HitObjectKind::Hold(_) => grouped[column].push((object.start_time, object.pos)),
            _ => {}
        }
    }

    let mut objects = Vec::with_capacity(map.hit_objects.len());
    for locations in &mut grouped {
        if locations.is_empty() {
            continue;
        }
        locations.sort_by(|a, b| a.0.total_cmp(&b.0));
        let pos = locations[0].1;
        for pair in locations.windows(2) {
            let start_time = pair[0].0;
            let end_time = pair[1].0;
            let beat_length = beat_len_at(map, end_time);
            let delta = end_time - start_time;
            let duration = (delta / 2.0).max(delta - beat_length / 4.0);
            objects.push(HitObject {
                pos,
                start_time,
                new_combo: false,
                index_in_current_combo: 0,
                kind: HitObjectKind::Hold(HoldNote { duration }),
            });
        }
    }

    objects.sort_by(|a, b| a.start_time.total_cmp(&b.start_time));
    map.hit_objects = objects;
    map.hit_sounds.clear();
    map.breaks.clear();
}
fn apply_simplified_rhythm(map: &mut Beatmap, game_mod: &StructuredMod) {
    let conversions = [
        (
            8_u32,
            4_u32,
            game_mod.boolean("one_eighth_conversion").unwrap_or(false),
        ),
        (
            6,
            4,
            game_mod.boolean("one_sixth_conversion").unwrap_or(true),
        ),
        (
            3,
            2,
            game_mod.boolean("one_third_conversion").unwrap_or(false),
        ),
    ];

    for (base, adjusted, enabled) in conversions {
        if !enabled {
            continue;
        }

        let mut remove = vec![false; map.hit_objects.len()];
        let mut pattern_start = None;

        for index in 1..=map.hit_objects.len() {
            let continues =
                index < map.hit_objects.len() && snap_between(map, index - 1, index) == base;

            if continues {
                pattern_start.get_or_insert(index - 1);
            } else if let Some(start) = pattern_start.take() {
                for (offset, should_remove) in remove[start..index].iter_mut().enumerate() {
                    let j = start + offset;
                    if base == 8 && offset % 2 == 1 {
                        *should_remove = true;
                    } else if matches!(base, 6 | 3) {
                        if offset % 3 == 1 {
                            *should_remove = true;
                        } else if offset % 3 == 2 {
                            let beat = beat_len_at(map, map.hit_objects[j].start_time);
                            let previous = map.hit_objects[j - 2].start_time;
                            map.hit_objects[j].start_time = previous + beat / adjusted as f64;
                        }
                    }
                }
            }
        }

        let old_sounds = std::mem::take(&mut map.hit_sounds);
        let mut objects = Vec::with_capacity(map.hit_objects.len());
        let mut new_sounds = Vec::with_capacity(old_sounds.len());
        for (index, object) in map.hit_objects.drain(..).enumerate() {
            if !remove[index] {
                objects.push(object);
                if let Some(sound) = old_sounds.get(index).copied() {
                    new_sounds.push(sound);
                }
            }
        }

        map.hit_objects = objects;
        map.hit_sounds = new_sounds;
        map.hit_objects
            .sort_by(|a, b| a.start_time.total_cmp(&b.start_time));
    }
}

fn snap_between(map: &Beatmap, current: usize, next: usize) -> u32 {
    let beat = beat_len_at(map, map.hit_objects[next].start_time);
    if beat <= 0.0 {
        return 0;
    }
    let ratio = (map.hit_objects[next].start_time - map.hit_objects[current].start_time) / beat;
    [1_u32, 2, 3, 4, 6, 8, 12, 16]
        .into_iter()
        .min_by(|a, b| {
            (ratio - 1.0 / f64::from(*a))
                .abs()
                .total_cmp(&(ratio - 1.0 / f64::from(*b)).abs())
        })
        .unwrap_or(0)
}

fn beat_len_at(map: &Beatmap, time: f64) -> f64 {
    map.timing_points
        .iter()
        .rev()
        .find(|point| point.time <= time)
        .map_or(500.0, |point| point.beat_len)
}

fn mania_column(x: f32, columns: usize) -> usize {
    ((x * columns as f32 / 512.0).floor() as usize).min(columns.saturating_sub(1))
}

// Difficulty-only callers do not need the state used by performance.
pub(crate) fn configured_difficulty(
    map: &ParsedBeatmap,
    config: &DifficultyConfig,
) -> Result<(rosu_pp::Difficulty, Arc<Beatmap>), Error> {
    let view = ParsedMapView {
        mode: map.state.mode,
        playable: &map.state.playable,
        values: map.state.values,
        mods: &map.state.mods,
        game_mods: &map.state.game_mods,
    };
    crate::difficulty_builder(&view, config)
}

pub(crate) fn configured<'a>(
    map: &'a ParsedBeatmap,
    config: &DifficultyConfig,
) -> Result<(PerformanceState<'a>, rosu_pp::Difficulty, Arc<Beatmap>), Error> {
    let (difficulty, playable) = configured_difficulty(map, config)?;
    if config.mods.is_empty() || map.state.mode != Ruleset::Taiko {
        // Other rulesets consume only the already-validated difficulty mods.
        return Ok((map.state.performance_state(), difficulty, playable));
    }

    let mode = map.state.mode;
    let mut combined = map.state.mods.clone();
    combined.extend(resolve_random_seeds(&config.mods));

    let state = PerformanceState {
        original: &map.state.original,
        mode,
        taiko_mods: Cow::Owned(combined),
    };

    Ok((state, difficulty, playable))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const SAMPLE: &[u8] = br#"osu file format v14

[General]
Mode:0

[Difficulty]
HPDrainRate:5
CircleSize:4
OverallDifficulty:8
ApproachRate:9
SliderMultiplier:1.4
SliderTickRate:1

[TimingPoints]
0,500,4,2,1,80,1,0

[HitObjects]
64,192,1000,1,0,0:0:0:0:
256,192,1500,2,0,B|320:192,1,140
448,192,2200,1,0,0:0:0:0:
"#;

    #[test]
    fn non_mutating_mods_share_playable_arc_and_mutating_mods_clone() {
        let engine = LiveLazerEngine;
        let mut map = engine.parse(SAMPLE).unwrap();
        assert!(Arc::ptr_eq(&map.state.original, &map.state.base));
        assert!(Arc::ptr_eq(&map.state.base, &map.state.playable));

        let dt = StructuredMod {
            acronym: "DT".into(),
            settings: BTreeMap::from([("speed_change".into(), ModValue::Number(1.25))]),
        };
        engine.apply_mods(&mut map, &[dt]).unwrap();
        assert!(Arc::ptr_eq(&map.state.base, &map.state.playable));

        let hr = StructuredMod {
            acronym: "HR".into(),
            settings: BTreeMap::new(),
        };
        engine.apply_mods(&mut map, &[hr]).unwrap();
        assert!(Arc::ptr_eq(&map.state.base, &map.state.playable));

        let random = StructuredMod {
            acronym: "RD".into(),
            settings: BTreeMap::new(),
        };
        engine.apply_mods(&mut map, &[random]).unwrap();
        assert!(!Arc::ptr_eq(&map.state.base, &map.state.playable));

        engine.apply_mods(&mut map, &[]).unwrap();
        assert!(Arc::ptr_eq(&map.state.base, &map.state.playable));
    }

    #[test]
    fn gradual_fast_path_observes_same_handle_mod_updates() {
        let engine = LiveLazerEngine;
        let mut map = engine.parse(SAMPLE).unwrap();
        let mut gradual = engine
            .gradual_difficulty(&map, &DifficultyConfig::default())
            .unwrap();
        gradual.skip_to_end();
        let score = gradual.create_progressive_score(0.95).unwrap();
        let before = gradual.performance_from_score(score).unwrap();

        let da = StructuredMod {
            acronym: "DA".into(),
            settings: BTreeMap::from([("overall_difficulty".into(), ModValue::Number(1.0))]),
        };
        engine.apply_mods(&mut map, &[da]).unwrap();
        let after = gradual.performance_from_score(score).unwrap();
        assert_ne!(after.pp, before.pp);
    }
}

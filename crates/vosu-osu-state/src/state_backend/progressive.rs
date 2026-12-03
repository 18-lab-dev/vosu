use std::sync::Arc;

use vosu_osu_calc::progressive::{
    CalculationOutcome, ClientScoring, DifficultyAttributes, GameplayGate, HitStatistics,
    PerformanceAttributes, ProgressiveAttributes, Ruleset, ScoreInput, SkipReason,
};

pub(super) struct PreparedLive {
    pub(super) prepared: Arc<vosu_pp::PreparedBeatmap>,
    pub(super) full_summary: DifficultyAttributes,
    pub(super) max_score: ScoreInput,
}

impl PreparedLive {
    pub(super) fn new(prepared: Arc<vosu_pp::PreparedBeatmap>) -> Self {
        let full_summary = difficulty_summary(prepared.difficulty());
        let mut max_score = score_input(*prepared.max_score());
        max_score.max_combo = i64::from(prepared.difficulty().max_combo);
        Self {
            prepared,
            full_summary,
            max_score,
        }
    }
}

pub(super) struct GameplayTick<'a> {
    pub(super) gate: GameplayGate,
    pub(super) reset_fc_pp: f64,
    pub(super) beatmap_checksum: &'a str,
    pub(super) mods_checksum: &'a str,
    pub(super) mp3_length: f64,
    pub(super) play_time: f64,
    pub(super) mode: Ruleset,
    pub(super) client: ClientScoring,
    pub(super) score: i64,
    pub(super) combo: i64,
    pub(super) max_combo: i64,
    pub(super) statistics: HitStatistics,
}

#[derive(Default)]
struct KeyCache {
    beatmap_checksum: String,
    mode: u8,
    mods_checksum: String,
    mp3_length: f64,
    valid: bool,
}

impl KeyCache {
    fn matches(&self, checksum: &str, mode: u8, mods_checksum: &str, mp3_length: f64) -> bool {
        self.valid
            && self.mode == mode
            && (self.mp3_length.to_bits() == mp3_length.to_bits()
                || (self.mp3_length.is_nan() && mp3_length.is_nan()))
            && self.beatmap_checksum == checksum
            && self.mods_checksum == mods_checksum
    }

    fn set(&mut self, checksum: &str, mode: u8, mods_checksum: &str, mp3_length: f64) {
        self.beatmap_checksum.clear();
        self.beatmap_checksum.push_str(checksum);
        self.mode = mode;
        self.mods_checksum.clear();
        self.mods_checksum.push_str(mods_checksum);
        self.mp3_length = mp3_length;
        self.valid = true;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FullScoreKey {
    total_score: i64,
    is_legacy_score: bool,
    max_combo: i32,
    slider_end_hits: i32,
    combo_breaks: i32,
    ignore_hits: i32,
    ignore_misses: i32,
    large_bonuses: i32,
    small_bonuses: i32,
    large_tick_hits: i32,
    large_tick_misses: i32,
    small_tick_hits: i32,
    small_tick_misses: i32,
    perfects: i32,
    greats: i32,
    goods: i32,
    oks: i32,
    mehs: i32,
    misses: i32,
}

impl FullScoreKey {
    fn from_score(data: &vosu_pp::ScoreInfoData) -> Self {
        Self {
            // `vosu_pp` reads `total_score` only when `is_legacy_score` is set.
            total_score: if data.is_legacy_score {
                data.total_score
            } else {
                0
            },
            is_legacy_score: data.is_legacy_score,
            max_combo: data.max_combo,
            slider_end_hits: data.slider_end_hits,
            combo_breaks: data.combo_breaks,
            ignore_hits: data.ignore_hits,
            ignore_misses: data.ignore_misses,
            large_bonuses: data.large_bonuses,
            small_bonuses: data.small_bonuses,
            large_tick_hits: data.large_tick_hits,
            large_tick_misses: data.large_tick_misses,
            small_tick_hits: data.small_tick_hits,
            small_tick_misses: data.small_tick_misses,
            perfects: data.perfects,
            greats: data.greats,
            goods: data.goods,
            oks: data.oks,
            mehs: data.mehs,
            misses: data.misses,
        }
    }
}

#[derive(Default)]
pub(super) struct LiveGameplayState {
    gradual: Option<vosu_pp::GradualDifficulty>,
    gradual_prepared: Option<Arc<vosu_pp::PreparedBeatmap>>,
    needs_rewind: bool,
    previous_key: KeyCache,
    previous_play_time: f64,
    attributes: ProgressiveAttributes,
    last_full_eval: Option<(FullScoreKey, PerformanceAttributes)>,
}

impl LiveGameplayState {
    pub(super) fn attributes(&self) -> &ProgressiveAttributes {
        &self.attributes
    }

    pub(super) fn reset_all_retaining_gradual(&mut self) {
        self.needs_rewind = true;
        self.previous_key.valid = false;
        self.previous_play_time = 0.0;
        self.attributes = ProgressiveAttributes::default();
        self.last_full_eval = None;
    }

    pub(super) fn reset_for_new_map(&mut self) {
        self.gradual = None;
        self.gradual_prepared = None;
        self.needs_rewind = false;
        self.previous_key.valid = false;
        self.previous_play_time = 0.0;
        self.attributes = ProgressiveAttributes::default();
        self.last_full_eval = None;
    }

    pub(super) fn reset_quick(&mut self) {
        self.previous_play_time = 0.0;
        self.needs_rewind = true;
    }

    pub(super) fn reset_for_retry(&mut self, fc_pp_100: f64) {
        self.reset_quick();
        self.attributes = ProgressiveAttributes {
            fc_pp: fc_pp_100,
            ..ProgressiveAttributes::default()
        };
    }

    pub(super) fn update(
        &mut self,
        live: &PreparedLive,
        tick: GameplayTick<'_>,
    ) -> CalculationOutcome {
        let skipped = match tick.gate {
            GameplayGate::Active => None,
            GameplayGate::CalculationDisabled => Some(SkipReason::CalculationDisabled),
            GameplayGate::MissingGameFolder => Some(SkipReason::MissingGameFolder),
            GameplayGate::BeatmapUnavailable => Some(SkipReason::BeatmapUnavailable),
            GameplayGate::BeforeFirstObject => {
                self.reset_quick();
                None
            }
            GameplayGate::Retry => {
                self.reset_for_retry(tick.reset_fc_pp);
                None
            }
            GameplayGate::SongSelectionReset => {
                self.reset_for_retry(tick.reset_fc_pp);
                Some(SkipReason::SongSelectionReset)
            }
            GameplayGate::NotPlaying => Some(SkipReason::NotPlaying),
            GameplayGate::Tournament => Some(SkipReason::Tournament),
        };
        if let Some(reason) = skipped {
            return CalculationOutcome::Skipped(reason);
        }

        let map_matches = self
            .gradual_prepared
            .as_ref()
            .is_some_and(|existing| Arc::ptr_eq(existing, &live.prepared));
        let key_matches = self.previous_key.matches(
            tick.beatmap_checksum,
            tick.mode as u8,
            tick.mods_checksum,
            tick.mp3_length,
        );
        if !map_matches || self.gradual.is_none() {
            match vosu_pp::LiveLazerEngine
                .gradual_difficulty(live.prepared.map(), live.prepared.config())
            {
                Ok(gradual) => {
                    self.gradual = Some(gradual);
                    self.gradual_prepared = Some(Arc::clone(&live.prepared));
                    self.last_full_eval = None;
                    self.needs_rewind = false;
                }
                Err(error) => return CalculationOutcome::RetainedError(error.to_string()),
            }
            self.previous_key.set(
                tick.beatmap_checksum,
                tick.mode as u8,
                tick.mods_checksum,
                tick.mp3_length,
            );
        } else if !key_matches || self.needs_rewind {
            if let Some(gradual) = self.gradual.as_mut()
                && gradual.processed_objects() != 0
            {
                gradual.rewind();
            }
            self.needs_rewind = false;
            if !key_matches {
                self.previous_key.set(
                    tick.beatmap_checksum,
                    tick.mode as u8,
                    tick.mods_checksum,
                    tick.mp3_length,
                );
            }
        }

        let gradual = self.gradual.as_mut().expect("gradual initialized above");
        let time_offset = tick.play_time - self.previous_play_time;
        if time_offset <= 0.0 {
            if time_offset == 0.0 {
                return CalculationOutcome::Unchanged;
            }
            if gradual.processed_objects() != 0 {
                gradual.rewind();
            }
        }

        let offset = gradual.skip_to_time(tick.play_time);
        if offset == 0 {
            return CalculationOutcome::Unchanged;
        }
        let current_difficulty = match gradual.create_difficulty_attrs() {
            Ok(attrs) => attrs,
            Err(error) => return CalculationOutcome::RetainedError(error.to_string()),
        };
        let processed = gradual.processed_objects() as u32;
        let current_summary = difficulty_summary(&current_difficulty);

        let mut score = ScoreInput {
            total_score: tick.score,
            is_legacy_score: tick.client == ClientScoring::Stable,
            accuracy: 0.0,
            max_combo: tick.max_combo,
            perfects: tick.statistics.perfect,
            greats: tick.statistics.great,
            goods: tick.statistics.good,
            oks: tick.statistics.ok,
            mehs: tick.statistics.meh,
            misses: tick.statistics.miss,
            slider_end_hits: tick.statistics.slider_tail_hit,
            small_tick_hits: tick.statistics.small_tick_hit,
            small_tick_misses: tick.statistics.small_tick_miss,
            large_tick_hits: tick.statistics.large_tick_hit,
            large_tick_misses: tick.statistics.large_tick_miss,
            large_bonuses: tick.statistics.large_bonus,
            small_bonuses: tick.statistics.small_bonus,
            combo_breaks: tick.statistics.combo_break,
            ignore_hits: tick.statistics.ignore_hit,
            ignore_misses: tick.statistics.ignore_miss,
        };
        let mut live_score_data = match to_score_info(&score) {
            Ok(data) => data,
            Err(error) => return CalculationOutcome::RetainedError(error),
        };
        let map = live.prepared.map();
        let engine = vosu_pp::LiveLazerEngine;
        let current_accuracy =
            match engine.calculate_accuracy_from_attrs(map, &current_difficulty, live_score_data) {
                Ok(accuracy) => accuracy,
                Err(error) => return CalculationOutcome::RetainedError(error.to_string()),
            };
        score.accuracy = current_accuracy;
        live_score_data.accuracy = current_accuracy;

        // Evaluate current performance directly against the retained `PreparedBeatmap`
        // rather than `GradualDifficulty::performance_from_score`, avoiding two full
        // `rosu_pp::Beatmap` clones and a duplicate `create_difficulty_attrs` call per tick.
        let current_config = vosu_pp::DifficultyConfig {
            passed_objects: Some(processed),
            ..live.prepared.config().clone()
        };
        let current = match engine.performance_data_from_attrs(
            map,
            &current_config,
            &current_difficulty,
            live_score_data,
        ) {
            Ok(perf) => performance_attributes(perf),
            Err(error) => return CalculationOutcome::RetainedError(error.to_string()),
        };

        let achievable = max_achievable(
            tick.mode,
            tick.combo,
            score,
            current_summary,
            live.max_score,
            live.full_summary,
        );
        let max_achievable = match self.eval_full_score(live, &achievable) {
            Ok(perf) => perf,
            Err(error) => return CalculationOutcome::RetainedError(error),
        };

        let fc = full_combo(tick.mode, score, current_summary, live.max_score);
        let fc_performance = match self.eval_full_score(live, &fc) {
            Ok(perf) => perf,
            Err(error) => return CalculationOutcome::RetainedError(error),
        };

        self.attributes = ProgressiveAttributes {
            stars: current_summary.stars,
            pp: current.pp,
            max_achieved: self.attributes.max_achieved.max(current.pp),
            max_achievable: max_achievable.pp,
            fc_pp: fc_performance.pp,
            current,
            fc: fc_performance,
        };
        self.previous_play_time = tick.play_time;
        CalculationOutcome::Updated
    }

    fn eval_full_score(
        &mut self,
        live: &PreparedLive,
        score: &ScoreInput,
    ) -> Result<PerformanceAttributes, String> {
        let mut data = to_score_info(score)?;
        let key = FullScoreKey::from_score(&data);
        if let Some((cached_key, cached_perf)) = self.last_full_eval
            && cached_key == key
        {
            return Ok(cached_perf);
        }
        let map = live.prepared.map();
        let full_difficulty = live.prepared.difficulty();
        let engine = vosu_pp::LiveLazerEngine;
        data.accuracy = engine
            .calculate_accuracy_from_attrs(map, full_difficulty, data)
            .map_err(|error| error.to_string())?;
        let perf = engine
            .performance_data_from_attrs_with_context(
                map,
                live.prepared.config(),
                full_difficulty,
                full_difficulty,
                data,
            )
            .map(performance_attributes)
            .map_err(|error| error.to_string())?;
        self.last_full_eval = Some((key, perf));
        Ok(perf)
    }
}

fn difficulty_summary(difficulty: &vosu_pp::DifficultyAttrsData) -> DifficultyAttributes {
    DifficultyAttributes {
        stars: difficulty.stars,
        max_combo: i64::from(difficulty.max_combo),
        n_sliders: i64::from(difficulty.n_sliders),
        n_objects: i64::from(difficulty.n_objects),
        nested_score_per_object: difficulty.nested_score_per_object,
        maximum_legacy_combo_score: difficulty.maximum_legacy_combo_score,
    }
}

fn performance_attributes(value: vosu_pp::PerformanceAttrsData) -> PerformanceAttributes {
    PerformanceAttributes {
        pp: value.pp,
        accuracy: value.accuracy,
        aim: value.aim,
        difficulty: value.pp_difficulty,
        flashlight: value.flashlight,
        speed: value.speed,
        reading: value.reading,
    }
}

fn score_input(score: vosu_pp::ScoreInfoData) -> ScoreInput {
    ScoreInput {
        total_score: score.total_score,
        is_legacy_score: score.is_legacy_score,
        accuracy: score.accuracy,
        max_combo: i64::from(score.max_combo),
        perfects: i64::from(score.perfects),
        greats: i64::from(score.greats),
        goods: i64::from(score.goods),
        oks: i64::from(score.oks),
        mehs: i64::from(score.mehs),
        misses: i64::from(score.misses),
        slider_end_hits: i64::from(score.slider_end_hits),
        small_tick_hits: i64::from(score.small_tick_hits),
        small_tick_misses: i64::from(score.small_tick_misses),
        large_tick_hits: i64::from(score.large_tick_hits),
        large_tick_misses: i64::from(score.large_tick_misses),
        large_bonuses: i64::from(score.large_bonuses),
        small_bonuses: i64::from(score.small_bonuses),
        combo_breaks: i64::from(score.combo_breaks),
        ignore_hits: i64::from(score.ignore_hits),
        ignore_misses: i64::from(score.ignore_misses),
    }
}

fn to_score_info(score: &ScoreInput) -> Result<vosu_pp::ScoreInfoData, String> {
    fn i32_field(name: &'static str, value: i64) -> Result<i32, String> {
        value
            .try_into()
            .map_err(|_| format!("score field `{name}` is outside i32 range: {value}"))
    }
    Ok(vosu_pp::ScoreInfoData {
        total_score: score.total_score,
        is_legacy_score: score.is_legacy_score,
        accuracy: score.accuracy,
        max_combo: i32_field("maxCombo", score.max_combo)?,
        slider_end_hits: i32_field("sliderEndHits", score.slider_end_hits)?,
        combo_breaks: i32_field("comboBreaks", score.combo_breaks)?,
        ignore_hits: i32_field("ignoreHits", score.ignore_hits)?,
        ignore_misses: i32_field("ignoreMisses", score.ignore_misses)?,
        large_bonuses: i32_field("largeBonuses", score.large_bonuses)?,
        small_bonuses: i32_field("smallBonuses", score.small_bonuses)?,
        large_tick_hits: i32_field("largeTickHits", score.large_tick_hits)?,
        large_tick_misses: i32_field("largeTickMisses", score.large_tick_misses)?,
        small_tick_hits: i32_field("smallTickHits", score.small_tick_hits)?,
        small_tick_misses: i32_field("smallTickMisses", score.small_tick_misses)?,
        perfects: i32_field("perfects", score.perfects)?,
        greats: i32_field("greats", score.greats)?,
        goods: i32_field("goods", score.goods)?,
        oks: i32_field("oks", score.oks)?,
        mehs: i32_field("mehs", score.mehs)?,
        misses: i32_field("misses", score.misses)?,
    })
}

fn max_achievable(
    mode: Ruleset,
    combo: i64,
    current: ScoreInput,
    cur_diff: DifficultyAttributes,
    max: ScoreInput,
    full_diff: DifficultyAttributes,
) -> ScoreInput {
    let mut score = populate_max(mode, current, cur_diff, max);
    let remaining_combo = max.max_combo - cur_diff.max_combo;
    score.max_combo = score.max_combo.max(combo + remaining_combo);
    if current.is_legacy_score && mode == Ruleset::Osu {
        let combo_base =
            (cur_diff.max_combo - 1).max(0) as f64 + (max.max_combo - 1).max(0) as f64 - 1.0;
        let adjusted = (combo - 1).max(0) as f64 * 2.0 + remaining_combo as f64 - 1.0;
        let remaining_acc = std_max_acc(full_diff) - std_max_acc(cur_diff);
        let remaining_combo_score = (full_diff.maximum_legacy_combo_score
            - cur_diff.maximum_legacy_combo_score)
            * (adjusted / combo_base);
        score.total_score =
            (score.total_score as f64 + remaining_acc + remaining_combo_score) as i64;
    }
    score
}

fn full_combo(
    mode: Ruleset,
    current: ScoreInput,
    cur_diff: DifficultyAttributes,
    max: ScoreInput,
) -> ScoreInput {
    let mut score = populate_max(mode, current, cur_diff, max);
    score.max_combo = max.max_combo;
    let max_hit = get_max(mode, score) + current.misses + current.combo_breaks;
    set_max(mode, &mut score, max_hit);
    score.combo_breaks = 0;
    score.misses = 0;
    score.large_tick_hits = max.large_tick_hits;
    score.large_tick_misses = 0;
    score.slider_end_hits = max.slider_end_hits;
    score
}

fn populate_max(
    mode: Ruleset,
    current: ScoreInput,
    cur_diff: DifficultyAttributes,
    max: ScoreInput,
) -> ScoreInput {
    let mut score = current;
    score.large_tick_hits = max.large_tick_hits - current.large_tick_misses;
    score.slider_end_hits = max.slider_end_hits - (cur_diff.n_sliders - current.slider_end_hits);
    score.small_tick_hits = max.small_tick_hits - current.small_tick_misses;
    set_max(
        mode,
        &mut score,
        get_max(mode, max) - current.goods - current.oks - current.mehs - current.misses,
    );
    score
}

fn set_max(mode: Ruleset, score: &mut ScoreInput, count: i64) {
    if mode == Ruleset::Mania {
        score.perfects = count;
    } else {
        score.greats = count;
    }
}

fn get_max(mode: Ruleset, score: ScoreInput) -> i64 {
    if mode == Ruleset::Mania {
        score.perfects
    } else {
        score.greats
    }
}

fn std_max_acc(diff: DifficultyAttributes) -> f64 {
    diff.n_objects as f64 * (300.0 + diff.nested_score_per_object)
}

#[cfg(test)]
#[path = "../../../../benches/support/calculation_chart.rs"]
mod calculation_chart;

#[cfg(test)]
#[path = "progressive_tests.rs"]
mod corpus_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use vosu_osu_calc::beatmap::{
        BeatmapEngine, EngineRequest, Ruleset as BeatmapRuleset, ScoringMode,
    };
    use vosu_osu_calc::live_beatmap::LiveBeatmapEngine;
    use vosu_osu_calc::progressive::{
        GameplayCacheKey, GameplayCalculator, GameplayFrame, LiveGradualProgression,
        LiveProgressiveBeatmap,
    };

    const MAP: &str = r#"osu file format v14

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
64,64,1000,1,0,0:0:0:0:
320,64,1200,1,0,0:0:0:0:
64,320,1400,1,0,0:0:0:0:
320,320,1600,1,0,0:0:0:0:
192,192,1800,1,0,0:0:0:0:
"#;

    pub(super) fn assert_attrs_bitwise_eq(a: &ProgressiveAttributes, b: &ProgressiveAttributes) {
        assert_eq!(a.stars.to_bits(), b.stars.to_bits());
        assert_eq!(a.pp.to_bits(), b.pp.to_bits());
        assert_eq!(a.max_achieved.to_bits(), b.max_achieved.to_bits());
        assert_eq!(a.max_achievable.to_bits(), b.max_achievable.to_bits());
        assert_eq!(a.fc_pp.to_bits(), b.fc_pp.to_bits());
        for (l, r) in [(a.current, b.current), (a.fc, b.fc)] {
            assert_eq!(l.pp.to_bits(), r.pp.to_bits());
            assert_eq!(l.accuracy.to_bits(), r.accuracy.to_bits());
            assert_eq!(l.aim.to_bits(), r.aim.to_bits());
            assert_eq!(l.difficulty.to_bits(), r.difficulty.to_bits());
            assert_eq!(l.flashlight.to_bits(), r.flashlight.to_bits());
            assert_eq!(l.speed.to_bits(), r.speed.to_bits());
            assert_eq!(l.reading.to_bits(), r.reading.to_bits());
        }
    }

    #[test]
    fn live_gameplay_state_matches_reference_calculator_bitwise_across_modes_and_rewinds() {
        for (bm_mode, mode) in [
            (BeatmapRuleset::Osu, Ruleset::Osu),
            (BeatmapRuleset::Taiko, Ruleset::Taiko),
            (BeatmapRuleset::Catch, Ruleset::Catch),
            (BeatmapRuleset::Mania, Ruleset::Mania),
        ] {
            for (scoring, client) in [
                (ScoringMode::Stable, ClientScoring::Stable),
                (ScoringMode::Lazer, ClientScoring::Lazer),
            ] {
                let output = LiveBeatmapEngine
                    .calculate(EngineRequest {
                        content: MAP,
                        original_mode: BeatmapRuleset::Osu,
                        effective_mode: bm_mode,
                        mods: &[],
                        clock_rate: 1.0,
                        scoring_mode: scoring,
                    })
                    .unwrap();
                let prepared = Arc::clone(output.live_prepared.as_ref().unwrap());
                let ref_map = LiveProgressiveBeatmap::from_prepared(Arc::clone(&prepared));
                let live = PreparedLive::new(prepared);
                let mut ref_calc: GameplayCalculator<LiveGradualProgression> =
                    GameplayCalculator::default();
                let mut fast = LiveGameplayState::default();

                let ticks = [
                    (1050.0, 1000, 1, 1, 1, 0, 0),
                    (1250.0, 2500, 2, 2, 2, 0, 0),
                    (1450.0, 3100, 0, 2, 2, 0, 1),
                    (1650.0, 4200, 1, 2, 3, 1, 1),
                    // Same timestamp -> Unchanged
                    (1650.0, 4200, 1, 2, 3, 1, 1),
                    // Rewind -> rewinds gradual in place
                    (1250.0, 2400, 2, 2, 2, 0, 0),
                    (1850.0, 6000, 4, 4, 4, 1, 0),
                ];
                let key = GameplayCacheKey {
                    beatmap_checksum: "chk".into(),
                    mode: mode as u8,
                    mods_checksum: "".into(),
                    mp3_length: 2000.0,
                };
                for (play_time, score, combo, max_combo, great, ok, miss) in ticks {
                    let stats = HitStatistics {
                        great,
                        ok,
                        miss,
                        ..HitStatistics::default()
                    };
                    let ref_out = ref_calc.update(
                        Some(&ref_map),
                        GameplayFrame {
                            gate: GameplayGate::Active,
                            reset_fc_pp: 0.0,
                            key: &key,
                            play_time,
                            mode,
                            client,
                            score,
                            combo,
                            max_combo,
                            statistics: stats,
                        },
                    );
                    let fast_out = fast.update(
                        &live,
                        GameplayTick {
                            gate: GameplayGate::Active,
                            reset_fc_pp: 0.0,
                            beatmap_checksum: "chk",
                            mods_checksum: "",
                            mp3_length: 2000.0,
                            play_time,
                            mode,
                            client,
                            score,
                            combo,
                            max_combo,
                            statistics: stats,
                        },
                    );
                    assert_eq!(fast_out, ref_out, "mode={mode:?} client={client:?}");
                    assert_attrs_bitwise_eq(fast.attributes(), ref_calc.attributes());
                }
            }
        }
    }
}

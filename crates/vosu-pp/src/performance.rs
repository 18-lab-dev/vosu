use rosu_pp::{
    Difficulty, Performance,
    any::{DifficultyAttributes, PerformanceAttributes, ScoreState},
};

use crate::{
    DifficultyAttrsData, DifficultyConfig, Error, HitResult, LiveLazerEngine, LiveScoreState,
    ParsedBeatmap, PerformanceAttrsData, Ruleset, ScoreInfoData, checked, configured,
    fast_core::GradualCore, hit_window,
};

#[derive(Debug, Clone, Copy)]
pub(crate) enum PlayablePerformanceContext {
    Osu {
        ar: f64,
        hp: f64,
        great_hit_window: Option<f64>,
        ok_hit_window: Option<f64>,
        meh_hit_window: Option<f64>,
    },
    Taiko {
        great_hit_window: Option<f64>,
        ok_hit_window: Option<f64>,
    },
    Catch {
        preempt: Option<f64>,
        hd: bool,
        fl: bool,
        nf: bool,
    },
    Mania,
}

impl PlayablePerformanceContext {
    pub(crate) fn new(
        state: &crate::beatmap::PerformanceState<'_>,
        playable: &rosu_pp::Beatmap,
        difficulty: &rosu_pp::Difficulty,
        config: &DifficultyConfig,
    ) -> Self {
        match state.mode {
            Ruleset::Osu => {
                let adjusted = playable.attributes().difficulty(difficulty).build();
                let windows = adjusted.hit_windows();
                Self::Osu {
                    ar: adjusted.apply_clock_rate().ar,
                    hp: f64::from(adjusted.hp()),
                    great_hit_window: windows.od_great,
                    ok_hit_window: windows.od_ok,
                    meh_hit_window: windows.od_meh,
                }
            }
            Ruleset::Taiko => {
                let adjusted = playable.attributes().difficulty(difficulty).build();
                let windows = adjusted.hit_windows();
                let (orig_great, orig_ok) = original_taiko_hit_windows(state, config);
                Self::Taiko {
                    great_hit_window: orig_great.or(windows.od_great),
                    ok_hit_window: orig_ok.or(windows.od_ok),
                }
            }
            Ruleset::Catch => {
                let adjusted = playable.attributes().difficulty(difficulty).build();
                let windows = adjusted.hit_windows();
                let mods = difficulty.clone().inspect().mods;
                Self::Catch {
                    preempt: windows.ar,
                    hd: mods.hd(),
                    fl: mods.fl(),
                    nf: mods.nf(),
                }
            }
            Ruleset::Mania => Self::Mania,
        }
    }

    pub(crate) fn apply(&self, attrs: &mut DifficultyAttributes) {
        match (*self, attrs) {
            (
                Self::Osu {
                    ar,
                    hp,
                    great_hit_window,
                    ok_hit_window,
                    meh_hit_window,
                },
                DifficultyAttributes::Osu(attrs),
            ) => {
                attrs.ar = ar;
                attrs.hp = hp;
                attrs.great_hit_window = great_hit_window.unwrap_or(attrs.great_hit_window);
                attrs.ok_hit_window = ok_hit_window.unwrap_or(attrs.ok_hit_window);
                attrs.meh_hit_window = meh_hit_window.unwrap_or(attrs.meh_hit_window);
            }
            (
                Self::Taiko {
                    great_hit_window,
                    ok_hit_window,
                },
                DifficultyAttributes::Taiko(attrs),
            ) => {
                attrs.great_hit_window = great_hit_window.unwrap_or(attrs.great_hit_window);
                attrs.ok_hit_window = ok_hit_window.unwrap_or(attrs.ok_hit_window);
            }
            (Self::Catch { preempt, .. }, DifficultyAttributes::Catch(attrs)) => {
                attrs.preempt = preempt.unwrap_or(attrs.preempt);
            }
            _ => {}
        }
    }
}

pub(crate) fn calculate_performance_attrs_fast(
    mode: Ruleset,
    context: &PlayablePerformanceContext,
    difficulty: rosu_pp::Difficulty,
    mut attrs: DifficultyAttributes,
    score: ScoreInfoData,
) -> Result<PerformanceAttributes, Error> {
    context.apply(&mut attrs);
    calculate_performance_attrs(mode, difficulty, attrs, score)
}

fn calculate_performance_attrs(
    mode: Ruleset,
    difficulty: Difficulty,
    attrs: DifficultyAttributes,
    score: ScoreInfoData,
) -> Result<PerformanceAttributes, Error> {
    let mut performance = Performance::new(attrs).difficulty(difficulty);
    performance = performance.state(score_state(mode, score)?);
    if mode == Ruleset::Osu {
        performance = match performance {
            Performance::Osu(osu) => Performance::Osu(osu.score_accuracy(score.accuracy)),
            _ => unreachable!("ruleset and performance mode differ"),
        };
    }
    if score.is_legacy_score {
        performance = performance.legacy_total_score(score.total_score);
    }
    Ok(performance.calculate())
}

pub(crate) fn calculate_performance_data_fast(
    mode: Ruleset,
    context: &PlayablePerformanceContext,
    difficulty: rosu_pp::Difficulty,
    mut attrs: DifficultyAttributes,
    score: ScoreInfoData,
) -> Result<PerformanceAttrsData, Error> {
    context.apply(&mut attrs);
    if let (
        PlayablePerformanceContext::Catch { hd, fl, nf, .. },
        DifficultyAttributes::Catch(attrs),
    ) = (*context, &attrs)
    {
        return Ok(catch_performance_data_flags(attrs, hd, fl, nf, score));
    }
    calculate_performance_attrs(mode, difficulty, attrs, score).map(Into::into)
}

impl LiveLazerEngine {
    pub fn performance(
        &self,
        map: &ParsedBeatmap,
        config: &DifficultyConfig,
        state: LiveScoreState,
    ) -> Result<PerformanceAttributes, Error> {
        self.performance_inner(map, config, None, ScoreInfoData::from(state))
    }

    pub fn performance_data(
        &self,
        map: &ParsedBeatmap,
        config: &DifficultyConfig,
        score: ScoreInfoData,
    ) -> Result<PerformanceAttrsData, Error> {
        self.performance_data_inner(map, config, None, score, true)
    }

    pub fn performance_data_from_attrs(
        &self,
        map: &ParsedBeatmap,
        config: &DifficultyConfig,
        attrs: &DifficultyAttrsData,
        score: ScoreInfoData,
    ) -> Result<PerformanceAttrsData, Error> {
        self.performance_data_inner(map, config, Some(attrs.inner_for(map.mode())?), score, true)
    }

    pub fn performance_data_from_attrs_with_context(
        &self,
        map: &ParsedBeatmap,
        config: &DifficultyConfig,
        attrs: &DifficultyAttrsData,
        full_attrs: &DifficultyAttrsData,
        score: ScoreInfoData,
    ) -> Result<PerformanceAttrsData, Error> {
        // Validate both retained layers before calculation so a context from
        // another ruleset cannot silently influence a valid retained result.
        full_attrs.inner_ref(map.mode())?;
        let attrs = attrs.inner_for(map.mode())?;
        if let Some(difficulty) = full_attrs.context.clone() {
            let mut attrs = attrs;
            apply_original_taiko_hit_windows(&mut attrs, &map.state.performance_state(), config);
            return finish_performance_data(map.mode(), difficulty, attrs, score);
        }
        self.performance_data_inner(map, config, Some(attrs), score, false)
    }

    fn performance_data_inner(
        &self,
        map: &ParsedBeatmap,
        config: &DifficultyConfig,
        attrs: Option<DifficultyAttributes>,
        score: ScoreInfoData,
        apply_playable_context: bool,
    ) -> Result<PerformanceAttrsData, Error> {
        let (state, difficulty, playable) = configured(map, config)?;
        let attrs = prepare_attrs(
            &state,
            &difficulty,
            &playable,
            config,
            attrs,
            apply_playable_context,
        )?;
        finish_performance_data(state.mode, difficulty, attrs, score)
    }

    pub(crate) fn performance_inner(
        &self,
        map: &ParsedBeatmap,
        config: &DifficultyConfig,
        attrs: Option<DifficultyAttributes>,
        score: ScoreInfoData,
    ) -> Result<PerformanceAttributes, Error> {
        let (state, difficulty, playable) = configured(map, config)?;
        let attrs = prepare_attrs(&state, &difficulty, &playable, config, attrs, true)?;
        calculate_performance_attrs(state.mode, difficulty, attrs, score)
    }
}

fn prepare_attrs(
    state: &crate::PerformanceState<'_>,
    difficulty: &Difficulty,
    playable: &rosu_pp::Beatmap,
    config: &DifficultyConfig,
    attrs: Option<DifficultyAttributes>,
    apply_playable_context: bool,
) -> Result<DifficultyAttributes, Error> {
    let mut attrs = match attrs {
        Some(mut attrs) => {
            if apply_playable_context {
                apply_playable_performance_context(&mut attrs, playable, difficulty);
            }
            attrs
        }
        None => GradualCore::completed(difficulty, playable, config.passed_objects)
            .attributes()
            .ok_or(Error::DifficultyUnavailable)?,
    };
    apply_original_taiko_hit_windows(&mut attrs, state, config);
    Ok(attrs)
}

fn finish_performance_data(
    mode: Ruleset,
    difficulty: Difficulty,
    attrs: DifficultyAttributes,
    score: ScoreInfoData,
) -> Result<PerformanceAttrsData, Error> {
    if let DifficultyAttributes::Catch(attrs) = &attrs {
        let mods = difficulty.inspect().mods;
        return Ok(catch_performance_data(attrs, &mods, score));
    }
    calculate_performance_attrs(mode, difficulty, attrs, score).map(Into::into)
}

fn apply_playable_performance_context(
    attrs: &mut DifficultyAttributes,
    map: &rosu_pp::Beatmap,
    difficulty: &rosu_pp::Difficulty,
) {
    if matches!(attrs, DifficultyAttributes::Mania(_)) {
        return;
    }
    let adjusted = map.attributes().difficulty(difficulty).build();
    let windows = adjusted.hit_windows();
    match attrs {
        DifficultyAttributes::Osu(attrs) => {
            attrs.ar = adjusted.apply_clock_rate().ar;
            attrs.hp = f64::from(adjusted.hp());
            attrs.great_hit_window = windows.od_great.unwrap_or(attrs.great_hit_window);
            attrs.ok_hit_window = windows.od_ok.unwrap_or(attrs.ok_hit_window);
            attrs.meh_hit_window = windows.od_meh.unwrap_or(attrs.meh_hit_window);
        }
        DifficultyAttributes::Taiko(attrs) => {
            attrs.great_hit_window = windows.od_great.unwrap_or(attrs.great_hit_window);
            attrs.ok_hit_window = windows.od_ok.unwrap_or(attrs.ok_hit_window);
        }
        DifficultyAttributes::Catch(attrs) => {
            attrs.preempt = windows.ar.unwrap_or(attrs.preempt);
        }

        DifficultyAttributes::Mania(_) => {}
    }
}
fn catch_performance_data(
    attrs: &rosu_pp::catch::CatchDifficultyAttributes,
    mods: &rosu_pp::GameMods,
    score: ScoreInfoData,
) -> PerformanceAttrsData {
    catch_performance_data_flags(attrs, mods.hd(), mods.fl(), mods.nf(), score)
}

fn catch_performance_data_flags(
    attrs: &rosu_pp::catch::CatchDifficultyAttributes,
    hd: bool,
    fl: bool,
    nf: bool,
    score: ScoreInfoData,
) -> PerformanceAttrsData {
    let misses = score.misses.wrapping_add(score.large_tick_misses);
    let combo_hits = score
        .greats
        .wrapping_add(score.large_tick_hits)
        .wrapping_add(misses);
    let combo_hits = f64::from(combo_hits);
    let mut pp = (5.0 * (attrs.stars / 0.0049).max(1.0) - 4.0).powf(2.0) / 100_000.0;
    let mut length_bonus = 0.95 + 0.3 * (combo_hits / 2500.0).min(1.0);

    if combo_hits > 2500.0 {
        length_bonus += (combo_hits / 2500.0).log10() * 0.475;
    }

    pp *= length_bonus;
    pp *= 0.97_f64.powf(f64::from(misses));

    if attrs.max_combo() > 0 {
        pp *= (f64::from(score.max_combo).powf(0.35) / f64::from(attrs.max_combo()).powf(0.35))
            .min(1.0);
    }

    let ar = if attrs.preempt > 1200.0 {
        -(attrs.preempt - 1800.0) / 120.0
    } else {
        -(attrs.preempt - 1200.0) / 150.0 + 5.0
    };
    let mut ar_factor = 1.0;

    if ar > 9.0 {
        ar_factor += 0.1 * (ar - 9.0);

        if ar > 10.0 {
            ar_factor += 0.1 * (ar - 10.0);
        }
    } else if ar < 8.0 {
        ar_factor += 0.025 * (8.0 - ar);
    }

    pp *= ar_factor;

    if hd {
        pp *= if ar <= 10.0 {
            1.05 + 0.075 * (10.0 - ar)
        } else {
            1.01 + 0.04 * (11.0 - ar.min(11.0))
        };
    }

    if fl {
        pp *= 1.35 * length_bonus;
    }

    let successful = score
        .greats
        .wrapping_add(score.large_tick_hits)
        .wrapping_add(score.small_tick_hits);
    let total = successful.wrapping_add(misses.wrapping_add(score.small_tick_misses));
    let accuracy = if total == 0 {
        0.0
    } else {
        (f64::from(successful) / f64::from(total)).clamp(0.0, 1.0)
    };
    pp *= accuracy.powf(5.5);

    if nf {
        pp *= (1.0 - 0.02 * f64::from(misses)).max(0.9);
    }

    PerformanceAttrsData {
        pp,
        ..PerformanceAttrsData::default()
    }
}

fn original_taiko_hit_windows(
    state: &crate::beatmap::PerformanceState<'_>,
    config: &DifficultyConfig,
) -> (Option<f64>, Option<f64>) {
    // Only OD is consumed; taiko object/sound transformations cannot change it.
    // Keep the existing ordered mod arithmetic without cloning discarded arrays.
    let base_od = config
        .od
        .map_or(state.original.od, |od| od.clamp(0.0, 10.0));
    let od = f64::from(crate::beatmap::apply_taiko_od_mods(
        base_od,
        &state.taiko_mods,
    ));
    let rate = config
        .clock_rate
        .unwrap_or_else(|| crate::beatmap::clock_rate_for_mods(&state.taiko_mods));

    let great = hit_window(Ruleset::Taiko, od, HitResult::Great)
        .ok()
        .flatten()
        .map(|window| window / rate);
    let ok = hit_window(Ruleset::Taiko, od, HitResult::Ok)
        .ok()
        .flatten()
        .map(|window| window / rate);
    (great, ok)
}

fn apply_original_taiko_hit_windows(
    attrs: &mut DifficultyAttributes,
    state: &crate::beatmap::PerformanceState<'_>,
    config: &DifficultyConfig,
) {
    let DifficultyAttributes::Taiko(attrs) = attrs else {
        return;
    };

    let (great, ok) = original_taiko_hit_windows(state, config);
    if let Some(window) = great {
        attrs.great_hit_window = window;
    }
    if let Some(window) = ok {
        attrs.ok_hit_window = window;
    }
}

pub(crate) fn score_state(mode: Ruleset, score: ScoreInfoData) -> Result<ScoreState, Error> {
    let zero = |v: i32| v.max(0) as u32;
    match mode {
        Ruleset::Osu => Ok(ScoreState {
            max_combo: checked("maxCombo", score.max_combo)?,
            osu_large_tick_hits: checked("largeTickHits", score.large_tick_hits)?,
            osu_large_tick_misses: checked("largeTickMisses", score.large_tick_misses)?,
            osu_small_tick_hits: zero(score.small_tick_hits),
            slider_end_hits: checked("sliderEndHits", score.slider_end_hits)?,
            n_geki: 0,
            n_katu: 0,
            n300: zero(score.greats),
            n100: zero(score.oks),
            n50: zero(score.mehs),
            misses: zero(score.misses),
            legacy_total_score: None,
        }),
        Ruleset::Taiko => Ok(ScoreState {
            max_combo: zero(score.max_combo),
            osu_large_tick_hits: 0,
            osu_large_tick_misses: 0,
            osu_small_tick_hits: 0,
            slider_end_hits: 0,
            n_geki: 0,
            n_katu: 0,
            n300: zero(score.greats),
            n100: zero(score.oks),
            n50: zero(score.mehs),
            misses: zero(score.misses),
            legacy_total_score: None,
        }),
        Ruleset::Catch => Ok(ScoreState {
            max_combo: zero(score.max_combo),
            osu_large_tick_hits: 0,
            osu_large_tick_misses: 0,
            osu_small_tick_hits: 0,
            slider_end_hits: 0,
            n_geki: 0,
            n_katu: zero(score.small_tick_misses),
            n300: zero(score.greats),
            n100: zero(score.large_tick_hits),
            n50: zero(score.small_tick_hits),
            misses: zero(score.misses + score.large_tick_misses),
            legacy_total_score: None,
        }),
        Ruleset::Mania => Ok(ScoreState {
            max_combo: 0,
            osu_large_tick_hits: 0,
            osu_large_tick_misses: 0,
            osu_small_tick_hits: 0,
            slider_end_hits: 0,
            n_geki: zero(score.perfects),
            n_katu: zero(score.goods),
            n300: zero(score.greats),
            n100: zero(score.oks),
            n50: zero(score.mehs),
            misses: zero(score.misses),
            legacy_total_score: None,
        }),
    }
}

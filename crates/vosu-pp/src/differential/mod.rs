mod bits;
mod osu;
mod windows;

#[path = "../../../../benches/support/calculation_chart.rs"]
mod chart;

pub(crate) use bits::CompareBits;
use rosu_mods::{GameMod, GameMods, generated_mods::*};
use rosu_pp::{Beatmap, Difficulty, GradualDifficulty, Performance};

use crate::{
    DifficultyConfig, LiveLazerEngine, ModValue, ParsedBeatmap, Ruleset, ScoreInfoData,
    ScoreTotals, StructuredMod, configured_difficulty, fast_core::GradualCore, game_mods,
    performance::score_state, simulate_score,
};

macro_rules! oracle_map {
    ($name:literal) => {
        include_bytes!(concat!(
            "../../../../tools/oracle/inputs/osu-97e94bab/",
            $name,
            ".osu"
        ))
    };
}

pub(super) const REAL_MAPS: [&[u8]; 4] = [
    oracle_map!("osu-diffcalc-test"),
    oracle_map!("taiko-diffcalc-test"),
    oracle_map!("catch-diffcalc-test"),
    oracle_map!("mania-diffcalc-test"),
];

fn typed(mods: impl IntoIterator<Item = GameMod>) -> Difficulty {
    Difficulty::new().mods(mods.into_iter().collect::<GameMods>())
}

fn osu_mod(acronym: &str, settings: &[(&str, f64)]) -> StructuredMod {
    StructuredMod {
        acronym: acronym.into(),
        settings: settings
            .iter()
            .map(|&(key, value)| (key.into(), ModValue::Number(value)))
            .collect(),
    }
}

fn check_core(map: &Beatmap, difficulty: Difficulty, label: &str) {
    check_core_with_batches(map, difficulty, label, |len| [len / 2]);
}

fn check_core_with_batches<B: IntoIterator<Item = usize>>(
    map: &Beatmap,
    difficulty: Difficulty,
    label: &str,
    batches: impl FnOnce(usize) -> B,
) {
    let mut reference = GradualDifficulty::new(difficulty.clone(), map);
    let mut actual = GradualCore::new(difficulty.clone(), map, true);
    actual
        .object_end_times()
        .compare_bits(reference.object_end_times(), label);
    for index in 0..reference.object_end_times().len() {
        let context = format!("{label} source prefix {}", index + 1);
        assert!(reference.advance(), "reference {context}");
        assert!(actual.advance(), "fast {context}");
        actual
            .attributes()
            .compare_bits(&reference.attributes(), &context);
    }
    assert!(!actual.advance(), "{label}: iteration must end");
    actual
        .current_strains()
        .compare_bits(&reference.current_strains(), label);

    // Rewind to a genuinely shorter prefix, then run to completion again. This
    // also catches stale counters, section peaks, caches, and evaluator state.
    actual.reset(&difficulty, map);
    let mut replay = GradualDifficulty::new(difficulty.clone(), map);
    let len = replay.object_end_times().len();
    let prefix = len / 2;
    for (index, size) in batches(len).into_iter().enumerate() {
        actual.skip_batch(size);
        replay.skip_batch(size);
        let context = format!("{label} rewind batch {}", index + 1);
        actual
            .attributes()
            .compare_bits(&replay.attributes(), &context);
        actual
            .current_strains()
            .compare_bits(&replay.current_strains(), &context);
    }
    actual.skip_batch_to_end();
    // An overlapping slider may end after the last object in a batch, so
    // compare identical batch operations rather than single-object steps.
    replay.skip_batch_to_end();
    actual
        .attributes()
        .compare_bits(&replay.attributes(), &format!("{label} replay"));
    actual.into_strains().compare_bits(
        &replay.current_strains(),
        &format!("{label} replay strains"),
    );

    for prefix in [0, 1, prefix, reference.object_end_times().len()] {
        let diff = difficulty.clone().passed_objects(prefix as u32);
        let mut reference = GradualDifficulty::new(diff.clone(), map);
        let mut actual = GradualCore::new(diff, map, true);
        reference.skip_batch(prefix.min(reference.object_end_times().len()));
        actual.finish(Some(prefix as u32));
        actual.attributes().compare_bits(
            &reference.attributes(),
            &format!("{label} passed_objects={prefix}"),
        );
    }
}

fn check_benchmark_corpus(mode: u8) {
    let manifest: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../benches/fixtures/calculation/MANIFEST.json"
    ))
    .unwrap();
    for input in manifest["inputs"].as_array().unwrap() {
        let seed = u32::try_from(input["seed"].as_u64().unwrap()).unwrap();
        let raw = chart::generate(mode, seed);
        let original = Beatmap::from_bytes(raw.as_bytes()).unwrap();
        let parsed = LiveLazerEngine.parse_str(&raw).unwrap();
        let map = parsed.state.playable.as_ref();
        assert_eq!(map, &original, "benchmark decoder seed={seed} mode={mode}");
        assert_eq!(map.hit_objects.len(), chart::OBJECTS);
        let difficulty = Difficulty::new();
        let label = format!("benchmark seed={seed} mode={mode}");
        check_core(map, difficulty.clone(), &label);
        let mut fast = GradualCore::new(difficulty.clone(), map, false);
        fast.finish(None);
        fast.attributes()
            .unwrap()
            .compare_bits(&difficulty.calculate(map), &label);
        fast.into_strains()
            .compare_bits(&difficulty.strains_csharp_compat(map), &label);
    }
}

#[test]
fn real_size_benchmark_osu_matches_pinned_oracle() {
    check_benchmark_corpus(0);
}

#[test]
fn real_size_benchmark_taiko_matches_pinned_oracle() {
    check_benchmark_corpus(1);
}

#[test]
fn real_size_benchmark_catch_matches_pinned_oracle() {
    check_benchmark_corpus(2);
}

#[test]
fn real_size_benchmark_mania_matches_pinned_oracle() {
    check_benchmark_corpus(3);
}

#[test]
fn native_and_converted_maps_match_pinned_oracle_with_lazer_mods() {
    let osu = Beatmap::from_bytes(REAL_MAPS[0]).unwrap();
    let flashlight = || GameMod::new("FL", rosu_mods::GameMode::Osu);
    for (index, difficulty) in [
        Difficulty::new().mods(
            game_mods(
                Ruleset::Osu,
                &[osu_mod(
                    "DA",
                    &[
                        ("circle_size", 5.4),
                        ("approach_rate", 8.8),
                        ("overall_difficulty", 7.3),
                    ],
                )],
            )
            .unwrap(),
        ),
        typed([GameMod::MirrorOsu(MirrorOsu { reflection: None })]),
        typed([GameMod::MirrorOsu(MirrorOsu {
            reflection: Some("1".into()),
        })]),
        typed([GameMod::MirrorOsu(MirrorOsu {
            reflection: Some("2".into()),
        })]),
        typed([
            flashlight(),
            GameMod::MagnetisedOsu(MagnetisedOsu {
                attraction_strength: Some(0.55),
            }),
        ]),
        typed([
            flashlight(),
            GameMod::DeflateOsu(DeflateOsu {
                start_scale: Some(1.55),
            }),
        ]),
        typed([flashlight(), GameMod::HiddenOsu(HiddenOsu::default())]),
        typed([
            flashlight(),
            GameMod::HiddenOsu(HiddenOsu {
                only_fade_approach_circles: Some(true),
            }),
        ]),
        typed([
            GameMod::HiddenOsu(HiddenOsu {
                only_fade_approach_circles: Some(true),
            }),
            GameMod::FreezeFrameOsu(FreezeFrameOsu {}),
        ]),
        typed([
            GameMod::TouchDeviceOsu(TouchDeviceOsu {}),
            GameMod::RelaxOsu(RelaxOsu {}),
        ]),
        Difficulty::new().mods(
            game_mods(
                Ruleset::Osu,
                &[
                    osu_mod("AP", &[]),
                    osu_mod("FL", &[("size_multiplier", 0.85)]),
                ],
            )
            .unwrap(),
        ),
        typed([GameMod::DoubleTimeOsu(DoubleTimeOsu {
            speed_change: Some(1.37),
            ..Default::default()
        })]),
        Difficulty::new().clock_rate(0.5).lazer(false),
        Difficulty::new().clock_rate(0.85),
        Difficulty::new().clock_rate(1.125),
        Difficulty::new().clock_rate(2.0),
    ]
    .into_iter()
    .enumerate()
    {
        check_core(&osu, difficulty, &format!("native osu mod case {index}"));
    }

    let engine = LiveLazerEngine;
    let source = engine.parse(REAL_MAPS[0]).unwrap();
    for (fixture, mode, configs) in [
        (
            REAL_MAPS[1],
            Ruleset::Taiko,
            vec![
                typed([GameMod::DifficultyAdjustTaiko(DifficultyAdjustTaiko {
                    scroll_speed: Some(1.3),
                    ..Default::default()
                })]),
                typed([GameMod::RelaxTaiko(RelaxTaiko {})]),
            ],
        ),
        (
            REAL_MAPS[2],
            Ruleset::Catch,
            vec![
                typed([
                    GameMod::DifficultyAdjustCatch(DifficultyAdjustCatch {
                        circle_size: Some(4.5),
                        hard_rock_offsets: Some(true),
                        ..Default::default()
                    }),
                    GameMod::MirrorCatch(MirrorCatch {}),
                ]),
                typed([GameMod::HardRockCatch(HardRockCatch {})]),
                typed([GameMod::MirrorOsu(MirrorOsu {
                    reflection: Some("2".into()),
                })]),
            ],
        ),
        (
            REAL_MAPS[3],
            Ruleset::Mania,
            vec![
                typed([GameMod::HalfTimeMania(HalfTimeMania {
                    speed_change: Some(0.65),
                    ..Default::default()
                })]),
                Difficulty::new().clock_rate(2.0),
            ],
        ),
    ] {
        let native = Beatmap::from_bytes(fixture).unwrap();
        let converted = engine.convert(&source, mode).unwrap();
        for (index, config) in configs.into_iter().enumerate() {
            check_core(
                &native,
                config.clone(),
                &format!("native {mode:?} mod case {index}"),
            );
            check_core(
                &converted.state.playable,
                config,
                &format!("converted {mode:?} mod case {index}"),
            );
        }
    }
}

fn oracle_performance(
    map: &ParsedBeatmap,
    config: &DifficultyConfig,
    score: ScoreInfoData,
) -> rosu_pp::any::PerformanceAttributes {
    let (difficulty, playable) = configured_difficulty(map, config).unwrap();
    let mut reference = GradualDifficulty::new(difficulty.clone(), &playable);
    if let Some(passed) = config.passed_objects {
        reference.skip_batch((passed as usize).min(reference.object_end_times().len()));
    } else {
        reference.skip_batch_to_end();
    }
    oracle_score(map, difficulty, reference.attributes().unwrap(), score)
}

fn oracle_score(
    map: &ParsedBeatmap,
    difficulty: Difficulty,
    mut attrs: rosu_pp::any::DifficultyAttributes,
    score: ScoreInfoData,
) -> rosu_pp::any::PerformanceAttributes {
    if let rosu_pp::any::DifficultyAttributes::Taiko(attrs) = &mut attrs {
        // The facade's original-OD timing contract also covers osu-to-taiko
        // conversions. The original map's own ruleset builder would not.
        let od = f64::from(map.state.original.od);
        let rate = difficulty
            .clone()
            .inspect()
            .clock_rate
            .unwrap_or_else(|| map.state.game_mods.clock_rate());
        attrs.great_hit_window = crate::hit_window(Ruleset::Taiko, od, crate::HitResult::Great)
            .unwrap()
            .unwrap()
            / rate;
        attrs.ok_hit_window = crate::hit_window(Ruleset::Taiko, od, crate::HitResult::Ok)
            .unwrap()
            .unwrap()
            / rate;
    }
    let performance = Performance::new(attrs)
        .difficulty(difficulty)
        .state(score_state(map.mode(), score).unwrap());
    match performance {
        Performance::Osu(performance) => rosu_pp::any::PerformanceAttributes::Osu(
            performance
                .score_accuracy(score.accuracy)
                .calculate()
                .unwrap(),
        ),
        performance => performance.calculate(),
    }
}

#[test]
fn performance_matches_the_pinned_oracle_at_each_source_prefix() {
    let engine = LiveLazerEngine;
    let config = DifficultyConfig {
        clock_rate: Some(1.37),
        ..Default::default()
    };
    for fixture in [
        oracle_map!("osu-branches/sliders").as_slice(),
        oracle_map!("taiko-branches/nonhit-left"),
        oracle_map!("catch/slider"),
        oracle_map!("mania-branches/hold-nested"),
    ] {
        let map = engine.parse(fixture).unwrap();
        let (difficulty, playable) = configured_difficulty(&map, &config).unwrap();
        let mut reference = GradualDifficulty::new(difficulty.clone(), &playable);
        let mut gradual = engine.gradual_difficulty(&map, &config).unwrap();
        for prefix in 1..=map.object_count() {
            assert!(reference.advance());
            assert!(gradual.advance());
            let attrs = reference.attributes();
            gradual
                .current()
                .cloned()
                .compare_bits(&attrs, "performance source prefix");
            let Some(attrs) = attrs else { continue };
            let score =
                simulate_score(map.mode(), ScoreTotals::from_difficulty(&attrs), 1.0, false)
                    .unwrap();
            let expected = oracle_score(
                &map,
                difficulty.clone().passed_objects(prefix),
                attrs,
                score,
            );
            gradual
                .performance(score.try_into().unwrap())
                .unwrap()
                .compare_bits(
                    &expected,
                    &format!("{:?} performance prefix {prefix}", map.mode()),
                );
        }
        assert!(!reference.advance());
        assert!(!gradual.advance());
    }
}

#[test]
fn full_retained_and_progressive_performance_agree_with_oracle() {
    let engine = LiveLazerEngine;
    let source = engine.parse(REAL_MAPS[0]).unwrap();
    for fixture in REAL_MAPS {
        let native = engine.parse(fixture).unwrap();
        let mode = native.mode();
        let converted = engine.convert(&source, mode).unwrap();
        for map in [native, converted] {
            for passed in [None, Some(map.object_count() / 3)] {
                let config = DifficultyConfig {
                    passed_objects: passed,
                    ..Default::default()
                };
                let attrs = engine.difficulty_data(&map, &config).unwrap();
                let mut score =
                    simulate_score(mode, ScoreTotals::from_data(&attrs), 0.982, false).unwrap();
                // The signed Catch simulator may report -1 on the rounding
                // boundary. The raw live interface takes unsigned counts.
                score.small_tick_hits = score.small_tick_hits.max(0);
                let expected = oracle_performance(&map, &config, score);
                let label = format!(
                    "{mode:?} converted={} passed={passed:?}",
                    map.state.playable.is_convert
                );
                engine
                    .performance(&map, &config, score.try_into().unwrap())
                    .unwrap()
                    .compare_bits(&expected, &label);
                let direct = engine.performance_data(&map, &config, score).unwrap();
                let retained = engine
                    .performance_data_from_attrs(&map, &config, &attrs, score)
                    .unwrap();
                direct.compare_bits(&retained, &label);

                let mut gradual = engine.gradual_difficulty(&map, &config).unwrap();
                gradual.skip(passed.unwrap_or(map.object_count()) as i32);
                let full_config = DifficultyConfig::default();
                let (difficulty, playable) = configured_difficulty(&map, &full_config).unwrap();
                let mut oracle = GradualDifficulty::new(difficulty.clone(), &playable);
                let prefix = passed.unwrap_or(map.object_count());
                oracle.skip_batch(prefix as usize);
                let expected = oracle_score(
                    &map,
                    difficulty.passed_objects(prefix),
                    oracle.attributes().unwrap(),
                    score,
                );
                gradual
                    .performance(score.try_into().unwrap())
                    .unwrap()
                    .compare_bits(&expected, &label);
                let gradual_attrs = gradual.create_difficulty_attrs().unwrap();
                let retained_prefix = engine
                    .performance_data_from_attrs(&map, &config, &gradual_attrs, score)
                    .unwrap();
                gradual
                    .performance_from_score(score)
                    .unwrap()
                    .compare_bits(&retained_prefix, &label);
            }
        }
    }
}

#[test]
fn mod_switch_keeps_existing_prefix_state_and_rebuilds_a_new_engine() {
    let engine = LiveLazerEngine;
    for fixture in REAL_MAPS {
        let mut map = engine.parse(fixture).unwrap();
        let config = DifficultyConfig::default();
        let prefix = map.object_count() / 2;
        let mut before = engine.gradual_difficulty(&map, &config).unwrap();
        before.skip(prefix as i32);
        let attrs = before.current().unwrap().clone();
        let retained_before_switch = before.create_difficulty_attrs().unwrap();
        let mut score = before.create_progressive_score(0.97).unwrap();
        score.small_tick_hits = score.small_tick_hits.max(0);
        let dt = StructuredMod {
            acronym: "DT".into(),
            settings: [("speed_change".into(), crate::ModValue::Number(1.25))].into(),
        };
        engine.apply_mods(&mut map, &[dt]).unwrap();
        before
            .current()
            .unwrap()
            .compare_bits(&attrs, "mod switch preserves traversal snapshot");
        let partial = DifficultyConfig {
            passed_objects: Some(prefix),
            ..Default::default()
        };
        let updated_retained = engine
            .performance_data_from_attrs(&map, &partial, &retained_before_switch, score)
            .unwrap();
        before.performance_from_score(score).unwrap().compare_bits(
            &updated_retained,
            "mod switch score with retained traversal",
        );
        let mut after = engine.gradual_difficulty(&map, &config).unwrap();
        after.skip(prefix as i32);
        let (difficulty, playable) = configured_difficulty(&map, &config).unwrap();
        let mut oracle = GradualDifficulty::new(difficulty.clone(), &playable);
        oracle.skip_batch(prefix as usize);
        after
            .current()
            .unwrap()
            .compare_bits(&oracle.attributes().unwrap(), "mod switch rebuild");
        let expected = oracle_score(
            &map,
            difficulty.passed_objects(prefix),
            oracle.attributes().unwrap(),
            score,
        );
        after
            .performance(score.try_into().unwrap())
            .unwrap()
            .compare_bits(&expected, "mod switch score");
        after.rewind();
        after.skip(prefix as i32);
        after
            .current()
            .unwrap()
            .compare_bits(&oracle.attributes().unwrap(), "mod switch rewind");
    }
}

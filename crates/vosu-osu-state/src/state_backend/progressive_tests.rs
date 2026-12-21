use super::{calculation_chart as chart, tests::assert_attrs_bitwise_eq, *};
use vosu_osu_calc::{
    beatmap::{AppliedMod, BeatmapEngine, EngineRequest, Ruleset as MapRuleset, ScoringMode},
    live_beatmap::LiveBeatmapEngine,
    progressive::{GameplayCacheKey, GameplayCalculator, GameplayFrame, LiveProgressiveBeatmap},
};

#[test]
fn benchmark_corpus_matches_reference_bitwise_through_rewinds_and_mod_changes() {
    let manifest: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../benches/fixtures/calculation/MANIFEST.json"
    ))
    .unwrap();
    let seed = manifest["inputs"][0]["seed"].as_u64().unwrap() as u32;
    let mods = [AppliedMod {
        acronym: "DT".into(),
        settings_json: None,
    }];
    for (map_mode, mode) in [
        (MapRuleset::Osu, Ruleset::Osu),
        (MapRuleset::Taiko, Ruleset::Taiko),
        (MapRuleset::Catch, Ruleset::Catch),
        (MapRuleset::Mania, Ruleset::Mania),
    ] {
        let content = chart::generate(map_mode.id(), seed);
        let times: Vec<f64> = content
            .split_once("[HitObjects]\n")
            .unwrap()
            .1
            .lines()
            .map(|line| line.split(',').nth(2).unwrap().parse().unwrap())
            .collect();
        for (scoring_mode, client) in [
            (ScoringMode::Stable, ClientScoring::Stable),
            (ScoringMode::Lazer, ClientScoring::Lazer),
        ] {
            let mut fast = LiveGameplayState::default();
            let mut reference = GameplayCalculator::default();
            for (acronym, applied, clock_rate) in [("", &[][..], 1.0), ("DT", &mods[..], 1.5)] {
                let prepared = LiveBeatmapEngine
                    .calculate(EngineRequest {
                        content: &content,
                        original_mode: map_mode,
                        effective_mode: map_mode,
                        mods: applied,
                        clock_rate,
                        scoring_mode,
                    })
                    .unwrap()
                    .live_prepared
                    .unwrap();
                let reference_map = LiveProgressiveBeatmap::from_prepared(Arc::clone(&prepared));
                let live = PreparedLive::new(prepared);
                let key = GameplayCacheKey {
                    beatmap_checksum: "benchmark-corpus".into(),
                    mode: mode as u8,
                    mods_checksum: acronym.into(),
                    mp3_length: times[chart::OBJECTS - 1] + 3_400.0,
                };
                let mut tick = |prefix: usize, gate, reset_fc_pp, expected| {
                    // 0 happens before the first object and retains the reset baseline.
                    let play_time = prefix.checked_sub(1).map_or(0.0, |i| times[i] + 1.0);
                    let count = prefix as i64;
                    let miss = count / 64;
                    let ok = count / 17;
                    let perfect = if mode == Ruleset::Mania { count / 2 } else { 0 };
                    let statistics = HitStatistics {
                        perfect,
                        great: count - miss - ok - perfect,
                        ok,
                        miss,
                        slider_tail_hit: if mode == Ruleset::Osu { count / 10 } else { 0 },
                        ..HitStatistics::default()
                    };
                    let score = count * 300;
                    let combo = count - miss;
                    let max_combo = count - miss;
                    let reference_outcome = reference.update(
                        Some(&reference_map),
                        GameplayFrame {
                            gate,
                            reset_fc_pp,
                            key: &key,
                            play_time,
                            mode,
                            client,
                            score,
                            combo,
                            max_combo,
                            statistics,
                        },
                    );
                    let live_outcome = fast.update(
                        &live,
                        GameplayTick {
                            gate,
                            reset_fc_pp,
                            beatmap_checksum: &key.beatmap_checksum,
                            mods_checksum: &key.mods_checksum,
                            mp3_length: key.mp3_length,
                            play_time,
                            mode,
                            client,
                            score,
                            combo,
                            max_combo,
                            statistics,
                        },
                    );
                    assert_eq!(
                        reference_outcome, expected,
                        "mode={mode:?}, client={client:?}, mods={acronym}, prefix={prefix}, gate={gate:?}"
                    );
                    assert_eq!(
                        live_outcome, reference_outcome,
                        "mode={mode:?}, client={client:?}, mods={acronym}, prefix={prefix}, gate={gate:?}"
                    );
                    assert_attrs_bitwise_eq(fast.attributes(), reference.attributes());
                };
                for prefix in [
                    64,
                    192,
                    448,
                    640,
                    896,
                    1280,
                    1664,
                    chart::OBJECTS,
                    512,
                    768,
                    1024,
                ] {
                    tick(
                        prefix,
                        GameplayGate::Active,
                        0.0,
                        CalculationOutcome::Updated,
                    );
                }
                tick(
                    1024,
                    GameplayGate::Active,
                    0.0,
                    CalculationOutcome::Unchanged,
                );
                // No reset between configurations: changing mods must replace the cursor.
                if !acronym.is_empty() {
                    tick(0, GameplayGate::Retry, 42.75, CalculationOutcome::Unchanged);
                    tick(64, GameplayGate::Active, 0.0, CalculationOutcome::Updated);
                    tick(
                        0,
                        GameplayGate::SongSelectionReset,
                        62.5,
                        CalculationOutcome::Skipped(SkipReason::SongSelectionReset),
                    );
                }
            }
        }
    }
}

/// The object at 2,000 ms lasts until about 5,000 ms, past everything after it.
#[test]
fn a_perfect_play_ends_on_the_full_calculation() {
    let general = |mode| {
        format!(
            "osu file format v14\n[General]\nMode: {mode}\n[Difficulty]\nCircleSize: 4\nOverallDifficulty: 8\nApproachRate: 9\nSliderMultiplier: 1.4\nSliderTickRate: 1\n[TimingPoints]\n0,300,4,1,0,100,1,0\n[HitObjects]\n64,192,1000,1,0,0:0:0:0:\n448,64,1300,1,0,0:0:0:0:\n"
        )
    };
    let tail: String = (0..20)
        .map(|index| {
            let (x, y) = ([448, 192, 320][index % 3], [300, 60][index % 2]);
            format!("{x},{y},{},1,0,0:0:0:0:\n", 2_100 + index * 100)
        })
        .collect();
    for (map_mode, mode, long) in [
        (
            MapRuleset::Osu,
            Ruleset::Osu,
            "60,60,2000,2,0,L|460:60,4,400\n",
        ),
        (
            MapRuleset::Mania,
            Ruleset::Mania,
            "64,192,2000,128,0,5400:0:0:0:0:\n",
        ),
    ] {
        let content = general(map_mode.id()) + long + &tail;
        let output = LiveBeatmapEngine
            .calculate(EngineRequest {
                content: &content,
                original_mode: map_mode,
                effective_mode: map_mode,
                mods: &[],
                clock_rate: 1.0,
                scoring_mode: ScoringMode::Lazer,
            })
            .unwrap();
        let live = PreparedLive::new(output.live_prepared.unwrap());
        let mut play = LiveGameplayState::default();
        let best = live.max_score;
        let mania = mode == Ruleset::Mania;
        let two_notes = HitStatistics {
            perfect: if mania { 2 } else { 0 },
            great: if mania { 0 } else { 2 },
            ..HitStatistics::default()
        };
        let every_object = HitStatistics {
            perfect: best.perfects,
            great: best.greats,
            slider_tail_hit: best.slider_end_hits,
            large_tick_hit: best.large_tick_hits,
            ..HitStatistics::default()
        };
        let mut stars = Vec::new();
        for (play_time, max_combo, statistics) in [
            (1_400.0, 2, two_notes),
            (6_000.0, best.max_combo, every_object),
        ] {
            let outcome = play.update(
                &live,
                GameplayTick {
                    gate: GameplayGate::Active,
                    reset_fc_pp: 0.0,
                    beatmap_checksum: "outlasting",
                    mods_checksum: "",
                    mp3_length: 7_000.0,
                    play_time,
                    mode,
                    client: ClientScoring::Lazer,
                    score: best.total_score,
                    combo: max_combo,
                    max_combo,
                    statistics,
                },
            );
            assert_eq!(outcome, CalculationOutcome::Updated, "{mode:?}");
            stars.push(play.attributes().stars);
        }
        assert!(stars[0] < output.difficulty.stars, "{mode:?}");
        assert_eq!(stars[1], output.difficulty.stars, "{mode:?}");
        assert_eq!(play.attributes().pp, output.performance.pp, "{mode:?}");
        assert_eq!(play.attributes().fc_pp, output.performance.pp, "{mode:?}");
    }
}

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

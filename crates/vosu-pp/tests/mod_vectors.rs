//! Stars, pp and displayed values under mods, from osu!'s own calculators.
//!
//! `osu_mod_vectors.tsv` was recorded from the `ppy.osu.Game.Rulesets.*` 2026.702.1 packages, and
//! osu! 2026.1223.1 gives the same values. The rows with RF come from that release, which added it.
//! `-` marks a value osu! does not have there.
use vosu_pp::{
    DifficultyAttrsData, DifficultyConfig, HitWindows, LiveLazerEngine, ModValue, ParsedBeatmap,
    Ruleset, ScoreInfoData, StructuredMod, hit_windows_for_map,
};

macro_rules! input {
    ($name:literal) => {
        include_bytes!(concat!(
            "../../../tools/oracle/inputs/osu-97e94bab/",
            $name,
            ".osu"
        ))
    };
}

fn source(name: &str) -> &'static [u8] {
    match name {
        "osu-diffcalc-test" => input!("osu-diffcalc-test"),
        "taiko-diffcalc-test" => input!("taiko-diffcalc-test"),
        "catch-diffcalc-test" => input!("catch-diffcalc-test"),
        "mania-diffcalc-test" => input!("mania-diffcalc-test"),
        "aggregate-skills" => input!("osu-branches/aggregate-skills"),
        "fixture" => include_bytes!("fixture.osu"),
        _ => panic!("unknown map {name}"),
    }
}

/// Reads `HR+DA:od=8.1;hp=6.3`.
fn mods(spec: &str) -> Vec<StructuredMod> {
    if spec == "NM" {
        return Vec::new();
    }
    spec.split('+')
        .map(|part| {
            let (acronym, settings) = part.split_once(':').unwrap_or((part, ""));
            StructuredMod {
                acronym: acronym.into(),
                settings: settings
                    .split(';')
                    .filter_map(|setting| setting.split_once('='))
                    .map(|(name, value)| {
                        let name = match name {
                            "ar" => "approach_rate",
                            "cs" => "circle_size",
                            "od" => "overall_difficulty",
                            "hp" => "drain_rate",
                            _ => panic!("unknown setting {name}"),
                        };
                        (name.into(), ModValue::Number(value.parse().unwrap()))
                    })
                    .collect(),
            }
        })
        .collect()
}

/// The score the partial-play column was recorded with: `tenth` misses and a few other
/// judgements, or none of them for a perfect play.
fn score(
    map: &ParsedBeatmap,
    attrs: &rosu_pp::any::DifficultyAttributes,
    legacy: bool,
    perfect: bool,
) -> ScoreInfoData {
    use rosu_pp::any::DifficultyAttributes::{Catch, Mania, Osu, Taiko};
    let max_combo = attrs.max_combo() as i32;
    let objects = match attrs {
        Osu(_) => map.object_count() as i32,
        Catch(attrs) => attrs.n_fruits as i32,
        Taiko(_) | Mania(_) => max_combo,
    };
    let tenth = if perfect { 0 } else { (objects / 10).min(12) };
    let score = ScoreInfoData {
        accuracy: if perfect { 1.0 } else { 0.95 },
        max_combo: if perfect {
            max_combo
        } else {
            max_combo * 2 / 3
        },
        misses: tenth,
        ..Default::default()
    };
    match attrs {
        Osu(attrs) => ScoreInfoData {
            greats: objects - 3 * tenth,
            oks: 2 * tenth,
            slider_end_hits: attrs.n_sliders as i32,
            is_legacy_score: legacy,
            total_score: if legacy { 400_000 } else { 0 },
            ..score
        },
        Taiko(_) => ScoreInfoData {
            greats: objects - 3 * tenth,
            oks: 2 * tenth,
            ..score
        },
        Catch(attrs) => ScoreInfoData {
            greats: objects - tenth,
            large_tick_hits: attrs.n_droplets as i32,
            small_tick_hits: attrs.n_tiny_droplets as i32,
            ..score
        },
        Mania(_) => ScoreInfoData {
            perfects: objects - 5 * tenth,
            greats: 2 * tenth,
            goods: tenth,
            oks: tenth,
            ..score
        },
    }
}

/// pp through every path a score can take: without attributes, with retained ones, and live.
fn pp(
    map: &ParsedBeatmap,
    config: &DifficultyConfig,
    attrs: &DifficultyAttrsData,
    score: ScoreInfoData,
) -> [f64; 3] {
    let engine = LiveLazerEngine;
    let mut live = engine.gradual_difficulty(map, config).unwrap();
    live.skip_to_end();
    [
        engine.performance_data(map, config, score).unwrap().pp,
        engine
            .performance_data_from_attrs(map, config, attrs, score)
            .unwrap()
            .pp,
        live.performance_from_score(score).unwrap().pp,
    ]
}

#[track_caller]
fn close(actual: f64, expected: &str, bound: f64, label: &str) {
    if expected == "-" {
        return;
    }
    let expected: f64 = expected.parse().unwrap();
    assert!(
        (actual - expected).abs() <= bound * expected.abs().max(1.0),
        "{label}: {actual}, osu! {expected}"
    );
}

#[test]
fn every_mod_changes_a_value_once_as_in_osu() {
    let engine = LiveLazerEngine;
    let defaults = DifficultyConfig::default();
    for line in include_str!("osu_mod_vectors.tsv").lines().skip(1) {
        let columns: Vec<_> = line.split('\t').collect();
        let &[
            mode,
            spec,
            name,
            stars,
            combo,
            perfect,
            partial,
            ar,
            cs,
            od,
            hp,
            great,
            ok,
            multiplier,
        ] = columns.as_slice()
        else {
            panic!("malformed vector {line}");
        };
        let mode = match mode {
            "osu" => Ruleset::Osu,
            "taiko" => Ruleset::Taiko,
            "catch" => Ruleset::Catch,
            _ => Ruleset::Mania,
        };
        let mods = mods(spec);
        let legacy = mods.iter().any(|game_mod| game_mod.acronym == "CL");
        let plain = engine
            .convert(&engine.parse(source(name)).unwrap(), mode)
            .unwrap();
        let mut applied = plain.clone();
        engine.apply_mods(&mut applied, &mods).unwrap();
        let configured = DifficultyConfig {
            mods,
            ..Default::default()
        };

        // Mods reach a calculation either applied to the map or through the configuration.
        for (map, config, way) in [
            (&applied, &defaults, "applied"),
            (&plain, &configured, "configured"),
        ] {
            let label = format!("{mode:?} {spec} on {name}, {way}");
            let raw = engine.difficulty(map, config).unwrap();
            let attrs = engine.difficulty_data(map, config).unwrap();
            close(attrs.stars, stars, 1e-9, &label);
            assert_eq!(attrs.max_combo.to_string(), combo, "{label}");
            if let rosu_pp::any::DifficultyAttributes::Osu(raw) = &raw {
                close(raw.legacy_score_base_multiplier, multiplier, 0.0, &label);
            }
            let mut live = engine.gradual_difficulty(map, config).unwrap();
            live.skip_to_end();
            close(live.current().unwrap().stars(), stars, 1e-9, &label);
            for (expected, is_perfect) in [(perfect, true), (partial, false)] {
                for value in pp(map, config, &attrs, score(map, &raw, legacy, is_perfect)) {
                    close(value, expected, 1e-9, &format!("{label}, pp"));
                }
            }
        }

        let label = format!("{mode:?} {spec} on {name}, displayed");
        let shown = engine.beatmap_difficulty(&applied);
        for (actual, expected) in [
            (shown.approach_rate, ar),
            (shown.circle_size, cs),
            (shown.overall_difficulty, od),
            (shown.drain_rate, hp),
        ] {
            close(f64::from(actual), expected, 1e-6, &label);
        }
        let HitWindows {
            great: shown_great,
            ok: shown_ok,
            ..
        } = hit_windows_for_map(&applied).unwrap();
        for (actual, expected) in [(shown_great, great), (shown_ok, ok)] {
            close(actual.unwrap_or_default(), expected, 1e-9, &label);
        }
    }
}

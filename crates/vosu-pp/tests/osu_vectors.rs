//! Charts that each hold one rule of osu!'s calculator, with values from its 2026.1223.1 release.
use std::fmt::Write;

use vosu_pp::{DifficultyConfig, LiveLazerEngine, ParsedBeatmap, StructuredMod};

fn chart(version: u8, mode: u8, objects: &str) -> String {
    format!(
        "osu file format v{version}\n[General]\nMode: {mode}\n[Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:1\n[TimingPoints]\n0,400,4,1,0,100,1,0\n[HitObjects]\n{objects}"
    )
}

fn game_mod(acronym: &str) -> StructuredMod {
    StructuredMod {
        acronym: acronym.into(),
        settings: Default::default(),
    }
}

/// Stars through the full calculation, held to the last value of a live one.
fn stars(map: &ParsedBeatmap) -> f64 {
    let engine = LiveLazerEngine;
    let config = DifficultyConfig::default();
    let full = engine.difficulty_data(map, &config).unwrap().stars;
    let mut live = engine.gradual_difficulty(map, &config).unwrap();
    while live.advance() {}
    assert_eq!(live.current().unwrap().stars(), full);
    full
}

#[track_caller]
fn close(actual: f64, expected: f64, label: &str) {
    assert!(
        (actual - expected).abs() <= 1e-9 * expected,
        "{label}: {actual}, osu! {expected}"
    );
}

/// osu! keeps a limited length of strain sections, which the unfinished one does not count for.
#[test]
fn a_long_map_keeps_as_many_sections_as_osu() {
    let mut objects = String::new();
    for index in 0..400 {
        let (x, y) = (index * 97 % 512, index * 61 % 384);
        let time = 1_000 + index * 300 + index % 3 * 40;
        if index % 7 == 6 {
            let end = (x + 100) % 512;
            writeln!(objects, "{x},{y},{time},2,0,L|{end}:{y},1,100").unwrap();
        } else {
            writeln!(objects, "{x},{y},{time},1,0,0:0:0:0:").unwrap();
        }
    }
    let engine = LiveLazerEngine;
    let mut map = engine.parse_str(&chart(14, 0, &objects)).unwrap();
    for (mods, expected) in [
        (vec![], 4.160_920_281_960_231),
        (vec![game_mod("DT")], 5.841_246_243_613_297_5),
        (vec![game_mod("HR")], 4.574_528_405_423_658),
    ] {
        engine.apply_mods(&mut map, &mods).unwrap();
        close(stars(&map), expected, &format!("{mods:?}"));
    }
}

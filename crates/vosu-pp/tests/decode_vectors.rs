//! Hit-object lines and long notes, held to osu!'s own decoder and calculator.
//!
//! All expected values were recorded from `ppy.osu.Game.Rulesets.Mania` 2026.702.1, the first
//! release after the pinned osu! revision.
use vosu_pp::{DifficultyConfig, LiveLazerEngine};

/// Whether osu! keeps each line.
#[test]
fn hit_object_lines_are_kept_exactly_when_osu_keeps_them() {
    for (line, kept) in [
        ("64,192,200,128,0,400", true),
        ("64,192,200,128,0", true),
        ("64,192,200,128,0,", true),
        ("64,192,200,128,0,400,", true),
        ("64,192,200,128,0,400,0:0:0:0:", true),
        ("64,192,200,128,0,400,x", true),
        ("64,192,200,128,0, 400", true),
        ("64,192,200,128,0,4e2", true),
        ("64,192,200,128,0,100", true),
        ("64,192,200,128,0,400:", true),
        ("64,192,200,128,0,400:0:0:0:0:x.wav", true),
        ("64,192,200,128,0,400::", false),
        ("64,192,200,128,0,400:x", false),
        ("64,192,200,128,0,400:0:0:x", false),
        ("64,192,200,128,0,x", false),
        ("64,192,200,128,0,:0:0:0:0:", false),
        ("64,192,200,128 ,0,400:0:0:0:0:", true),
        ("64,192,200, 128,0,400:0:0:0:0:", true),
        ("64,192,200,128,0 ,400:0:0:0:0:", true),
        ("64,192,200,128,,400:0:0:0:0:", false),
        ("64,192,200,1,0", true),
        ("64,192,200,1,0,0:0:x", false),
        ("256,192,200,8,0,400,0:x", false),
        ("256,192,200,8,0,400,", true),
        ("100,100,200,2,0,L|200:100,1,70,2|0,0:0|0:0,0:0:x:0:", true),
        ("100,100,200,2,0,L|200:100,1,70,2|0,0:0|0:0,x", false),
        ("100,100,200,2,0,L|200:100,1,70,2|0,0:0|0:0,0:0", true),
    ] {
        let mode = if line.starts_with("64,") { 3 } else { 0 };
        let map = format!(
            "osu file format v14\n[General]\nMode: {mode}\n[TimingPoints]\n0,500,4,1,0,100,1,0\n[HitObjects]\n{line}\n64,192,5000,1,0,0:0:0:0:\n"
        );
        let decoded = LiveLazerEngine.parse_str(&map).unwrap();
        assert_eq!(decoded.object_count() == 2, kept, "{line:?}");
    }
}

/// Stars and pp of a perfect score on a chart whose long notes all use the `end,sample` form of
/// O2Jam conversions, and on the same chart with the usual `end:sample`.
#[test]
fn long_notes_without_a_colon_match_osu_difficulty_and_performance() {
    let chart = |separator: char| {
        let mut map = String::from(
            "osu file format v14\n[General]\nMode: 3\n[Difficulty]\nHPDrainRate:8\nCircleSize:7\nOverallDifficulty:8\nApproachRate:5\nSliderMultiplier:1.4\nSliderTickRate:1\n[TimingPoints]\n0,300,4,1,0,100,1,0\n[HitObjects]\n",
        );
        for index in 0..120 {
            let time = 1_000 + index * 75;
            let x = [36, 109, 182, 255, 328, 402, 475][index * 3 % 7];
            map += &if index % 3 == 0 {
                format!("{x},192,{time},1,0,0:0:0:0:\n")
            } else {
                let end = time + 190 + index % 4 * 60;
                format!("{x},192,{time},128,0,{end}{separator}0:0:0:0:\n")
            };
        }
        map + "36,192,12000,1,0,0:0:0:0:\n"
    };
    let engine = LiveLazerEngine;
    let config = DifficultyConfig::default();
    for separator in [':', ','] {
        let map = engine.parse_str(&chart(separator)).unwrap();
        let difficulty = engine.difficulty_data(&map, &config).unwrap();
        assert!(
            (difficulty.stars - 3.874_865_884_555_615).abs() < 1e-9,
            "{separator:?}: {}",
            difficulty.stars
        );
        let score = engine
            .create_score_from_attrs(&map, &difficulty, 1.0)
            .unwrap();
        let performance = engine
            .performance_data_from_attrs(&map, &config, &difficulty, score)
            .unwrap();
        assert!(
            (performance.pp - 146.323_572_466_715_8).abs() < 1e-6,
            "{separator:?}: {}",
            performance.pp
        );
    }
}

//! Small catch charts held to osu!'s own calculator.
use std::collections::BTreeMap;

use vosu_pp::{DifficultyConfig, LiveLazerEngine, StructuredMod};

const HEADER: &str = "osu file format v14\n[General]\nMode: 2\n[Difficulty]\nCircleSize:4\nOverallDifficulty:7\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:1\n[TimingPoints]\n0,300,4,1,0,100,1,0\n[HitObjects]\n";

/// Small charts that each hold one step of osu!'s catch conversion, with stars from osu!'s
/// `ppy.osu.Game.Rulesets.Catch` 2026.702.1 package without mods, with HR and with MR.
#[test]
fn converted_catch_objects_give_osu_stars() {
    let engine = LiveLazerEngine;
    for (label, objects, max_combo, stars) in [
        (
            "a juice stream ends between two milliseconds",
            "60,192,1000,1,0\n60,192,1200,2,0,L|460:192,1,100\n60,192,1600,1,0\n",
            4,
            [
                0.455_347_781_035_120_1,
                0.555_932_071_672_560_1,
                0.455_347_766_866_190_5,
            ],
        ),
        (
            "a curved juice stream",
            "60,192,1000,1,0\n60,192,1300,2,0,P|160:60|300:192,1,280\n60,192,2200,1,0\n",
            5,
            [
                0.451_544_517_133_381_4,
                0.484_631_301_403_329_55,
                0.451_544_551_153_750_1,
            ],
        ),
        (
            "a juice stream leaves the playfield",
            "60,192,1000,1,0\n400,192,1300,2,0,L|700:192,1,280\n60,192,2200,1,0\n",
            5,
            [
                0.858_722_872_134_745_2,
                1.356_113_564_425_404,
                0.858_722_872_134_745_2,
            ],
        ),
        (
            "a fruit outside the playfield",
            "60,192,1000,1,0\n600,192,1300,1,0\n60,192,1600,1,0\n",
            3,
            [
                0.899_388_812_333_026_3,
                0.989_904_696_855_514_7,
                0.899_388_812_333_026_3,
            ],
        ),
        (
            "a juice stream shorter than a millisecond",
            "60,192,1000,1,0\n60,192,1300,2,0,L|460:192,1,0.2\n460,192,1600,1,0\n",
            4,
            [
                0.494_287_309_768_794_1,
                0.533_455_950_435_355_2,
                0.494_287_280_348_339,
            ],
        ),
        (
            "two fruits at one position between moves",
            "60,192,1000,1,0\n230,192,1150,1,0\n230,192,1155,1,0\n410,192,1305,1,0\n",
            4,
            [
                0.582_345_048_690_131_7,
                0.688_980_172_296_692_6,
                0.582_345_062_513_995,
            ],
        ),
    ] {
        let mut map = engine.parse_str(&format!("{HEADER}{objects}")).unwrap();
        for (acronym, stars) in [None, Some("HR"), Some("MR")].into_iter().zip(stars) {
            let label = format!("{label}, {acronym:?}");
            let mods: Vec<_> = acronym
                .map(|acronym| StructuredMod {
                    acronym: acronym.into(),
                    settings: BTreeMap::new(),
                })
                .into_iter()
                .collect();
            engine.apply_mods(&mut map, &mods).unwrap();
            let config = DifficultyConfig::default();
            let attrs = engine.difficulty_data(&map, &config).unwrap();
            assert!(
                (attrs.stars - stars).abs() < 1e-9,
                "{label}: {}, osu! {stars}",
                attrs.stars
            );
            assert_eq!(attrs.max_combo, max_combo, "{label}");
            let mut live = engine.gradual_difficulty(&map, &config).unwrap();
            while live.advance() {}
            assert_eq!(live.current().unwrap().stars(), attrs.stars, "{label}");
        }
    }
}

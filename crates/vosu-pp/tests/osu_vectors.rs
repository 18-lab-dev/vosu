//! Charts that each hold one rule of osu!'s calculator, with values from its 2026.1223.1 release.
use std::fmt::Write;

use vosu_pp::{
    DifficultyConfig, LiveLazerEngine, ModValue, ParsedBeatmap, Ruleset, ScoreInfoData,
    StructuredMod,
};

const OSU: &[u8] =
    include_bytes!("../../../tools/oracle/inputs/osu-97e94bab/osu-diffcalc-test.osu");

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

/// osu! moves objects outside the playfield to its edge while it reads the map.
#[test]
fn objects_outside_the_playfield_are_moved_to_its_edge() {
    let objects = "60,60,1000,1,0\n-90,200,1300,1,0\n600,420,1600,1,0\n640,-50,1900,2,0,L|400:100,1,150\n300,700,2500,1,0\n-40,100,2700,2,0,L|200:300,1,140\n512,512,3300,1,0\n256,192,3600,1,0\n";
    let engine = LiveLazerEngine;
    for (source, mode, expected) in [
        (0, Ruleset::Osu, 1.874_604_061_856_343_8),
        (0, Ruleset::Taiko, 0.381_374_337_040_917_3),
        (0, Ruleset::Catch, 1.176_669_651_614_866),
        (0, Ruleset::Mania, 0.478_270_092_239_694_3),
        (1, Ruleset::Taiko, 0.458_817_057_759_104_36),
        (2, Ruleset::Catch, 1.176_669_651_614_866),
        (3, Ruleset::Mania, 0.405_330_800_808_532_95),
    ] {
        let map = engine.parse_str(&chart(14, source, objects)).unwrap();
        let map = engine.convert(&map, mode).unwrap();
        close(stars(&map), expected, &format!("{source} as {mode:?}"));
    }
}

/// Maps saved by osu!lazer keep the decimals of a position. Older formats drop them.
#[test]
fn only_lazer_formats_keep_decimals_of_positions() {
    let objects = "60.5,60.75,1000,1,0\n140.25,200.5,1300,1,0\n400.875,320.125,1600,1,0\n200.5,50.25,1900,2,0,L|400.5:100.75,1,150\n300.375,300.625,2500,1,0\n40.5,100.5,2700,2,0,L|200.25:300.5,1,140\n";
    for (version, expected) in [
        (14, 1.040_440_097_360_780_1),
        (128, 1.040_426_277_358_137_2),
    ] {
        let map = LiveLazerEngine
            .parse_str(&chart(version, 0, objects))
            .unwrap();
        close(stars(&map), expected, &format!("format {version}"));
    }
}

/// A stable score of zero, as with Relax, says nothing about the misses.
#[test]
fn a_stable_score_of_zero_is_not_used_to_estimate_misses() {
    let engine = LiveLazerEngine;
    let mut map = engine.parse(OSU).unwrap();
    for (mods, expected) in [
        (
            vec![game_mod("CL")],
            [203.258_054_200_351_44, 166.470_987_484_135_97],
        ),
        (
            vec![game_mod("CL"), game_mod("HR")],
            [257.567_562_827_997_96, 211.504_054_923_938_53],
        ),
    ] {
        engine.apply_mods(&mut map, &mods).unwrap();
        let config = DifficultyConfig::default();
        let attrs = engine.difficulty_data(&map, &config).unwrap();
        for (total_score, expected) in [0, 1].into_iter().zip(expected) {
            let score = ScoreInfoData {
                total_score,
                is_legacy_score: true,
                accuracy: 0.95,
                max_combo: attrs.max_combo / 2,
                greats: map.object_count() as i32 - 11,
                oks: 10,
                misses: 1,
                slider_end_hits: attrs.n_sliders,
                ..Default::default()
            };
            let pp = engine.performance_data(&map, &config, score).unwrap().pp;
            close(pp, expected, &format!("{mods:?} with score {total_score}"));
        }
    }
}

/// osu! ignores mods and settings that it does not know, and uses the default of a setting whose
/// value it cannot read. None of them may cost the user the whole calculation.
#[test]
fn unknown_mods_and_settings_do_not_stop_the_calculation() {
    let with = |acronym: &str, settings: &[(&str, ModValue)]| StructuredMod {
        settings: settings
            .iter()
            .map(|(name, value)| ((*name).into(), value.clone()))
            .collect(),
        ..game_mod(acronym)
    };
    let text = |value: &str| ModValue::String(value.into());
    let engine = LiveLazerEngine;
    let mut map = engine.parse(OSU).unwrap();
    let hard_rock = 6.981_870_372_803_871;
    for (mods, expected) in [
        (vec![game_mod("ZZ"), game_mod("HR")], hard_rock),
        (vec![game_mod("X"), game_mod("HR")], hard_rock),
        (vec![game_mod("BRANDNEW"), game_mod("HR")], hard_rock),
        (
            vec![with("HR", &[("new_setting", ModValue::Number(3.5))])],
            hard_rock,
        ),
        (
            vec![with("MR", &[("reflection", ModValue::Number(7.0))])],
            6.524_323_005_451_468,
        ),
        (
            vec![with("MR", &[("reflection", ModValue::Number(1.0))])],
            6.524_252_063_408_968,
        ),
        (
            vec![with("MR", &[("reflection", text("0"))])],
            6.532_149_750_186_982,
        ),
        (
            vec![with("DT", &[("speed_change", text("fast"))])],
            9.467_769_487_798_352,
        ),
        (
            vec![with(
                "DT",
                &[
                    ("speed_change", ModValue::Number(1.3)),
                    ("adjust_pitch", text("x")),
                ],
            )],
            7.769_012_847_429_38,
        ),
        (
            vec![with(
                "DA",
                &[
                    ("overall_difficulty", ModValue::Number(9.0)),
                    ("extended_limits", text("huh")),
                ],
            )],
            6.565_896_729_570_872,
        ),
    ] {
        engine.apply_mods(&mut map, &mods).unwrap();
        close(stars(&map), expected, &format!("{mods:?}"));
        assert_eq!(map.structured_mods(), mods, "the applied mods stay as sent");
    }

    // Relax takes a new setting in this release that changes the play, not the values.
    let relax = |settings: &[(&str, ModValue)]| {
        let mut map = map.clone();
        engine
            .apply_mods(&mut map, &[with("RX", settings)])
            .unwrap();
        stars(&map)
    };
    assert_eq!(
        relax(&[("perfect_timing", ModValue::Bool(true))]),
        relax(&[])
    );
}

/// The length osu! removes from a catmull slider counts for its first step, not for its head.
#[test]
fn a_catmull_slider_starts_where_osu_puts_it() {
    let objects = "60,60,1000,1,0\n438,114,1300,2,0,C|204:324|341:113|341:113|203:209|192:327,2,210\n100,100,2300,1,0\n300,100,2500,1,0\n";
    let map = LiveLazerEngine.parse_str(&chart(14, 0, objects)).unwrap();
    close(stars(&map), 0.424_285_658_712_625_7, "catmull");
}

/// Maps saved by osu!lazer keep straight perfect curves and split catmull sliders.
#[test]
fn lazer_formats_do_not_follow_stable_slider_rules() {
    let straight = "100,100,1000,2,0,P|200:100|150:100,1,140\n300,300,1700,1,0\n100,300,1900,2,0,P|100:200|100:260,2,130\n400,80,2800,1,0\n60,60,3000,1,0\n";
    let catmull = "100,100,1000,2,0,C|180:100|180:200|180:200|300:120,1,280\n60,300,1900,1,0\n400,60,2100,2,0,C|300:60|300:60|360:200,1,210\n100,300,2900,1,0\n300,300,3100,1,0\n";
    let engine = LiveLazerEngine;
    for (objects, version, mode, expected) in [
        (straight, 14, Ruleset::Osu, 0.608_821_319_004_764_9),
        (straight, 128, Ruleset::Osu, 0.605_901_457_332_632_9),
        (straight, 128, Ruleset::Catch, 0.994_909_364_735_006_5),
        (catmull, 14, Ruleset::Osu, 0.584_932_296_504_233_4),
        (catmull, 128, Ruleset::Osu, 0.583_491_990_985_241_4),
        (catmull, 128, Ruleset::Catch, 1.471_753_411_914_055_6),
    ] {
        let map = engine.parse_str(&chart(version, 0, objects)).unwrap();
        let map = engine.convert(&map, mode).unwrap();
        close(
            stars(&map),
            expected,
            &format!("v{version} {mode:?} {objects}"),
        );
    }
}

/// osu! moves maps older than format 5 by 24 ms, which changes where strain sections start.
#[test]
fn formats_before_five_start_later() {
    let objects = "60,60,1000,1,0\n300,200,1190,1,0\n60,320,1380,2,0,L|260:320,1,140\n400,60,2010,1,0\n100,200,2180,1,0\n300,340,2400,12,0,3300\n90,90,3590,1,0\n350,90,3790,1,0\n";
    let engine = LiveLazerEngine;
    for (version, mode, expected) in [
        (3, Ruleset::Taiko, 0.391_548_094_326_316_6),
        (3, Ruleset::Catch, 2.003_542_388_507_312),
        (3, Ruleset::Mania, 0.381_170_935_797_437),
        (5, Ruleset::Taiko, 0.412_218_458_285_083_74),
        (5, Ruleset::Catch, 1.981_967_701_250_057_6),
        (5, Ruleset::Mania, 0.445_366_406_485_558),
    ] {
        let map = engine.parse_str(&chart(version, 0, objects)).unwrap();
        let map = engine.convert(&map, mode).unwrap();
        close(stars(&map), expected, &format!("v{version} {mode:?}"));
    }
}

/// osu! drops the repeats of a slider without length, as in beatmap 1258033.
#[test]
fn a_slider_without_length_does_not_repeat() {
    let objects =
        "60,60,1000,1,0\n125,25,1300,2,0,B|125:25,30,60\n300,200,1500,1,0\n100,300,1700,1,0\n";
    let engine = LiveLazerEngine;
    for (mode, expected) in [
        (Ruleset::Osu, 0.558_444_171_289_100_7),
        (Ruleset::Taiko, 0.141_112_817_994_785_53),
        (Ruleset::Catch, 0.732_295_210_838_019_3),
        (Ruleset::Mania, 0.157_224_035_433_700_42),
    ] {
        let map = engine.parse_str(&chart(14, 0, objects)).unwrap();
        let map = engine.convert(&map, mode).unwrap();
        close(stars(&map), expected, &format!("{mode:?}"));
        let data = engine.difficulty_data(&map, &DifficultyConfig::default());
        assert_eq!(data.unwrap().max_combo, 5, "{mode:?}");
    }
}

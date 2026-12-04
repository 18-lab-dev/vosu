use crate::{
    HitResult, HitWindows, LiveLazerEngine, ModValue, Ruleset, StructuredMod, hit_window,
    hit_windows_for_map, hit_windows_for_map_without_speed_adjustment,
};

use super::CompareBits;

const RATES: [f64; 18] = [
    0.5, 0.51, 0.65, 0.75, 0.85, 0.999, 1.0, 1.01, 1.1, 1.125, 1.25, 1.37, 1.5, 1.55, 1.65, 1.75,
    1.95, 2.0,
];

fn chart(mode: u8, tenth: u32) -> String {
    format!(
        "osu file format v14\n[General]\nMode: {mode}\n[Difficulty]\nOverallDifficulty:{:.1}\n[HitObjects]\n64,192,100,1,0\n",
        f64::from(tenth) / 10.0
    )
}

// The pre-optimization Mania formula. Keep both multiplications in source
// order: regrouping the two rates changes some thresholds by a whole ms.
fn reference(od: f64, rate: f64, multiplier: f64, classic: bool, convert: bool) -> HitWindows {
    let [miss, meh, ok, good, great, perfect] = if classic && convert {
        let strict = od.round() > 4.0;
        [
            158.0,
            121.0,
            97.0,
            if strict { 67.0 } else { 77.0 },
            if strict { 34.0 } else { 47.0 },
            16.0,
        ]
    } else if classic {
        let adjustment = 3.0 * (10.0 - od).clamp(0.0, 10.0);
        [
            158.0 + adjustment,
            121.0 + adjustment,
            97.0 + adjustment,
            67.0 + adjustment,
            34.0 + adjustment,
            16.0,
        ]
    } else {
        [
            [188.0, 173.0, 158.0],
            [151.0, 136.0, 121.0],
            [127.0, 112.0, 97.0],
            [97.0, 82.0, 67.0],
            [64.0, 49.0, 34.0],
            [22.4, 19.4, 13.9],
        ]
        .map(|[easy, middle, hard]| {
            if od < 5.0 {
                middle + (middle - easy) * (od - 5.0) / 5.0
            } else {
                middle + (hard - middle) * (od - 5.0) / 5.0
            }
        })
    }
    .map(|base| Some((base * rate * multiplier).floor() + 0.5));
    HitWindows {
        miss,
        meh,
        ok,
        good,
        great,
        perfect,
    }
}

#[test]
fn mania_windows_preserve_original_rounding_order_at_every_od_tenth() {
    let engine = LiveLazerEngine;
    for convert in [false, true] {
        for tenth in 0..=100 {
            let mode = if convert { 0 } else { 3 };
            let parsed = engine.parse_str(&chart(mode, tenth)).unwrap();
            let mut map = engine.convert(&parsed, Ruleset::Mania).unwrap();
            for rate in RATES {
                let speed = speed_mod(rate);
                for (adjust, multiplier) in
                    [(None, 1.0), (Some("EZ"), 1.4), (Some("HR"), 1.0 / 1.4)]
                {
                    for classic in [false, true] {
                        let mut mods = vec![speed.clone()];
                        mods.extend(adjust.map(acronym));
                        mods.extend(classic.then(|| acronym("CL")));
                        engine.apply_mods(&mut map, &mods).unwrap();
                        assert_eq!(map.classic_scoring(), classic);
                        let playable = f64::from(map.state.playable.od);
                        let label = format!(
                            "OD={tenth}/10, rate={rate}, mods={adjust:?}, classic={classic}, convert={convert}"
                        );
                        let expected = reference(
                            playable,
                            (rate * 100.0).round() / 100.0,
                            multiplier,
                            classic,
                            convert,
                        );
                        hit_windows_for_map(&map)
                            .unwrap()
                            .compare_bits(&expected, &label);
                        let expected = reference(playable, 1.0, multiplier, classic, convert);
                        hit_windows_for_map_without_speed_adjustment(&map)
                            .unwrap()
                            .compare_bits(&expected, &label);
                    }
                }
            }
        }
    }
}

#[test]
fn non_mania_map_windows_preserve_judgments_without_speed_adjustment() {
    let engine = LiveLazerEngine;
    for mode in [Ruleset::Osu, Ruleset::Taiko, Ruleset::Catch] {
        for tenth in 0..=100 {
            let mut map = engine.parse_str(&chart(mode.mode_id(), tenth)).unwrap();
            for rate in RATES {
                let speed = speed_mod(rate);
                let easy = acronym("EZ");
                let hard_rock = acronym("HR");
                for mods in [
                    &[speed.clone()][..],
                    &[speed.clone(), easy],
                    &[speed.clone(), hard_rock],
                ] {
                    engine.apply_mods(&mut map, mods).unwrap();
                    let od = f64::from(map.state.playable.od);
                    let window = |result| match mode {
                        Ruleset::Catch => Some(0.0),
                        _ => hit_window(mode, od, result).ok().flatten(),
                    };
                    let expected = HitWindows {
                        miss: window(HitResult::Miss),
                        meh: window(HitResult::Meh),
                        ok: window(HitResult::Ok),
                        good: window(HitResult::Good),
                        great: window(HitResult::Great),
                        perfect: window(HitResult::Perfect),
                    };
                    let context = format!("{mode:?} OD={tenth}/10 rate={rate} mods={mods:?}");
                    hit_windows_for_map(&map)
                        .unwrap()
                        .compare_bits(&expected, &context);
                    hit_windows_for_map_without_speed_adjustment(&map)
                        .unwrap()
                        .compare_bits(&expected, &context);
                }
            }
        }
    }
}

fn speed_mod(rate: f64) -> StructuredMod {
    StructuredMod {
        acronym: if rate < 1.0 { "HT" } else { "DT" }.into(),
        settings: [("speed_change".into(), ModValue::Number(rate))].into(),
    }
}

fn acronym(value: &str) -> StructuredMod {
    StructuredMod {
        acronym: value.into(),
        settings: Default::default(),
    }
}

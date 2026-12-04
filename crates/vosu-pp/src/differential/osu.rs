use std::fmt::Write as _;

use proptest::prelude::*;
use rosu_mods::{
    GameMod, GameMode,
    generated_mods::{DeflateOsu, HiddenOsu, MirrorOsu},
};
use rosu_pp::{Beatmap, Difficulty};

use super::{check_core, check_core_with_batches, typed};

#[test]
fn legacy_circle_and_slider_end_stacks_match_oracle() {
    // In v5, the first three circles stack at the same position. The next
    // slider has a 140 px path ending at (396, 192), where two more circles
    // form a legacy slider-end stack. Later jumps expose both offsets.
    let map = Beatmap::from_bytes(
        br"osu file format v5
[General]
Mode:0
StackLeniency:0.7
[Difficulty]
HPDrainRate:5
CircleSize:4
OverallDifficulty:7
ApproachRate:8
SliderMultiplier:1.4
SliderTickRate:1
[TimingPoints]
0,500,4,2,1,100,1,0
[HitObjects]
64,64,1000,1,0,0:0:0:0:
64,64,1030,1,0,0:0:0:0:
65,64,1060,1,0,0:0:0:0:
256,192,1320,2,0,L|396:192,1,140
396,192,1860,1,0,0:0:0:0:
396,193,1900,1,0,0:0:0:0:
300,90,2010,1,0,0:0:0:0:
70,320,2120,1,0,0:0:0:0:
",
    )
    .unwrap();
    for difficulty in [Difficulty::new(), Difficulty::new().mods(16_u32)] {
        check_core(&map, difficulty, "osu v5 circle and slider-end stacks");
    }
}

#[derive(Debug, Clone, Copy)]
struct Pattern {
    x: u16,
    y: u16,
    rise: u16,
    velocity: u16,
    repeats: u8,
    length: u16,
    curve: char,
    gap: u16,
}

#[test]
fn overlapping_slider_matches_oracle_when_replayed_in_batches() {
    let short = Pattern {
        x: 32,
        y: 40,
        rise: 24,
        velocity: 30,
        repeats: 2,
        length: 80,
        curve: 'B',
        gap: 900,
    };
    let long = Pattern {
        velocity: 79,
        repeats: 3,
        length: 211,
        ..short
    };
    let source = chart(5, 0.5, 320, 4200, &[short, short, short, long, short]);
    let map = Beatmap::from_bytes(source.as_bytes()).unwrap();
    check_core(
        &map,
        Difficulty::new().clock_rate(0.5),
        "overlapping osu! slider",
    );
}

prop_compose! {
    fn pattern()(
        x in 32..332_u16, y in 40..250_u16, rise in 24..90_u16,
        velocity in 30..150_u16, repeats in 2..5_u8, length in 80..221_u16,
        curve in prop::sample::select(&['B', 'C', 'P'][..]), gap in 900..1901_u16,
    ) -> Pattern {
        Pattern { x, y, rise, velocity, repeats, length, curve, gap }
    }
}

fn chart(version: u8, tick_rate: f64, beat_len: u16, spinner: u16, patterns: &[Pattern]) -> String {
    let mut map = format!(
        "osu file format v{version}\n[General]\nMode:0\nStackLeniency:0.7\n[Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:7\nApproachRate:8\nSliderMultiplier:1.4\nSliderTickRate:{tick_rate}\n[TimingPoints]\n0,{beat_len},4,2,1,90,1,0\n"
    );
    let mut objects = String::from("[HitObjects]\n");
    let mut t = 1000;
    for (i, p) in patterns.iter().enumerate() {
        let Pattern {
            x,
            y,
            rise,
            velocity,
            repeats,
            length,
            curve,
            gap,
        } = *p;
        writeln!(map, "{t},-{velocity},4,2,1,90,0,{}", i % 2).unwrap();
        for offset in [0, 34, 69] {
            writeln!(objects, "{x},{y},{},1,0,0:0:0:0:", t + offset).unwrap();
        }
        writeln!(
            objects,
            "{x},{y},{},2,0,{curve}|{}:{}|{}:{y},{repeats},{length}",
            t + 118,
            x + 52,
            y + rise,
            x + 116
        )
        .unwrap();
        t += u32::from(gap);
        if i == patterns.len() / 2 {
            let end = t + u32::from(spinner);
            writeln!(objects, "256,192,{t},8,0,{end},0:0:0:0:").unwrap();
            t = end + 180;
        }
    }
    map.push_str(&objects);
    map
}

fn mods(flags: u8, reflection: u8, deflate: u8) -> impl Iterator<Item = GameMod> {
    let mode = GameMode::Osu;
    [
        (flags & 1 != 0).then(|| GameMod::new("FL", mode)),
        (flags & 2 != 0).then_some(GameMod::HiddenOsu(HiddenOsu {
            only_fade_approach_circles: Some(flags & 4 != 0),
        })),
        (flags & 8 != 0).then_some(GameMod::MirrorOsu(MirrorOsu {
            reflection: [None, Some("1"), Some("2")][usize::from(reflection)].map(str::to_owned),
        })),
        (flags & 16 != 0).then_some(GameMod::DeflateOsu(DeflateOsu {
            start_scale: Some(f64::from(deflate) / 100.0),
        })),
        (flags & 32 != 0).then(|| GameMod::new("TD", mode)),
    ]
    .into_iter()
    .flatten()
}

proptest! {
    #![proptest_config(vosu_proptest::vosu_proptest_config())]

    #[test]
    fn prop_generated_osu_patterns_match_the_pinned_engine(
        patterns in prop::collection::vec(pattern(), 4..10),
        version in prop::sample::select(&[5_u8, 7, 8, 14][..]),
        tick_rate in prop::sample::select(&[0.5, 1.0, 2.0, 3.5][..]),
        beat_len in 320..620_u16,
        spinner in 4200..7200_u16,
        rate in 50..201_u16,
        flags in 0..64_u8,
        reflection in 0..3_u8,
        deflate in 110..181_u8,
        batches in prop::collection::vec(1_usize..8, 3..=5),
    ) {
        let source = chart(version, tick_rate, beat_len, spinner, &patterns);
        let map = Beatmap::from_bytes(source.as_bytes()).unwrap();
        let difficulty = typed(mods(flags, reflection, deflate)).clock_rate(f64::from(rate) / 100.0);
        let label = format!("generated v{version} tick={tick_rate} rate={rate}/100 mods={flags:06b}");
        check_core_with_batches(&map, difficulty, &label, |_| batches);
    }
}

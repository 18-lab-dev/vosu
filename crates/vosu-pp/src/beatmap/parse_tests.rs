use proptest::prelude::*;
use rosu_pp::Beatmap;

use super::parse_beatmap_fast;
use crate::differential::REAL_MAPS;

fn compare_decode(bytes: &[u8]) -> Result<(), TestCaseError> {
    // Use the pinned rosu-map reader with rosu-pp's projection. Debug output
    // preserves signed zero and distinguishes all finite floating-point values.
    let expected = rosu_map::from_bytes::<Beatmap>(bytes).map_err(|error| error.to_string());
    let actual = parse_beatmap_fast(bytes);
    match (actual, expected) {
        (Ok(actual), Ok(expected)) => {
            prop_assert_eq!(format!("{actual:?}"), format!("{expected:?}"));
        }
        (actual, expected) => prop_assert_eq!(actual, expected),
    }
    Ok(())
}

/// Whether osu! keeps each line, recorded from `ppy.osu.Game.Rulesets.Mania` 2026.702.1, the
/// first release after the pinned revision.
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
        let decoded = parse_beatmap_fast(map.as_bytes()).unwrap();
        assert_eq!(decoded.hit_objects.len() == 2, kept, "{line:?}");
        compare_decode(map.as_bytes()).unwrap();
    }
}

/// Stars and pp of a perfect score from the same osu! release, whose long notes all use the
/// `end,sample` form of O2Jam conversions.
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
    for separator in [',', ':'] {
        let map = chart(separator);
        compare_decode(map.as_bytes()).unwrap();
        let engine = crate::LiveLazerEngine;
        let map = engine.parse(map.as_bytes()).unwrap();
        let config = crate::DifficultyConfig::default();
        let difficulty = engine.difficulty_data(&map, &config).unwrap();
        assert!((difficulty.stars - 3.874_865_884_555_615).abs() < 1e-9);
        let score = engine
            .create_score_from_attrs(&map, &difficulty, 1.0)
            .unwrap();
        let performance = engine
            .performance_data_from_attrs(&map, &config, &difficulty, score)
            .unwrap();
        assert!((performance.pp - 146.323_572_466_715_8).abs() < 1e-6);
    }
}

#[test]
fn positions_match_the_pinned_decoder_in_every_format() {
    let objects = "-90,200.75,1300,1,0\n600.5,-3.25,1600,1,0\n512.9,512.2,1700,1,0\n640,-50,1900,2,0,L|400.6:100.4|-20.5:900.9,1,150\n 40.5 ,100.5,2700,2,0,B| 200.25 : 300.5 |60:1e2,1,140\n131072,-131072,3000,1,0\n131073,0,3100,1,0\n0,1e9,3200,1,0\nNaN,0,3300,1,0\n10:20,5,3400,1,0\n60,60,3500,2,0,L|131073:0,1,50\n60,60,3600,2,0,L|NaN:0,1,50\n";
    for version in [3, 14, 127, 128, 129] {
        for mode in 0..4 {
            compare_decode(
                format!("osu file format v{version}\n[General]\nMode: {mode}\n[TimingPoints]\n0,500,4,1,0,100,1,0\n[HitObjects]\n{objects}").as_bytes(),
            )
            .unwrap();
        }
    }
}

#[test]
fn malformed_legacy_and_unicode_charts_match_pinned_decoder() {
    let raw = "osu file format v14\r\n[General]\r\nMode:0\r\n[Metadata]\r\nTitle:Käfer\r\n[Difficulty]\r\nStackLeniency:-0\r\nOverallDifficulty:8e0\r\n[TimingPoints]\r\n-0,500,4,1,0,100,1,0\r\n200,NaN,4,1,0,100,0,0\r\n[HitObjects]\r\n256,192,100,2,0,B|300:192|L|400:192|420:xxx,1,100\r\n128,192,200,2,0,B|160:128|240:192,1,100\r\n-0,192,300,1,0\r\n1e300,192,400,1,0\r\n32,192,1e300,1,0\r\n32,192,500,2,0,B|1e200:32,999999999,1e200\r\n";
    compare_decode(raw.as_bytes()).unwrap();
    let latin1: Vec<_> = raw
        .chars()
        .map(|ch| u8::try_from(u32::from(ch)).unwrap())
        .collect();
    compare_decode(&latin1).unwrap();
    for big_endian in [false, true] {
        let mut bytes = if big_endian {
            vec![0xFE, 0xFF]
        } else {
            vec![0xFF, 0xFE]
        };
        for word in raw.encode_utf16() {
            bytes.extend(if big_endian {
                word.to_be_bytes()
            } else {
                word.to_le_bytes()
            });
        }
        compare_decode(&bytes).unwrap();
        bytes.pop();
        compare_decode(&bytes).unwrap();
    }
    for suffix in [
        "[TimingPoint",
        "[TimingPoints]\n0,",
        "[HitObjects]\n32,192,600,2,0,B|",
        "[Unknown]\n256,192,600,1,0",
    ] {
        compare_decode(format!("{raw}{suffix}").as_bytes()).unwrap();
    }
}

proptest! {
    #![proptest_config(vosu_proptest::vosu_proptest_config())]

    #[test]
    fn prop_mutated_real_maps_match_pinned_decoder(
        fixture in 0usize..REAL_MAPS.len(),
        mutations in proptest::collection::vec((any::<u16>(), 0usize..24, prop_oneof![
            3 => proptest::collection::vec(b' '..=b'~', 0..12),
            1 => proptest::collection::vec(any::<u8>(), 0..12),
        ]), 1..5),
        whole_line in any::<bool>(),
        crlf in any::<bool>(),
    ) {
        let mut bytes = REAL_MAPS[fixture].to_vec();
        for (fraction, remove, replacement) in mutations {
            let mut start = usize::from(fraction) * bytes.len() / 65_536;
            let mut end = (start + remove).min(bytes.len());
            if whole_line {
                start = bytes[..start].iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
                end += bytes[end..].iter().position(|&b| b == b'\n').map_or(bytes.len() - end, |i| i + 1);
            }
            bytes.splice(start..end, replacement);
        }
        if crlf {
            let mut out = Vec::with_capacity(bytes.len());
            for (index, byte) in bytes.into_iter().enumerate() {
                if byte == b'\n' && (index == 0 || out.last() != Some(&b'\r')) {
                    out.push(b'\r');
                }
                out.push(byte);
            }
            bytes = out;
        }
        compare_decode(&bytes)?;
    }
}

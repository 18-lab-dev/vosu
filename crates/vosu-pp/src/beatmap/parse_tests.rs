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

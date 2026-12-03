use crate::Error as ApiError;
use serde::Serialize;
use vosu_adapter_support::fixed::fix_decimals_to;
use vosu_adapter_support::json::{push_str, write_str_content};
use vosu_osu_model::enums::{CountryCodes, Rulesets};
use vosu_osu_model::{js_json_number, safe_join};
pub(super) fn stream_companion_status(raw: i64, watching_replay: bool) -> i64 {
    match raw {
        2 => {
            if watching_replay {
                8
            } else {
                2
            }
        }
        1 | 4 => 16,
        7 | 14 | 17 | 18 => 32,
        _ => 1,
    }
}

pub(super) fn round4(value: f64) -> f64 {
    fix_decimals_to(value, 4).expect("four decimals are valid")
}

pub(super) fn country_name(value: i64) -> String {
    i32::try_from(value)
        .ok()
        .and_then(CountryCodes::from_value)
        .map(|country| format!("{country:?}").to_uppercase())
        .unwrap_or_default()
}

pub(super) fn ruleset_name(value: Option<i64>) -> Option<String> {
    value
        .and_then(|value| i32::try_from(value).ok())
        .and_then(Rulesets::from_value)
        .map(|mode| format!("{mode:?}").to_lowercase())
}

pub(super) fn bpm_text(minimum: f64, maximum: f64, common: f64) -> String {
    if minimum == maximum {
        js_number_text(maximum)
    } else {
        format!(
            "{}-{} ({})",
            js_number_text(js_round(minimum)),
            js_number_text(js_round(maximum)),
            js_number_text(js_round(common))
        )
    }
}

pub(super) fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

pub(super) fn js_number_text(value: f64) -> String {
    if value.is_nan() {
        "NaN".to_owned()
    } else if value == f64::INFINITY {
        "Infinity".to_owned()
    } else if value == f64::NEG_INFINITY {
        "-Infinity".to_owned()
    } else {
        js_json_number(value)
    }
}

pub(super) fn js_undefined(value: Option<&str>) -> &str {
    value.unwrap_or("undefined")
}

pub(super) fn grade_number(grade: &str) -> Option<i64> {
    match grade {
        "XH" => Some(0),
        "X" => Some(1),
        "SH" => Some(2),
        "S" => Some(3),
        "A" => Some(4),
        "B" => Some(5),
        "C" => Some(6),
        "D" => Some(7),
        "None" => Some(8),
        _ => None,
    }
}

pub(super) fn format_milliseconds(milliseconds: f64) -> String {
    let hours = pad_start_2(js_number_text((milliseconds / 3_600_000.0).floor()));
    let minutes = pad_start_2(js_number_text(
        ((milliseconds % 3_600_000.0) / 60_000.0).floor(),
    ));
    let seconds = pad_start_2(js_number_text(
        ((milliseconds % 60_000.0) / 1_000.0).floor(),
    ));
    let millis = js_number_text(milliseconds % 1_000.0);
    format!("{hours}:{minutes}:{seconds}.{millis}")
}

pub(super) fn map_time_projection(
    full: f64,
    first_object: i64,
    play_time: f64,
) -> (f64, String, f64) {
    (
        full,
        format_milliseconds(full - play_time),
        full - first_object as f64,
    )
}

pub(super) fn pad_start_2(value: String) -> String {
    if value.len() < 2 {
        format!("0{value}")
    } else {
        value
    }
}

pub(super) fn path_join(folder: Option<&str>, file: Option<&str>) -> String {
    safe_join([folder.unwrap_or_default(), file.unwrap_or_default()])
}

#[inline]
fn is_simple_segment(segment: &str, separator: char) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment
            .bytes()
            .any(|b| b == b'/' || b == b'\\' || (separator == '\\' && b == b':'))
}

#[inline]
fn trim_path(segment: &str) -> &str {
    segment.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// Writes `path_join(folder, file)` as a JSON string directly into `out`
/// without allocating on simple relative segments.
#[inline]
pub(super) fn push_path_join(out: &mut Vec<u8>, folder: Option<&str>, file: Option<&str>) {
    let folder = trim_path(folder.unwrap_or_default());
    let file = trim_path(file.unwrap_or_default());
    let separator = std::path::MAIN_SEPARATOR;
    if folder.is_empty() && file.is_empty() {
        out.extend_from_slice(b"\".\"");
        return;
    }
    if folder.is_empty() && is_simple_segment(file, separator) {
        push_str(out, file);
        return;
    }
    if file.is_empty() && is_simple_segment(folder, separator) {
        push_str(out, folder);
        return;
    }
    if is_simple_segment(folder, separator) && is_simple_segment(file, separator) {
        out.push(b'"');
        write_str_content(out, folder);
        if separator == '\\' {
            out.extend_from_slice(b"\\\\");
        } else {
            out.push(separator as u8);
        }
        write_str_content(out, file);
        out.push(b'"');
        return;
    }
    let fallback = safe_join([folder, file]);
    push_str(out, &fallback);
}

pub(super) fn encode_json(value: &impl Serialize) -> Result<String, ApiError> {
    String::from_utf8(encode_json_bytes(value)?)
        .map_err(|error| ApiError::serialization(error.to_string()))
}

pub(super) fn encode_json_bytes(value: &impl Serialize) -> Result<Vec<u8>, ApiError> {
    vosu_adapter_support::json::encode(value, 0)
        .map_err(|error| ApiError::serialization(error.to_string()))
}

#[derive(Serialize)]
pub(super) struct KeyOverlayWire {
    #[serde(rename = "Enabled")]
    enabled: bool,
    #[serde(rename = "K1Pressed")]
    k1_pressed: bool,
    #[serde(rename = "K1Count")]
    k1_count: i64,
    #[serde(rename = "K2Pressed")]
    k2_pressed: bool,
    #[serde(rename = "K2Count")]
    k2_count: i64,
    #[serde(rename = "M1Pressed")]
    m1_pressed: bool,
    #[serde(rename = "M1Count")]
    m1_count: i64,
    #[serde(rename = "M2Pressed")]
    m2_pressed: bool,
    #[serde(rename = "M2Count")]
    m2_count: i64,
}
impl KeyOverlayWire {
    pub(super) fn new(keys: &vosu_osu_model::source::OverlaySlots) -> Self {
        let slots = [keys.k1, keys.k2, keys.m1, keys.m2];
        let key = |index: usize| slots[index].as_ref();
        Self {
            enabled: true,
            k1_pressed: key(0).is_some_and(|key| key.is_pressed),
            k1_count: key(0).map_or(0, |key| key.count),
            k2_pressed: key(1).is_some_and(|key| key.is_pressed),
            k2_count: key(1).map_or(0, |key| key.count),
            m1_pressed: key(2).is_some_and(|key| key.is_pressed),
            m1_count: key(2).map_or(0, |key| key.count),
            m2_pressed: key(3).is_some_and(|key| key.is_pressed),
            m2_count: key(3).map_or(0, |key| key.count),
        }
    }
}

#[derive(Serialize)]
pub(super) struct ModsWire {
    #[serde(rename = "ModsXor1")]
    xor1: i64,
    #[serde(rename = "ModsXor2")]
    xor2: i64,
    #[serde(rename = "Value")]
    value: i64,
}

#[derive(Serialize)]
pub(super) struct LeaderboardMainWire {
    #[serde(rename = "IsLeaderboardVisible")]
    visible: bool,
    #[serde(rename = "Username")]
    username: String,
    #[serde(rename = "Score")]
    score: f64,
    #[serde(rename = "Combo")]
    combo: i64,
    #[serde(rename = "MaxCombo")]
    max_combo: i64,
    #[serde(rename = "Mods")]
    mods: ModsWire,
    #[serde(rename = "Hit300")]
    hit300: i64,
    #[serde(rename = "Hit100")]
    hit100: i64,
    #[serde(rename = "Hit50")]
    hit50: i64,
    #[serde(rename = "HitMiss")]
    hit_miss: i64,
    #[serde(rename = "Team")]
    team: i64,
    #[serde(rename = "Position")]
    position: i64,
    #[serde(rename = "IsPassing")]
    is_passing: bool,
}
impl LeaderboardMainWire {
    pub(super) fn from_state(
        visible: bool,
        player: &vosu_osu_model::source::LeaderboardPlayer,
    ) -> Self {
        Self {
            visible,
            username: player.name.to_string(),
            score: player.score,
            combo: player.combo,
            max_combo: player.max_combo,
            mods: ModsWire {
                xor1: -1,
                xor2: -1,
                value: player.mods.number,
            },
            hit300: player.judgements.great,
            hit100: player.judgements.ok,
            hit50: player.judgements.meh,
            hit_miss: player.judgements.miss,
            team: player.team,
            position: player.position,
            is_passing: player.is_passing,
        }
    }
}

#[derive(Serialize)]
pub(super) struct LeaderboardPlayerWire {
    #[serde(rename = "Username")]
    username: String,
    #[serde(rename = "Score")]
    score: f64,
    #[serde(rename = "Combo")]
    combo: i64,
    #[serde(rename = "MaxCombo")]
    max_combo: i64,
    #[serde(rename = "Mods")]
    mods: ModsWire,
    #[serde(rename = "Hit300")]
    hit300: i64,
    #[serde(rename = "Hit100")]
    hit100: i64,
    #[serde(rename = "Hit50")]
    hit50: i64,
    #[serde(rename = "HitMiss")]
    hit_miss: i64,
    #[serde(rename = "Team")]
    team: i64,
    #[serde(rename = "Position")]
    position: i64,
    #[serde(rename = "IsPassing")]
    is_passing: bool,
}
impl LeaderboardPlayerWire {
    pub(super) fn from_player(player: &crate::view::LeaderboardPlayer) -> Self {
        Self {
            username: player.name.clone(),
            score: player.score,
            combo: player.combo.current,
            max_combo: player.combo.max,
            mods: ModsWire {
                xor1: -1,
                xor2: -1,
                value: player.mods.number,
            },
            hit300: player.statistics.great,
            hit100: player.statistics.ok,
            hit50: player.statistics.meh,
            hit_miss: player.statistics.miss,
            team: player.team,
            position: player.position,
            is_passing: !player.is_failed,
        }
    }
}

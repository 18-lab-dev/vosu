use std::fmt::Write as _;
use std::path::Path;
use std::sync::{Arc, LazyLock};

use vosu_osu_model::safe_join;
use vosu_osu_model::states::{
    CalculateMods, HitErrorArray, KeyOverlayButton, KeypressButton, Mod, Statistics,
    TourneyManagerChatItem,
};

static EMPTY_TOURNEY_MESSAGES: LazyLock<Arc<[TourneyManagerChatItem]>> =
    LazyLock::new(|| Arc::from([]));
static EMPTY_KEY_OVERLAY: LazyLock<Arc<Vec<KeyOverlayButton>>> =
    LazyLock::new(|| Arc::new(Vec::new()));
static EMPTY_KEYPRESSES: LazyLock<Arc<Vec<KeypressButton>>> =
    LazyLock::new(|| Arc::new(Vec::new()));
static EMPTY_HIT_ERRORS: LazyLock<Arc<HitErrorArray>> =
    LazyLock::new(|| Arc::new(HitErrorArray::default()));

pub(super) fn empty_key_overlay_arc() -> Arc<Vec<KeyOverlayButton>> {
    Arc::clone(&EMPTY_KEY_OVERLAY)
}

pub(super) fn empty_keypresses_arc() -> Arc<Vec<KeypressButton>> {
    Arc::clone(&EMPTY_KEYPRESSES)
}

pub(super) fn empty_hit_errors_arc() -> Arc<HitErrorArray> {
    Arc::clone(&EMPTY_HIT_ERRORS)
}

pub(super) fn hit_errors_is_empty(errors: &HitErrorArray) -> bool {
    errors.all.is_empty()
        && errors.press.is_empty()
        && errors.release.is_empty()
        && errors.offsets.is_empty()
        && errors.key.is_none()
}

pub(super) fn tourney_messages_arc(
    messages: &[TourneyManagerChatItem],
) -> Arc<[TourneyManagerChatItem]> {
    if messages.is_empty() {
        Arc::clone(&EMPTY_TOURNEY_MESSAGES)
    } else {
        Arc::from(messages)
    }
}

pub(super) fn assign_str(dst: &mut String, src: &str) {
    if dst.as_str() != src {
        dst.clear();
        dst.push_str(src);
    }
}

/// A lazer client's game folder: its data folder (where `client.realm`
/// lives, `storage.ini` redirection applied), the parent of the `files`
/// store the client reports. Empty until the client reports it; the
/// instance root only when the reported store has no parent folder.
pub(super) fn lazer_data_folder(memory_files: &str, instance_root: &Path) -> String {
    if memory_files.is_empty() {
        return String::new();
    }
    match Path::new(memory_files).parent() {
        Some(data) if !data.as_os_str().is_empty() => data.to_string_lossy().into_owned(),
        _ => instance_root.to_string_lossy().into_owned(),
    }
}

pub(super) fn copy_mods(dst: &mut CalculateMods, src: &CalculateMods) {
    if dst == src {
        return;
    }
    assign_str(&mut dst.checksum, &src.checksum);
    dst.number = src.number;
    assign_str(&mut dst.name, &src.name);
    dst.array.clone_from(&src.array);
    dst.rate = src.rate;
}

/// Fast path for `safe_join([raw])` on plain single-component names (no leading/trailing
/// whitespace or BOM, no path separators or drive colons, not empty/`.`/`..`).
pub(super) fn assign_safe_single(dst: &mut String, raw: &str) {
    let simple = !raw.is_empty()
        && raw != "."
        && raw != ".."
        && !raw.starts_with(|c: char| c.is_whitespace() || c == '\u{feff}')
        && !raw.ends_with(|c: char| c.is_whitespace() || c == '\u{feff}')
        && !raw.bytes().any(|b| matches!(b, b'/' | b'\\' | b':'));
    if simple {
        assign_str(dst, raw);
    } else {
        let joined = safe_join([raw]);
        assign_str(dst, &joined);
    }
}

pub(super) fn state_key_matches(
    existing: &str,
    checksum: &str,
    mode: i64,
    mods_checksum: &str,
) -> bool {
    let Some(rest) = existing.strip_prefix(checksum) else {
        return false;
    };
    let Some(rest) = rest.strip_prefix(':') else {
        return false;
    };
    let Some(rest) = rest.strip_suffix(mods_checksum) else {
        return false;
    };
    let Some(mode_str) = rest.strip_suffix(':') else {
        return false;
    };
    let mut buf = [0_u8; 24];
    mode_str == format_i64_stack(mode, &mut buf)
}

pub(super) fn write_state_key(dst: &mut String, checksum: &str, mode: i64, mods_checksum: &str) {
    if state_key_matches(dst, checksum, mode, mods_checksum) {
        return;
    }
    dst.clear();
    let _ = write!(dst, "{checksum}:{mode}:{mods_checksum}");
}

fn format_i64_stack(value: i64, buf: &mut [u8; 24]) -> &str {
    let negative = value < 0;
    let mut n = value.unsigned_abs();
    let mut pos = buf.len();
    loop {
        pos -= 1;
        buf[pos] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    if negative {
        pos -= 1;
        buf[pos] = b'-';
    }
    std::str::from_utf8(&buf[pos..]).expect("ASCII decimal digits")
}

/// Allocation-free equivalent of `vosu_osu_model::calculate_grade`, returning the
/// static rank string directly so reducer updates can reuse existing `String` capacity.
pub(super) fn grade_str(
    is_lazer: bool,
    mods: &[Mod],
    mode: i32,
    accuracy_percent: f64,
    hits: &Statistics,
) -> &'static str {
    let silver = mods
        .iter()
        .any(|m| matches!(m.acronym.as_str(), "FL" | "HD"));
    let top = |x: &'static str, normal: &'static str| if silver { x } else { normal };
    let accuracy = accuracy_percent / 100.0;
    if is_lazer {
        match mode {
            0 | 1 | 3 => {
                if accuracy == 1.0 {
                    top("XH", "X")
                } else if accuracy >= 0.95 && (mode == 3 || hits.miss == 0) {
                    top("SH", "S")
                } else if accuracy >= 0.9 {
                    "A"
                } else if accuracy >= 0.8 {
                    "B"
                } else if accuracy >= 0.7 {
                    "C"
                } else {
                    "D"
                }
            }
            2 => {
                if accuracy == 1.0 {
                    top("XH", "X")
                } else if accuracy >= 0.98 {
                    top("SH", "S")
                } else if accuracy >= 0.94 {
                    "A"
                } else if accuracy >= 0.9 {
                    "B"
                } else if accuracy >= 0.85 {
                    "C"
                } else {
                    "D"
                }
            }
            _ => "",
        }
    } else {
        match mode {
            0 | 1 => {
                let total = hits.great + hits.ok + hits.meh + hits.miss;
                if total == 0 {
                    top("XH", "X")
                } else {
                    let r300 = hits.great as f64 / total as f64;
                    let r50 = hits.meh as f64 / total as f64;
                    if r300 == 1.0 {
                        top("XH", "X")
                    } else if r300 > 0.9 && r50 < 0.01 && hits.miss == 0 {
                        top("SH", "S")
                    } else if (r300 > 0.8 && hits.miss == 0) || r300 > 0.9 {
                        "A"
                    } else if (r300 > 0.7 && hits.miss == 0) || r300 > 0.8 {
                        "B"
                    } else if r300 > 0.6 {
                        "C"
                    } else {
                        "D"
                    }
                }
            }
            2 => {
                if accuracy == 1.0 {
                    top("XH", "X")
                } else if accuracy > 0.98 {
                    top("SH", "S")
                } else if accuracy > 0.94 {
                    "A"
                } else if accuracy > 0.9 {
                    "B"
                } else if accuracy > 0.85 {
                    "C"
                } else {
                    "D"
                }
            }
            3 => {
                if accuracy == 1.0 {
                    top("XH", "X")
                } else if accuracy > 0.95 {
                    top("SH", "S")
                } else if accuracy > 0.9 {
                    "A"
                } else if accuracy > 0.8 {
                    "B"
                } else if accuracy > 0.7 {
                    "C"
                } else {
                    "D"
                }
            }
            _ => "",
        }
    }
}

pub(super) fn set_grade(
    dst: &mut String,
    is_lazer: bool,
    mods: &[Mod],
    mode: i32,
    accuracy_percent: f64,
    hits: &Statistics,
) {
    assign_str(dst, grade_str(is_lazer, mods, mode, accuracy_percent, hits));
}

pub(super) fn update_gameplay_grades(
    gameplay: &mut super::GameplayState,
    is_lazer: bool,
    object_count: i64,
) {
    let mode = gameplay.mode as i32;
    let current = grade_str(
        is_lazer,
        &gameplay.mods.array,
        mode,
        gameplay.accuracy,
        &gameplay.statistics,
    );
    assign_str(&mut gameplay.grade_current, current);
    if is_lazer || !matches!(mode, 0 | 1) {
        // Lazer and stable catch/mania grades depend only on accuracy/miss/mods, never `great`.
        assign_str(&mut gameplay.grade_expected, current);
        return;
    }
    let st = &gameplay.statistics;
    let remaining = (object_count - st.great - st.good - st.ok - st.meh - st.miss).max(0);
    if remaining == 0 {
        assign_str(&mut gameplay.grade_expected, current);
        return;
    }
    let silver = gameplay
        .mods
        .array
        .iter()
        .any(|m| matches!(m.acronym.as_str(), "FL" | "HD"));
    let expected =
        stable_standard_or_taiko_grade(silver, st.great + remaining, st.ok, st.meh, st.miss);
    assign_str(&mut gameplay.grade_expected, expected);
}

fn stable_standard_or_taiko_grade(
    silver: bool,
    great: i64,
    ok: i64,
    meh: i64,
    miss: i64,
) -> &'static str {
    let top = |x: &'static str, normal: &'static str| if silver { x } else { normal };
    let total = great + ok + meh + miss;
    if total == 0 {
        return top("XH", "X");
    }
    let r300 = great as f64 / total as f64;
    let r50 = meh as f64 / total as f64;
    if r300 == 1.0 {
        top("XH", "X")
    } else if r300 > 0.9 && r50 < 0.01 && miss == 0 {
        top("SH", "S")
    } else if (r300 > 0.8 && miss == 0) || r300 > 0.9 {
        "A"
    } else if (r300 > 0.7 && miss == 0) || r300 > 0.8 {
        "B"
    } else if r300 > 0.6 {
        "C"
    } else {
        "D"
    }
}

pub(super) fn apply_lazer_keys(
    gameplay: &mut super::GameplayState,
    keys: &[KeyOverlayButton],
    play_time: f64,
) {
    let identities_match = gameplay.keypress_identity_mode == Some(gameplay.keypress_mode)
        && keys.len() == gameplay.keypresses.len()
        && keys
            .iter()
            .zip(&gameplay.keypresses)
            .all(|(current, previous)| {
                Arc::ptr_eq(&current.name, &previous.name) || current.name == previous.name
            });
    if identities_match {
        let mut changed = false;
        for (incoming, existing) in keys.iter().zip(gameplay.keypresses.iter_mut()) {
            let (is_pressed, count) = sanitize_key(incoming);
            if existing.is_pressed != is_pressed {
                if is_pressed {
                    existing.pressed_at = Some(play_time);
                } else {
                    existing.released_at = Some(play_time);
                }
                existing.is_pressed = is_pressed;
                changed = true;
            }
            if existing.count != count {
                existing.count = count;
                changed = true;
            }
        }
        if !changed {
            return;
        }
    } else {
        gameplay.keypresses.clear();
        gameplay.keypresses.reserve(keys.len());
        for incoming in keys {
            let (is_pressed, count) = sanitize_key(incoming);
            gameplay.keypresses.push(KeypressButton {
                name: Arc::clone(&incoming.name),
                is_pressed,
                count,
                pressed_at: is_pressed.then_some(play_time),
                released_at: None,
            });
        }
        gameplay.keypress_identity_mode = Some(gameplay.keypress_mode);
    }
    update_overlay_in_place(&mut gameplay.key_overlay, keys);
}

pub(super) fn mania_fallback_columns(cs: Option<f64>, mods: &[Mod]) -> f64 {
    let mut columns = cs.unwrap_or(0.0);
    let mut dual = false;
    for entry in mods {
        if entry.acronym == "DS" {
            dual = true;
        } else if let Some(count) = entry
            .acronym
            .strip_suffix('K')
            .and_then(|value| value.parse::<u8>().ok())
            .filter(|count| (1..=10).contains(count))
        {
            columns = f64::from(count);
        }
    }
    columns * if dual { 2.0 } else { 1.0 }
}

fn sanitize_key(key: &KeyOverlayButton) -> (bool, i64) {
    if (0..=1_000_000).contains(&key.count) {
        (key.is_pressed, key.count)
    } else {
        (false, 0)
    }
}

pub(super) fn update_overlay_in_place(dst: &mut Vec<KeyOverlayButton>, src: &[KeyOverlayButton]) {
    let same_names = dst.len() == src.len()
        && dst.iter().zip(src).all(|(existing, incoming)| {
            Arc::ptr_eq(&existing.name, &incoming.name) || existing.name == incoming.name
        });
    if same_names {
        for (existing, incoming) in dst.iter_mut().zip(src) {
            let (is_pressed, count) = sanitize_key(incoming);
            existing.is_pressed = is_pressed;
            existing.count = count;
        }
    } else {
        dst.clear();
        dst.reserve(src.len());
        for incoming in src {
            let (is_pressed, count) = sanitize_key(incoming);
            dst.push(KeyOverlayButton {
                name: Arc::clone(&incoming.name),
                is_pressed,
                count,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vosu_osu_model::{calculate_grade, empty_statistics};

    #[test]
    fn grade_str_matches_model_calculate_grade_across_modes_and_thresholds() {
        let mod_sets: [&[Mod]; 3] = [
            &[],
            &[Mod {
                acronym: "HD".into(),
                settings: None,
            }],
            &[Mod {
                acronym: "FL".into(),
                settings: None,
            }],
        ];
        let hit_cases = [
            empty_statistics(),
            Statistics {
                great: 100,
                ..empty_statistics()
            },
            Statistics {
                great: 91,
                ok: 9,
                ..empty_statistics()
            },
            Statistics {
                great: 91,
                ok: 8,
                meh: 1,
                ..empty_statistics()
            },
            Statistics {
                great: 91,
                ok: 8,
                miss: 1,
                ..empty_statistics()
            },
            Statistics {
                great: 81,
                ok: 19,
                ..empty_statistics()
            },
            Statistics {
                great: 71,
                ok: 29,
                ..empty_statistics()
            },
            Statistics {
                great: 61,
                ok: 39,
                ..empty_statistics()
            },
            Statistics {
                great: 50,
                miss: 50,
                ..empty_statistics()
            },
        ];
        for is_lazer in [false, true] {
            for mods in mod_sets {
                for mode in -1..=4 {
                    for acc in [
                        0.0,
                        60.0,
                        70.0,
                        70.1,
                        80.0,
                        80.1,
                        85.0,
                        85.1,
                        90.0,
                        90.1,
                        94.0,
                        94.1,
                        95.0,
                        95.1,
                        98.0,
                        98.1,
                        100.0,
                        f64::NAN,
                    ] {
                        for hits in &hit_cases {
                            assert_eq!(
                                grade_str(is_lazer, mods, mode, acc, hits),
                                calculate_grade(is_lazer, mods, mode, acc, hits),
                                "is_lazer={is_lazer} mode={mode} acc={acc} hits={hits:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn assign_safe_single_matches_safe_join_on_simple_and_tricky_inputs() {
        let mut buf = String::from("prior");
        for input in [
            "",
            ".",
            "..",
            "trace-skin",
            "My Cool Skin",
            " leading",
            "trailing ",
            "\u{feff}bom",
            "a/b",
            r"a\b",
            "C:foo",
            "CON:test",
            "日本語スキン",
        ] {
            assign_safe_single(&mut buf, input);
            assert_eq!(buf, safe_join([input]), "input={input:?}");
        }
    }

    #[test]
    fn state_key_matches_handles_colons_and_negative_modes() {
        for checksum in ["", "abc", "a:b:c"] {
            for mode in [i64::MIN, -1, 0, 1, 2, 3, i64::MAX] {
                for mods in ["", "HD", "a:b"] {
                    let expected = format!("{checksum}:{mode}:{mods}");
                    assert!(state_key_matches(&expected, checksum, mode, mods));
                    assert!(!state_key_matches(&expected, checksum, mode ^ 1, mods));
                    let mut rendered = String::from("old");
                    write_state_key(&mut rendered, checksum, mode, mods);
                    assert_eq!(rendered, expected);
                }
            }
        }
    }

    #[test]
    fn settings_state_eq_handles_shared_and_distinct_arcs() {
        let a = super::super::SettingsState::default();
        let b = a.clone();
        assert_eq!(a, b);
        let c = super::super::SettingsState {
            values: Arc::new((*a.values).clone()),
        };
        assert_eq!(a, c);
        let mut modified = (*a.values).clone();
        modified.insert("groupType".into(), serde_json::json!(99));
        let d = super::super::SettingsState {
            values: Arc::new(modified),
        };
        assert_ne!(a, d);
    }

    #[test]
    fn update_gameplay_grades_matches_model_calculate_grade() {
        for is_lazer in [false, true] {
            for mode in 0..=3 {
                for object_count in [0_i64, 5, 50, 200] {
                    let mut gp = super::super::GameplayState {
                        mode,
                        accuracy: 92.5,
                        statistics: Statistics {
                            great: 10,
                            ok: 2,
                            meh: 1,
                            miss: 0,
                            ..empty_statistics()
                        },
                        ..super::super::GameplayState::default()
                    };
                    update_gameplay_grades(&mut gp, is_lazer, object_count);
                    let expected_current = calculate_grade(
                        is_lazer,
                        &gp.mods.array,
                        mode as i32,
                        gp.accuracy,
                        &gp.statistics,
                    );
                    let mut proj = gp.statistics.clone();
                    proj.great +=
                        (object_count - proj.great - proj.good - proj.ok - proj.meh - proj.miss)
                            .max(0);
                    let expected_max =
                        calculate_grade(is_lazer, &gp.mods.array, mode as i32, gp.accuracy, &proj);
                    assert_eq!(gp.grade_current, expected_current);
                    assert_eq!(gp.grade_expected, expected_max);
                }
            }
        }
    }
}

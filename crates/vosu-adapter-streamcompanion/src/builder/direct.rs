//! Single-pass direct CBOR -> JSON wire writer for unfiltered streamCompanion `/json/sc`.
//! Borrows every string and array straight from `CapturedSelection` with zero
//! Serde deserialization, zero `BTreeMap`s, and zero intermediate float copies.

use vosu_adapter_support::{
    fixed::fix_decimals,
    json::{Serde, Wire, push_js_number, push_str, write_i64, write_str_content},
};
use vosu_osu_model::{
    JsNumberBuffer,
    enums::{CountryCodes, Rulesets},
    states::Statistics,
    to_legacy_hits,
};
use vosu_plugin_api::CborValue;
use vosu_surface::state::CapturedSelection;

use super::{
    parse::{LeaderboardEntryRef, ScParsed, as_f64, parse_leaderboard_slot},
    wire::{
        write_bpm_text, write_debug_name, write_double_escaped, write_milliseconds,
    },
};
use crate::{
    Error as ApiError,
    chart::ChartFacts,
    helpers::{grade_number, js_undefined, push_path_join, round4, stream_companion_status},
};

pub(crate) fn parse_capture(capture: &CapturedSelection) -> Result<ScParsed<'_>, ApiError> {
    ScParsed::parse(capture)
}

#[cfg(test)]
pub(crate) fn encode_capture(
    capture: &CapturedSelection,
    chart: Option<&ChartFacts>,
) -> Result<Vec<u8>, ApiError> {
    ScParsed::parse(capture)?.encode(chart)
}

fn write_f64_cbor_array(out: &mut Vec<u8>, items: &[CborValue], ptr: &str) -> Result<(), ApiError> {
    if items.is_empty() {
        out.extend_from_slice(b"[]");
        return Ok(());
    }
    const STAGE_CAP: usize = 4096;
    const MAX_ELEM: usize = 36;
    let mut stage = [0_u8; STAGE_CAP];
    let mut buf = JsNumberBuffer::new();
    stage[0] = b'[';
    let first = match &items[0] {
        CborValue::Float(n) => *n,
        other => as_f64(other, ptr)?,
    };
    let mut pos = 1 + buf.format_json_fixed((&mut stage[1..33]).try_into().unwrap(), first);
    let mut chunks = items[1..].chunks_exact(4);
    for chunk in &mut chunks {
        if pos > STAGE_CAP - 4 * MAX_ELEM {
            out.extend_from_slice(&stage[..pos]);
            pos = 0;
        }
        let vals = match (&chunk[0], &chunk[1], &chunk[2], &chunk[3]) {
            (
                CborValue::Float(a),
                CborValue::Float(b),
                CborValue::Float(c),
                CborValue::Float(d),
            ) => [*a, *b, *c, *d],
            _ => [
                as_f64(&chunk[0], ptr)?,
                as_f64(&chunk[1], ptr)?,
                as_f64(&chunk[2], ptr)?,
                as_f64(&chunk[3], ptr)?,
            ],
        };
        for val in vals {
            let slot: &mut [u8; 33] = (&mut stage[pos..pos + 33]).try_into().unwrap();
            slot[0] = b',';
            pos += 1 + buf.format_json_fixed((&mut slot[1..]).try_into().unwrap(), val);
        }
    }
    for item in chunks.remainder() {
        if pos > STAGE_CAP - MAX_ELEM {
            out.extend_from_slice(&stage[..pos]);
            pos = 0;
        }
        let val = match item {
            CborValue::Float(n) => *n,
            other => as_f64(other, ptr)?,
        };
        let slot: &mut [u8; 33] = (&mut stage[pos..pos + 33]).try_into().unwrap();
        slot[0] = b',';
        pos += 1 + buf.format_json_fixed((&mut slot[1..]).try_into().unwrap(), val);
    }
    stage[pos] = b']';
    pos += 1;
    out.extend_from_slice(&stage[..pos]);
    Ok(())
}

#[inline]
fn push_joined_parts(out: &mut Vec<u8>, parts: &[&str]) {
    out.push(b'"');
    for part in parts {
        write_str_content(out, part);
    }
    out.push(b'"');
}

fn push_escaped_leaderboard_entry(
    out: &mut Vec<u8>,
    visible: Option<bool>,
    p: &LeaderboardEntryRef<'_>,
) {
    let bool_text = |v: bool| if v { &b"true"[..] } else { &b"false"[..] };
    out.push(b'{');
    if let Some(vis) = visible {
        out.extend_from_slice(b"\\\"IsLeaderboardVisible\\\":");
        out.extend_from_slice(bool_text(vis));
        out.push(b',');
    }
    out.extend_from_slice(b"\\\"Username\\\":");
    write_double_escaped(out, p.name);
    out.extend_from_slice(b",\\\"Score\\\":");
    push_js_number(out, p.score);
    out.extend_from_slice(b",\\\"Combo\\\":");
    write_i64(out, p.combo);
    out.extend_from_slice(b",\\\"MaxCombo\\\":");
    write_i64(out, p.max_combo);
    out.extend_from_slice(
        b",\\\"Mods\\\":{\\\"ModsXor1\\\":-1,\\\"ModsXor2\\\":-1,\\\"Value\\\":",
    );
    write_i64(out, p.mods_number);
    out.extend_from_slice(b"},\\\"Hit300\\\":");
    write_i64(out, p.hits.great);
    out.extend_from_slice(b",\\\"Hit100\\\":");
    write_i64(out, p.hits.ok);
    out.extend_from_slice(b",\\\"Hit50\\\":");
    write_i64(out, p.hits.meh);
    out.extend_from_slice(b",\\\"HitMiss\\\":");
    write_i64(out, p.hits.miss);
    out.extend_from_slice(b",\\\"Team\\\":");
    write_i64(out, p.team);
    out.extend_from_slice(b",\\\"Position\\\":");
    write_i64(out, p.position);
    out.extend_from_slice(b",\\\"IsPassing\\\":");
    out.extend_from_slice(bool_text(p.passing));
    out.push(b'}');
}

impl ScParsed<'_> {
    pub(crate) fn encode(&self, parsed: Option<&ChartFacts>) -> Result<Vec<u8>, ApiError> {
        let mut out = Vec::with_capacity(
            3 * 1024 + 256 * self.leaderboard.len() + 8 * self.hit_errors.len(),
        );
        self.write_document(&mut out, parsed)?;
        Ok(out)
    }

    fn write_document(
        &self,
        out: &mut Vec<u8>,
        parsed: Option<&ChartFacts>,
    ) -> Result<(), ApiError> {
        let raw_status = self.raw_status;
        let status = stream_companion_status(raw_status, self.watching_replay);
        let current_mode = match raw_status {
            2 => self.play_mode,
            7 => self.result_mode,
            _ => self.selection_mode,
        };
        let hits = to_legacy_hits(
            self.play_mode.unwrap_or_default() as i32,
            &Statistics {
                miss: self.judgements.miss,
                meh: self.judgements.meh,
                ok: self.judgements.ok,
                good: self.judgements.good,
                great: self.judgements.great,
                perfect: self.judgements.perfect,
                small_tick_miss: self.small_tick_miss,
                small_tick_hit: self.small_tick_hit,
                large_tick_miss: self.large_tick_miss,
                large_tick_hit: self.large_tick_hit,
                large_bonus: self.large_bonus,
                ..vosu_osu_model::empty_statistics()
            },
        );

        let has_user = self.profile_id.is_some();
        let raw_login_status = self.profile_user_status;
        let artist = js_undefined(self.artist);
        let artist_original = js_undefined(self.artist_unicode);
        let title = js_undefined(self.title);
        let title_original = js_undefined(self.title_unicode);
        let difficulty = js_undefined(self.version);

        let original = parsed.map(|map| &map.original);
        let converted = parsed.map(|map| &map.converted);
        let map_difficulty = parsed.map(|map| &map.difficulty);
        let bpm = parsed.map(|map| map.bpm).unwrap_or_default();
        let times = parsed.map(|map| map.times).unwrap_or_default();
        let objects = parsed.map(|map| map.objects).unwrap_or_default();

        let common_bpm = round4(bpm.common);
        let max_bpm = round4(bpm.maximum);
        let min_bpm = round4(bpm.minimum);
        let first_object = i64::from(times.first_object);
        let play_time = self.play_time;
        let full = times.full;
        let skin = vosu_adapter_support::skin_folder(self.is_lazer, self.skin_folder);

        let pp90 = fix_decimals(self.pp_acc[0]);
        let pp95 = fix_decimals(self.pp_acc[1]);
        let pp96 = fix_decimals(self.pp_acc[2]);
        let pp97 = fix_decimals(self.pp_acc[3]);
        let pp98 = fix_decimals(self.pp_acc[4]);
        let pp99 = fix_decimals(self.pp_acc[5]);
        let pp100 = fix_decimals(self.pp_acc[6]);

        out.extend_from_slice(b"{\"osuIsRunning\":1,\"chatIsEnabled\":");
        write_i64(out, i64::from(self.chat_status > 0));
        out.extend_from_slice(b",\"ingameInterfaceIsEnabled\":");
        write_i64(out, i64::from(self.interface_visible));
        out.extend_from_slice(b",\"isBreakTime\":0,\"banchoIsConnected\":");
        write_i64(out, i64::from(raw_login_status == Some(65_793)));
        if let Some(id) = self.profile_id {
            out.extend_from_slice(b",\"banchoId\":");
            write_i64(out, id);
        }
        if has_user && let Some(name) = self.profile_name {
            out.extend_from_slice(b",\"banchoUsername\":");
            push_str(out, name);
        }
        if let Some(st) = raw_login_status {
            out.extend_from_slice(b",\"banchoStatus\":");
            write_i64(out, st);
        }
        out.extend_from_slice(b",\"banchoCountry\":");
        match if has_user {
            self.profile_country_code
                .and_then(|n| i32::try_from(n).ok())
                .and_then(CountryCodes::from_value)
        } else {
            None
        } {
            Some(country) => write_debug_name(out, &country, true)
                .map_err(|e| ApiError::serialization(e.to_string()))?,
            None => out.extend_from_slice(b"\"\""),
        }
        if let Some(v) = self.artist {
            out.extend_from_slice(b",\"artistRoman\":");
            push_str(out, v);
        }
        if let Some(v) = self.artist_unicode {
            out.extend_from_slice(b",\"artistUnicode\":");
            push_str(out, v);
        }
        if let Some(v) = self.title {
            out.extend_from_slice(b",\"titleRoman\":");
            push_str(out, v);
        }
        if let Some(v) = self.title_unicode {
            out.extend_from_slice(b",\"titleUnicode\":");
            push_str(out, v);
        }
        out.extend_from_slice(b",\"mapArtistTitle\":");
        push_joined_parts(out, &[artist, " - ", title]);
        out.extend_from_slice(b",\"mapArtistTitleUnicode\":");
        push_joined_parts(out, &[artist_original, " - ", title_original]);
        if let Some(v) = self.version {
            out.extend_from_slice(b",\"diffName\":");
            push_str(out, v);
        }
        out.extend_from_slice(b",\"mapDiff\":");
        push_joined_parts(out, &["[", difficulty, "]"]);
        if let Some(v) = self.mapper {
            out.extend_from_slice(b",\"creator\":");
            push_str(out, v);
        }
        out.extend_from_slice(b",\"liveStarRating\":");
        push_js_number(out, fix_decimals(self.live_stars));
        out.extend_from_slice(b",\"mStars\":");
        push_js_number(
            out,
            fix_decimals(map_difficulty.map_or(0.0, |value| value.stars)),
        );
        out.extend_from_slice(b",\"ar\":");
        push_js_number(
            out,
            fix_decimals(original.map_or(0.0, |value| value.approach_rate)),
        );
        out.extend_from_slice(b",\"mAR\":");
        push_js_number(
            out,
            fix_decimals(converted.map_or(0.0, |value| value.approach_rate)),
        );
        out.extend_from_slice(b",\"od\":");
        push_js_number(
            out,
            fix_decimals(original.map_or(0.0, |value| value.overall_difficulty)),
        );
        out.extend_from_slice(b",\"mOD\":");
        push_js_number(
            out,
            fix_decimals(converted.map_or(0.0, |value| value.overall_difficulty)),
        );
        out.extend_from_slice(b",\"cs\":");
        push_js_number(
            out,
            fix_decimals(original.map_or(0.0, |value| value.circle_size)),
        );
        out.extend_from_slice(b",\"mCS\":");
        push_js_number(
            out,
            fix_decimals(converted.map_or(0.0, |value| value.circle_size)),
        );
        out.extend_from_slice(b",\"hp\":");
        push_js_number(
            out,
            fix_decimals(original.map_or(0.0, |value| value.drain_rate)),
        );
        out.extend_from_slice(b",\"mHP\":");
        push_js_number(
            out,
            fix_decimals(converted.map_or(0.0, |value| value.drain_rate)),
        );
        out.extend_from_slice(b",\"currentBpm\":");
        push_js_number(out, round4(self.current_bpm));
        out.extend_from_slice(b",\"bpm\":");
        push_js_number(out, common_bpm);
        out.extend_from_slice(b",\"mainBpm\":");
        push_js_number(out, common_bpm);
        out.extend_from_slice(b",\"maxBpm\":");
        push_js_number(out, max_bpm);
        out.extend_from_slice(b",\"minBpm\":");
        push_js_number(out, min_bpm);
        out.extend_from_slice(b",\"mMainBpm\":");
        push_js_number(out, common_bpm);
        out.extend_from_slice(b",\"mMaxBpm\":");
        push_js_number(out, max_bpm);
        out.extend_from_slice(b",\"mMinBpm\":");
        push_js_number(out, min_bpm);
        out.extend_from_slice(b",\"mBpm\":\"");
        write_bpm_text(out, bpm.minimum, bpm.maximum, bpm.common)
            .map_err(|e| ApiError::serialization(e.to_string()))?;
        out.push(b'"');
        if let Some(v) = self.checksum {
            out.extend_from_slice(b",\"md5\":");
            push_str(out, v);
        }
        if let Some(mode) = current_mode
            .and_then(|value| i32::try_from(value).ok())
            .and_then(Rulesets::from_value)
        {
            out.extend_from_slice(b",\"gameMode\":");
            write_debug_name(out, &mode, false)
                .map_err(|e| ApiError::serialization(e.to_string()))?;
        }
        if let Some(m) = current_mode {
            out.extend_from_slice(b",\"mode\":");
            write_i64(out, m);
        }
        out.extend_from_slice(b",\"time\":");
        push_js_number(out, play_time / 1_000.0);
        out.extend_from_slice(b",\"previewtime\":");
        write_i64(out, i64::from(times.preview));
        out.extend_from_slice(b",\"totaltime\":");
        push_js_number(out, full);
        out.extend_from_slice(b",\"timeLeft\":\"");
        write_milliseconds(out, full - play_time)
            .map_err(|e| ApiError::serialization(e.to_string()))?;
        out.extend_from_slice(b"\",\"drainingtime\":");
        push_js_number(out, full - first_object as f64);
        if let Some(v) = self.mp3_length {
            out.extend_from_slice(b",\"totalAudioTime\":");
            push_js_number(out, v);
        }
        out.extend_from_slice(b",\"firstHitObjectTime\":");
        write_i64(out, first_object);
        if let Some(v) = self.map_id {
            out.extend_from_slice(b",\"mapid\":");
            write_i64(out, v);
        }
        if let Some(v) = self.mapset_id {
            out.extend_from_slice(b",\"mapsetid\":");
            write_i64(out, v);
        }
        out.extend_from_slice(b",\"mapStrains\":");
        if let Some(map) = parsed {
            Serde(&map.strains)
                .write_wire(out)
                .map_err(|e| ApiError::serialization(e.to_string()))?;
        } else {
            out.extend_from_slice(b"{}");
        }
        out.extend_from_slice(b",\"mapBreaks\":");
        if let Some(map) = parsed {
            Serde(map.breaks.as_slice())
                .write_wire(out)
                .map_err(|e| ApiError::serialization(e.to_string()))?;
        } else {
            out.extend_from_slice(b"[]");
        }
        out.extend_from_slice(b",\"mapKiaiPoints\":[],\"mapPosition\":\"");
        write_milliseconds(out, play_time).map_err(|e| ApiError::serialization(e.to_string()))?;
        out.extend_from_slice(b"\",\"mapTimingPoints\":[");
        if let Some(map) = parsed {
            for (index, point) in map.timing_points.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                out.extend_from_slice(b"{\"startTime\":");
                push_js_number(
                    out,
                    if point.start_time == 0.0 || point.start_time.is_nan() {
                        0.0
                    } else {
                        point.start_time
                    },
                );
                out.extend_from_slice(b",\"beatLength\":");
                push_js_number(out, point.beat_length);
                out.push(b'}');
            }
        }
        out.extend_from_slice(b"],\"sliders\":");
        write_i64(out, i64::from(objects.sliders));
        out.extend_from_slice(b",\"circles\":");
        write_i64(out, i64::from(objects.circles));
        out.extend_from_slice(b",\"spinners\":");
        write_i64(out, i64::from(objects.spinners));
        out.extend_from_slice(b",\"maxCombo\":");
        write_i64(out, parsed.map_or(0, |map| i64::from(map.difficulty.max_combo)));
        if let Some(v) = self.audio {
            out.extend_from_slice(b",\"mp3Name\":");
            push_str(out, v);
        }
        if let Some(v) = self.beatmap_file {
            out.extend_from_slice(b",\"osuFileName\":");
            push_str(out, v);
        }
        if let Some(v) = self.background {
            out.extend_from_slice(b",\"backgroundImageFileName\":");
            push_str(out, v);
        }
        out.extend_from_slice(b",\"osuFileLocation\":");
        push_path_join(out, self.beatmap_folder, self.beatmap_file);
        out.extend_from_slice(b",\"backgroundImageLocation\":");
        push_path_join(out, self.beatmap_folder, self.background);
        out.extend_from_slice(b",\"retries\":");
        write_i64(out, self.retries);
        out.extend_from_slice(b",\"username\":");
        push_str(out, self.player_name);
        out.extend_from_slice(b",\"score\":");
        push_js_number(out, self.score);
        out.extend_from_slice(b",\"playerHp\":");
        push_js_number(out, self.health_raw.normal);
        out.extend_from_slice(b",\"playerHpSmooth\":");
        push_js_number(out, self.health_raw.smooth);
        out.extend_from_slice(b",\"combo\":");
        write_i64(out, self.combo.current);
        out.extend_from_slice(b",\"currentMaxCombo\":");
        write_i64(out, self.combo.max);
        out.extend_from_slice(b",\"keyOverlay\":\"{\\\"Enabled\\\":true");
        let keys = [
            self.overlay.k1,
            self.overlay.k2,
            self.overlay.m1,
            self.overlay.m2,
        ];
        for (slot, name) in keys.into_iter().zip(["K1", "K2", "M1", "M2"]) {
            out.extend_from_slice(b",\\\"");
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(b"Pressed\\\":");
            out.extend_from_slice(if slot.is_some_and(|k| k.is_pressed) {
                b"true"
            } else {
                b"false"
            });
            out.extend_from_slice(b",\\\"");
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(b"Count\\\":");
            write_i64(out, slot.map_or(0, |k| k.count));
        }
        out.extend_from_slice(b"}\",\"geki\":");
        write_i64(out, hits.geki);
        out.extend_from_slice(b",\"c300\":");
        write_i64(out, hits.n300);
        out.extend_from_slice(b",\"katsu\":");
        write_i64(out, hits.katu);
        out.extend_from_slice(b",\"c100\":");
        write_i64(out, hits.n100);
        out.extend_from_slice(b",\"c50\":");
        write_i64(out, hits.n50);
        out.extend_from_slice(b",\"miss\":");
        write_i64(out, hits.n0);
        out.extend_from_slice(b",\"sliderBreaks\":");
        write_i64(out, self.slider_breaks);
        out.extend_from_slice(b",\"acc\":");
        push_js_number(out, fix_decimals(self.accuracy_percent));
        out.extend_from_slice(b",\"unstableRate\":");
        push_js_number(out, fix_decimals(self.precise_unstable_rate * self.mods_rate));
        out.extend_from_slice(b",\"convertedUnstableRate\":");
        push_js_number(out, fix_decimals(self.precise_unstable_rate));
        if let Some(g) = grade_number(self.rank_current) {
            out.extend_from_slice(b",\"grade\":");
            write_i64(out, g);
        }
        if let Some(g) = grade_number(self.rank_max) {
            out.extend_from_slice(b",\"maxGrade\":");
            write_i64(out, g);
        }
        out.extend_from_slice(b",\"hitErrors\":");
        write_f64_cbor_array(out, self.hit_errors, "/play/hitErrors/all")?;
        out.extend_from_slice(b",\"mods\":");
        push_str(out, self.mods_name);
        out.extend_from_slice(b",\"modsEnum\":");
        write_i64(out, self.mods_number);
        out.extend_from_slice(b",\"ppIfMapEndsNow\":");
        push_js_number(out, fix_decimals(self.pp_current));
        out.extend_from_slice(b",\"ppIfRestFced\":");
        push_js_number(out, fix_decimals(self.pp_fc));
        out.extend_from_slice(b",\"leaderBoardMainPlayer\":\"");
        push_escaped_leaderboard_entry(out, Some(self.lb_visible), &self.lb_player);
        out.extend_from_slice(b"\",\"leaderBoardPlayers\":\"[");
        for (index, item) in self.leaderboard.iter().enumerate() {
            if index > 0 {
                out.push(b',');
            }
            let entry = parse_leaderboard_slot(item, "/leaderboard")?;
            push_escaped_leaderboard_entry(out, None, &entry);
        }
        out.extend_from_slice(b"]\"");
        if let Some(rs) = self.status_number {
            out.extend_from_slice(b",\"rankedStatus\":");
            push_js_number(out, rs);
        }
        out.extend_from_slice(b",\"songSelectionRankingType\":");
        write_i64(out, self.ranking_type);
        out.extend_from_slice(b",\"rawStatus\":");
        write_i64(out, raw_status);
        if let Some(dir) = self.beatmap_folder {
            out.extend_from_slice(b",\"dir\":");
            push_str(out, dir);
        }
        out.extend_from_slice(b",\"dl\":\"https://osu.ppy.sh/b/");
        match self.map_id {
            Some(id) => write_i64(out, id),
            None => out.extend_from_slice(b"undefined"),
        }
        out.extend_from_slice(b"\",\"osu_90PP\":");
        push_js_number(out, pp90);
        out.extend_from_slice(b",\"osu_95PP\":");
        push_js_number(out, pp95);
        out.extend_from_slice(b",\"osu_96PP\":");
        push_js_number(out, pp96);
        out.extend_from_slice(b",\"osu_97PP\":");
        push_js_number(out, pp97);
        out.extend_from_slice(b",\"osu_98PP\":");
        push_js_number(out, pp98);
        out.extend_from_slice(b",\"osu_99PP\":");
        push_js_number(out, pp99);
        out.extend_from_slice(b",\"osu_SSPP\":");
        push_js_number(out, pp100);
        out.extend_from_slice(b",\"osu_m90PP\":");
        push_js_number(out, pp90);
        out.extend_from_slice(b",\"osu_m95PP\":");
        push_js_number(out, pp95);
        out.extend_from_slice(b",\"osu_m96PP\":");
        push_js_number(out, pp96);
        out.extend_from_slice(b",\"osu_m97PP\":");
        push_js_number(out, pp97);
        out.extend_from_slice(b",\"osu_m98PP\":");
        push_js_number(out, pp98);
        out.extend_from_slice(b",\"osu_m99PP\":");
        push_js_number(out, pp99);
        out.extend_from_slice(b",\"osu_mSSPP\":");
        push_js_number(out, pp100);
        out.extend_from_slice(b",\"accPpIfMapEndsNow\":");
        push_js_number(out, fix_decimals(self.pp_det_acc));
        out.extend_from_slice(b",\"aimPpIfMapEndsNow\":");
        push_js_number(out, fix_decimals(self.pp_det_aim));
        out.extend_from_slice(b",\"speedPpIfMapEndsNow\":");
        push_js_number(out, fix_decimals(self.pp_det_speed));
        out.extend_from_slice(b",\"strainPpIfMapEndsNow\":");
        push_js_number(out, fix_decimals(self.pp_det_diff));
        out.extend_from_slice(b",\"noChokePp\":");
        push_js_number(out, fix_decimals(self.pp_fc));
        out.extend_from_slice(b",\"skin\":");
        push_str(out, skin);
        out.extend_from_slice(b",\"skinPath\":");
        push_str(out, skin);
        out.extend_from_slice(
            b",\"songSelectionScores\":\"[]\",\"songSelectionMainPlayerScore\":\"{}\",\"songSelectionTotalScores\":-1,\"status\":",
        );
        write_i64(out, status);
        out.extend_from_slice(
            b",\"osu_99_9PP\":-1,\"osu_m99_9PP\":-1,\"mania_1_000_000PP\":-1,\"mania_m1_000_000PP\":-1,\"simulatedPp\":",
        );
        push_js_number(out, pp100);
        out.extend_from_slice(
            b",\"plays\":0,\"tags\":\"\",\"source\":\"\",\"starsNomod\":-1,\"comboLeft\":-1,\"localTime\":0,\"localTimeISO\":\"0\",\"sl\":-1,\"sv\":-1,\"threadid\":0,\"test\":\"\"}",
        );
        Ok(())
    }
}

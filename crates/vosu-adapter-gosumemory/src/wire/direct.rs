//! Single-pass direct CBOR -> JSON wire encoder for unfiltered gosuMemory `/json`.
//! Borrows every string and array straight from `CapturedSelection` with zero
//! Serde deserialization, zero `BTreeMap`s, and zero intermediate float copies.

use vosu_adapter_support::json::{push_bool, push_js_number, push_str, write_i64};
use vosu_osu_model::{
    source::{OverlayButton, TourneyAvailability},
    states::Statistics,
    to_legacy_hits,
};
use vosu_plugin_api::CborValue;
use vosu_surface::state::CapturedSelection;

use super::{
    direct_tourney::{
        parse_tourney, parse_tourney_availability, push_mods, write_f64_cbor_array, write_tourney,
    },
    parse::{
        PlayerRef, as_array, as_bool, as_f64, as_map, as_str, decode_err, parse_beatmap,
        parse_combo, parse_health, parse_judgements, parse_leaderboard_slot,
        parse_leaderboard_state, parse_mods, parse_number, parse_overlay_slots, parse_paths,
        parse_performance, parse_play_stats, parse_profile, parse_rank, parse_result,
    },
};
use crate::{Error, helpers::push_joined_path, view::POINTERS};

const SLOT_COUNT: usize = 28;

#[derive(Clone, Copy)]
#[repr(usize)]
enum Slot {
    SessionState = 0,
    InterfaceVisible = 1,
    ReplayUiVisible = 2,
    ChatStatus = 3,
    BassDensity = 4,
    Beatmap = 5,
    Paths = 6,
    PlayScore = 7,
    PlayCombo = 8,
    PlayAccuracy = 9,
    PlayHealth = 10,
    PlayJudgements = 11,
    PlayMode = 12,
    PlayPlayerName = 13,
    PlayStatistics = 14,
    PlayRank = 15,
    PlayUnstableRate = 16,
    PlayHitErrors = 17,
    PlayMods = 18,
    PlayPp = 19,
    KeysOverlay = 20,
    Leaderboard = 21,
    LeaderboardState = 22,
    Performance = 23,
    Result = 24,
    Profile = 25,
    Tourney = 26,
    TourneyAvailability = 27,
}

struct Slots<'a> {
    values: [&'a CborValue; SLOT_COUNT],
}

impl<'a> Slots<'a> {
    fn index(capture: &'a CapturedSelection) -> Result<Self, Error> {
        let entries = &capture.values;
        // Fast path: entries appear in exact `POINTERS` order (the bus default).
        if entries.len() == SLOT_COUNT {
            let mut in_order = true;
            for (i, &expected) in POINTERS.iter().enumerate() {
                let entry = &entries[i];
                if entry.ns != "vosu.osu" || entry.pointer != expected {
                    in_order = false;
                    break;
                }
            }
            if in_order {
                let mut resolved: [Option<&'a CborValue>; SLOT_COUNT] = [None; SLOT_COUNT];
                for (i, slot) in resolved.iter_mut().enumerate() {
                    let entry = &entries[i];
                    if entry.error.is_some() {
                        return Err(Error::NotReady);
                    }
                    *slot = Some(entry.value.as_ref().ok_or(Error::NotReady)?);
                }
                return Ok(Self {
                    values: resolved.map(|v| v.expect("all slots resolved")),
                });
            }
        }

        let mut indices: [Option<usize>; SLOT_COUNT] = [None; SLOT_COUNT];
        for (idx, entry) in entries.iter().enumerate() {
            if entry.ns != "vosu.osu" {
                continue;
            }
            let Some(slot) = pointer_slot(entry.pointer.as_str()) else {
                continue;
            };
            if indices[slot].is_none() {
                indices[slot] = Some(idx);
            }
        }
        let mut resolved: [Option<&'a CborValue>; SLOT_COUNT] = [None; SLOT_COUNT];
        for (i, slot_idx) in indices.into_iter().enumerate() {
            let idx = slot_idx.ok_or(Error::NotReady)?;
            let entry = &entries[idx];
            if entry.error.is_some() {
                return Err(Error::NotReady);
            }
            resolved[i] = Some(entry.value.as_ref().ok_or(Error::NotReady)?);
        }
        Ok(Self {
            values: resolved.map(|v| v.expect("all slots resolved")),
        })
    }

    #[inline]
    fn get(&self, slot: Slot) -> &'a CborValue {
        self.values[slot as usize]
    }
}

fn pointer_slot(pointer: &str) -> Option<usize> {
    Some(match pointer {
        "/session/state" => Slot::SessionState as usize,
        "/settings/interfaceVisible" => Slot::InterfaceVisible as usize,
        "/settings/replayUIVisible" => Slot::ReplayUiVisible as usize,
        "/settings/chatVisibilityStatus" => Slot::ChatStatus as usize,
        "/settings/bassDensity" => Slot::BassDensity as usize,
        "/beatmap" => Slot::Beatmap as usize,
        "/internal/paths" => Slot::Paths as usize,
        "/play/score" => Slot::PlayScore as usize,
        "/play/combo" => Slot::PlayCombo as usize,
        "/play/accuracyPercent" => Slot::PlayAccuracy as usize,
        "/play/healthRaw" => Slot::PlayHealth as usize,
        "/play/judgements" => Slot::PlayJudgements as usize,
        "/play/mode" => Slot::PlayMode as usize,
        "/play/playerName" => Slot::PlayPlayerName as usize,
        "/play/statistics" => Slot::PlayStatistics as usize,
        "/play/rank" => Slot::PlayRank as usize,
        "/play/unstableRate" => Slot::PlayUnstableRate as usize,
        "/play/hitErrors/all" => Slot::PlayHitErrors as usize,
        "/play/mods" => Slot::PlayMods as usize,
        "/play/pp" => Slot::PlayPp as usize,
        "/keys/overlay" => Slot::KeysOverlay as usize,
        "/leaderboard" => Slot::Leaderboard as usize,
        "/leaderboardState" => Slot::LeaderboardState as usize,
        "/performance" => Slot::Performance as usize,
        "/result" => Slot::Result as usize,
        "/profile" => Slot::Profile as usize,
        "/tourney" => Slot::Tourney as usize,
        "/tourneyAvailability" => Slot::TourneyAvailability as usize,
        _ => return None,
    })
}

fn push_key_button(out: &mut Vec<u8>, button: Option<OverlayButton>) {
    out.extend_from_slice(b"{\"isPressed\":");
    push_bool(out, button.is_some_and(|b| b.is_pressed));
    out.extend_from_slice(b",\"count\":");
    write_i64(out, button.map_or(0, |b| b.count));
    out.push(b'}');
}

#[inline]
fn push_player(out: &mut Vec<u8>, p: &PlayerRef<'_>) {
    out.extend_from_slice(b"{\"name\":");
    push_str(out, p.name);
    out.extend_from_slice(b",\"score\":");
    push_js_number(out, p.score);
    out.extend_from_slice(b",\"combo\":");
    write_i64(out, p.combo);
    out.extend_from_slice(b",\"maxCombo\":");
    write_i64(out, p.max_combo);
    out.extend_from_slice(b",\"mods\":");
    push_str(out, p.mods_name);
    out.extend_from_slice(b",\"h300\":");
    write_i64(out, p.judgements.great);
    out.extend_from_slice(b",\"geki\":");
    write_i64(out, p.judgements.perfect);
    out.extend_from_slice(b",\"h100\":");
    write_i64(out, p.judgements.ok);
    out.extend_from_slice(b",\"katu\":");
    write_i64(out, p.judgements.good);
    out.extend_from_slice(b",\"h50\":");
    write_i64(out, p.judgements.meh);
    out.extend_from_slice(b",\"h0\":");
    write_i64(out, p.judgements.miss);
    out.extend_from_slice(b",\"team\":");
    write_i64(out, p.team);
    out.extend_from_slice(b",\"position\":");
    write_i64(out, p.position);
    out.extend_from_slice(b",\"isPassing\":");
    write_i64(out, i64::from(p.passing));
    out.push(b'}');
}

#[inline]
fn push_opt_sep(out: &mut Vec<u8>, first: &mut bool) {
    if *first {
        *first = false;
    } else {
        out.push(b',');
    }
}

pub(crate) fn encode_capture(capture: &CapturedSelection) -> Result<Vec<u8>, Error> {
    let session = capture.session.as_ref().ok_or(Error::NotReady)?;
    let client = match session.variant.as_str() {
        "stable" | "lazer" => session.variant.as_str(),
        _ => return Err(Error::NotReady),
    };
    let lazer = client == "lazer";
    let slots = Slots::index(capture)?;

    let state = parse_number(slots.get(Slot::SessionState), "/session/state")?;
    let interface_visible = as_bool(
        slots.get(Slot::InterfaceVisible),
        "/settings/interfaceVisible",
    )?;
    let replay_ui_visible = as_bool(
        slots.get(Slot::ReplayUiVisible),
        "/settings/replayUIVisible",
    )?;
    let chat_status = parse_number(slots.get(Slot::ChatStatus), "/settings/chatVisibilityStatus")?;
    let bass_density = as_f64(slots.get(Slot::BassDensity), "/settings/bassDensity")?;
    let beatmap = parse_beatmap(slots.get(Slot::Beatmap), "/beatmap")?;
    let paths = parse_paths(slots.get(Slot::Paths), "/internal/paths")?;

    let play_score = as_f64(slots.get(Slot::PlayScore), "/play/score")?;
    let play_combo = parse_combo(slots.get(Slot::PlayCombo), "/play/combo")?;
    let play_accuracy = as_f64(slots.get(Slot::PlayAccuracy), "/play/accuracyPercent")?;
    let play_health = parse_health(slots.get(Slot::PlayHealth), "/play/healthRaw")?;
    let play_judgements = parse_judgements(slots.get(Slot::PlayJudgements), "/play/judgements")?;
    let play_mode = parse_number(slots.get(Slot::PlayMode), "/play/mode")?;
    let play_player_name = as_str(slots.get(Slot::PlayPlayerName), "/play/playerName")?;
    let play_stats = parse_play_stats(slots.get(Slot::PlayStatistics), "/play/statistics")?;
    let play_rank = parse_rank(slots.get(Slot::PlayRank), "/play/rank")?;
    let play_unstable_rate = as_f64(slots.get(Slot::PlayUnstableRate), "/play/unstableRate")?;
    let play_hit_errors = as_array(slots.get(Slot::PlayHitErrors), "/play/hitErrors/all")?;
    let play_mods = parse_mods(slots.get(Slot::PlayMods), "/play/mods")?;
    let (mut pp_current, mut pp_fc, mut pp_max) = (None, None, None);
    for (k, val) in as_map(slots.get(Slot::PlayPp), "/play/pp")? {
        match k.as_text() {
            Some("current") => pp_current = Some(as_f64(val, "/play/pp")?),
            Some("fc") => pp_fc = Some(as_f64(val, "/play/pp")?),
            Some("maxAchievable") => pp_max = Some(as_f64(val, "/play/pp")?),
            _ => {}
        }
    }
    let pp_current = pp_current.ok_or_else(|| decode_err("/play/pp"))?;
    let mut pp_fc = pp_fc.ok_or_else(|| decode_err("/play/pp"))?;
    let pp_max = pp_max.ok_or_else(|| decode_err("/play/pp"))?;

    let keys = parse_overlay_slots(slots.get(Slot::KeysOverlay), "/keys/overlay")?;
    let leaderboard_raw = as_array(slots.get(Slot::Leaderboard), "/leaderboard")?;
    let (lb_visible, lb_player) =
        parse_leaderboard_state(slots.get(Slot::LeaderboardState), "/leaderboardState")?;
    let perf = parse_performance(slots.get(Slot::Performance), "/performance")?;
    let result = parse_result(slots.get(Slot::Result), "/result")?;
    let profile = parse_profile(slots.get(Slot::Profile), "/profile")?;
    let tourney = parse_tourney(slots.get(Slot::Tourney), "/tourney")?;
    let tourney_avail = parse_tourney_availability(
        slots.get(Slot::TourneyAvailability),
        "/tourneyAvailability",
    )?;

    if tourney_avail == TourneyAvailability::MissingScore {
        return Err(Error::Serialization(
            "lazer tournament spectator has no score".into(),
        ));
    }
    if tourney_avail == TourneyAvailability::Ready && tourney.is_none() {
        return Err(Error::NotReady);
    }
    let emitted_tourney = if tourney_avail == TourneyAvailability::Pending {
        None
    } else {
        tourney.as_ref()
    };

    if let Some(first_object) = beatmap.time_first {
        pp_fc = vosu_adapter_support::full_combo_pp(
            pp_fc,
            perf.acc[10],
            state,
            beatmap.time_live,
            first_object,
        );
    }

    let legacy_hits = to_legacy_hits(
        play_mode as i32,
        &Statistics {
            miss: play_judgements.miss,
            meh: play_judgements.meh,
            ok: play_judgements.ok,
            good: play_judgements.good,
            great: play_judgements.great,
            perfect: play_judgements.perfect,
            slider_tail_hit: play_stats.slider_end_hits,
            small_tick_hit: play_stats.small_tick_hit,
            large_tick_hit: play_stats.large_tick_hit,
            small_tick_miss: play_stats.small_tick_miss,
            large_tick_miss: play_stats.large_tick_miss,
            large_bonus: play_stats.large_bonus,
            ..vosu_osu_model::empty_statistics()
        },
    );

    let series_len: usize = perf.series.iter().map(|s| s.data.len()).sum();
    let tourney_hits: usize = emitted_tourney.map_or(0, |t| {
        t.clients.iter().map(|c| c.play_hit_errors.len()).sum()
    });
    let mut out = Vec::with_capacity(
        4096 + 8
            * (play_hit_errors.len()
                + perf.primary.len()
                + perf.xaxis.len()
                + series_len
                + tourney_hits),
    );

    out.extend_from_slice(b"{\"client\":");
    push_str(&mut out, client);
    out.extend_from_slice(b",\"settings\":{\"showInterface\":");
    push_bool(&mut out, interface_visible);
    out.extend_from_slice(b",\"folders\":{\"game\":");
    push_str(
        &mut out,
        paths.stable_game.or(paths.lazer_data).unwrap_or(""),
    );
    out.extend_from_slice(b",\"skin\":");
    push_str(
        &mut out,
        vosu_adapter_support::skin_folder(lazer, paths.skin_folder),
    );
    out.extend_from_slice(b",\"songs\":");
    push_str(
        &mut out,
        paths.stable_songs.or(paths.lazer_files).unwrap_or(""),
    );
    out.extend_from_slice(b"}},\"menu\":{\"mainMenu\":{\"bassDensity\":");
    push_js_number(&mut out, bass_density);
    out.extend_from_slice(b"},\"state\":");
    write_i64(&mut out, state);
    if let Some(gm) = beatmap.selection_mode {
        out.extend_from_slice(b",\"gameMode\":");
        write_i64(&mut out, gm);
    }
    out.extend_from_slice(b",\"isChatEnabled\":");
    write_i64(&mut out, i64::from(chat_status != 0));
    out.extend_from_slice(b",\"bm\":{\"time\":{\"firstObj\":");
    write_i64(&mut out, beatmap.time_first.unwrap_or(0));
    out.extend_from_slice(b",\"current\":");
    push_js_number(&mut out, beatmap.time_live);
    out.extend_from_slice(b",\"full\":");
    push_js_number(&mut out, beatmap.time_last);
    if let Some(mp3) = beatmap.time_mp3 {
        out.extend_from_slice(b",\"mp3\":");
        push_js_number(&mut out, mp3);
    }
    out.push(b'}');
    if let Some(id) = beatmap.id {
        out.extend_from_slice(b",\"id\":");
        write_i64(&mut out, id);
    }
    if let Some(set) = beatmap.set {
        out.extend_from_slice(b",\"set\":");
        write_i64(&mut out, set);
    }
    if let Some(md5) = beatmap.checksum {
        out.extend_from_slice(b",\"md5\":");
        push_str(&mut out, md5);
    }
    if let Some(rs) = beatmap.status_number {
        out.extend_from_slice(b",\"rankedStatus\":");
        push_js_number(&mut out, rs);
    }
    out.extend_from_slice(b",\"metadata\":{");
    let mut meta_first = true;
    for (key, val) in [
        (&b"\"artist\":"[..], beatmap.artist),
        (&b"\"artistOriginal\":"[..], beatmap.artist_unicode),
        (&b"\"title\":"[..], beatmap.title),
        (&b"\"titleOriginal\":"[..], beatmap.title_unicode),
        (&b"\"mapper\":"[..], beatmap.mapper),
        (&b"\"difficulty\":"[..], beatmap.version),
    ] {
        if let Some(text) = val {
            push_opt_sep(&mut out, &mut meta_first);
            out.extend_from_slice(key);
            push_str(&mut out, text);
        }
    }
    out.extend_from_slice(b"},\"stats\":{\"AR\":");
    push_js_number(&mut out, beatmap.ar_conv);
    out.extend_from_slice(b",\"CS\":");
    push_js_number(&mut out, beatmap.cs_conv);
    out.extend_from_slice(b",\"OD\":");
    push_js_number(&mut out, beatmap.od_conv);
    out.extend_from_slice(b",\"HP\":");
    push_js_number(&mut out, beatmap.hp_conv);
    out.extend_from_slice(b",\"SR\":");
    push_js_number(&mut out, beatmap.stars_live);
    out.extend_from_slice(b",\"BPM\":{\"realtime\":");
    push_js_number(&mut out, beatmap.bpm_realtime);
    out.extend_from_slice(b",\"common\":");
    push_js_number(&mut out, beatmap.bpm_common);
    out.extend_from_slice(b",\"min\":");
    push_js_number(&mut out, beatmap.bpm_min);
    out.extend_from_slice(b",\"max\":");
    push_js_number(&mut out, beatmap.bpm_max);
    out.extend_from_slice(b"},\"circles\":");
    write_i64(&mut out, beatmap.circles);
    out.extend_from_slice(b",\"sliders\":");
    write_i64(&mut out, beatmap.sliders);
    out.extend_from_slice(b",\"spinners\":");
    write_i64(&mut out, beatmap.spinners);
    out.extend_from_slice(b",\"holds\":");
    write_i64(&mut out, beatmap.holds);
    out.extend_from_slice(b",\"maxCombo\":");
    write_i64(&mut out, beatmap.max_combo);
    out.extend_from_slice(b",\"fullSR\":");
    push_js_number(&mut out, beatmap.stars_total);
    out.extend_from_slice(b",\"memoryAR\":");
    push_js_number(&mut out, beatmap.ar_orig);
    out.extend_from_slice(b",\"memoryCS\":");
    push_js_number(&mut out, beatmap.cs_orig);
    out.extend_from_slice(b",\"memoryOD\":");
    push_js_number(&mut out, beatmap.od_orig);
    out.extend_from_slice(b",\"memoryHP\":");
    push_js_number(&mut out, beatmap.hp_orig);
    out.extend_from_slice(b"},\"path\":{\"full\":");
    push_joined_path(
        &mut out,
        paths.beatmap_folder.unwrap_or(""),
        paths.background.unwrap_or(""),
    );
    if let Some(folder) = paths.beatmap_folder {
        out.extend_from_slice(b",\"folder\":");
        push_str(&mut out, folder);
    }
    if let Some(file) = paths.beatmap_file {
        out.extend_from_slice(b",\"file\":");
        push_str(&mut out, file);
    }
    if let Some(bg) = paths.background {
        out.extend_from_slice(b",\"bg\":");
        push_str(&mut out, bg);
    }
    if let Some(audio) = paths.audio {
        out.extend_from_slice(b",\"audio\":");
        push_str(&mut out, audio);
    }
    out.extend_from_slice(b"}},\"mods\":");
    push_mods(&mut out, play_mods);
    out.extend_from_slice(b",\"pp\":{\"90\":");
    push_js_number(&mut out, perf.acc[0]);
    out.extend_from_slice(b",\"91\":");
    push_js_number(&mut out, perf.acc[1]);
    out.extend_from_slice(b",\"92\":");
    push_js_number(&mut out, perf.acc[2]);
    out.extend_from_slice(b",\"93\":");
    push_js_number(&mut out, perf.acc[3]);
    out.extend_from_slice(b",\"94\":");
    push_js_number(&mut out, perf.acc[4]);
    out.extend_from_slice(b",\"95\":");
    push_js_number(&mut out, perf.acc[5]);
    out.extend_from_slice(b",\"96\":");
    push_js_number(&mut out, perf.acc[6]);
    out.extend_from_slice(b",\"97\":");
    push_js_number(&mut out, perf.acc[7]);
    out.extend_from_slice(b",\"98\":");
    push_js_number(&mut out, perf.acc[8]);
    out.extend_from_slice(b",\"99\":");
    push_js_number(&mut out, perf.acc[9]);
    out.extend_from_slice(b",\"100\":");
    push_js_number(&mut out, perf.acc[10]);
    out.extend_from_slice(b",\"strains\":");
    write_f64_cbor_array(&mut out, perf.primary, "/performance")?;
    out.extend_from_slice(b",\"strainsAll\":{\"series\":[");
    for (i, s) in perf.series.iter().enumerate() {
        if i != 0 {
            out.push(b',');
        }
        out.extend_from_slice(b"{\"name\":");
        push_str(&mut out, s.name);
        out.extend_from_slice(b",\"data\":");
        write_f64_cbor_array(&mut out, s.data, "/performance")?;
        out.push(b'}');
    }
    out.extend_from_slice(b"],\"xaxis\":");
    write_f64_cbor_array(&mut out, perf.xaxis, "/performance")?;
    out.extend_from_slice(b"}}},\"gameplay\":{\"gameMode\":");
    write_i64(&mut out, play_mode);
    out.extend_from_slice(b",\"name\":");
    push_str(&mut out, play_player_name);
    out.extend_from_slice(b",\"score\":");
    push_js_number(&mut out, play_score);
    out.extend_from_slice(b",\"accuracy\":");
    push_js_number(&mut out, play_accuracy);
    out.extend_from_slice(b",\"combo\":{\"current\":");
    write_i64(&mut out, play_combo.current);
    out.extend_from_slice(b",\"max\":");
    write_i64(&mut out, play_combo.max);
    out.extend_from_slice(b"},\"hp\":{\"normal\":");
    push_js_number(&mut out, play_health.normal);
    out.extend_from_slice(b",\"smooth\":");
    push_js_number(&mut out, play_health.smooth);
    out.extend_from_slice(b"},\"hits\":{\"0\":");
    write_i64(&mut out, legacy_hits.n0);
    out.extend_from_slice(b",\"50\":");
    write_i64(&mut out, legacy_hits.n50);
    out.extend_from_slice(b",\"100\":");
    write_i64(&mut out, legacy_hits.n100);
    out.extend_from_slice(b",\"300\":");
    write_i64(&mut out, legacy_hits.n300);
    out.extend_from_slice(b",\"geki\":");
    write_i64(&mut out, legacy_hits.geki);
    out.extend_from_slice(b",\"katu\":");
    write_i64(&mut out, legacy_hits.katu);
    out.extend_from_slice(b",\"sliderEndHits\":");
    write_i64(&mut out, legacy_hits.slider_end_hits);
    out.extend_from_slice(b",\"smallTickHits\":");
    write_i64(&mut out, legacy_hits.small_tick_hits);
    out.extend_from_slice(b",\"largeTickHits\":");
    write_i64(&mut out, legacy_hits.large_tick_hits);
    out.extend_from_slice(b",\"sliderBreaks\":");
    write_i64(&mut out, play_stats.slider_breaks);
    out.extend_from_slice(b",\"grade\":{\"current\":");
    push_str(&mut out, play_rank.current);
    out.extend_from_slice(b",\"maxThisPlay\":");
    push_str(&mut out, play_rank.max_this_play);
    out.extend_from_slice(b"},\"unstableRate\":");
    push_js_number(&mut out, play_unstable_rate);
    out.extend_from_slice(b",\"hitErrorArray\":");
    write_f64_cbor_array(&mut out, play_hit_errors, "/play/hitErrors/all")?;
    out.extend_from_slice(b"},\"pp\":{\"current\":");
    push_js_number(&mut out, pp_current);
    out.extend_from_slice(b",\"fc\":");
    push_js_number(&mut out, pp_fc);
    out.extend_from_slice(b",\"maxThisPlay\":");
    push_js_number(&mut out, pp_max);
    out.extend_from_slice(b"},\"keyOverlay\":{\"k1\":");
    push_key_button(&mut out, keys.as_ref().and_then(|k| k.k1));
    out.extend_from_slice(b",\"k2\":");
    push_key_button(&mut out, keys.as_ref().and_then(|k| k.k2));
    out.extend_from_slice(b",\"m1\":");
    push_key_button(&mut out, keys.as_ref().and_then(|k| k.m1));
    out.extend_from_slice(b",\"m2\":");
    push_key_button(&mut out, keys.as_ref().and_then(|k| k.m2));
    out.extend_from_slice(b"},\"leaderboard\":{\"hasLeaderboard\":");
    push_bool(&mut out, !leaderboard_raw.is_empty());
    out.extend_from_slice(b",\"isVisible\":");
    push_bool(&mut out, lb_visible);
    out.extend_from_slice(b",\"ourplayer\":");
    push_player(&mut out, &lb_player);
    out.extend_from_slice(b",\"slots\":[");
    for (i, item) in leaderboard_raw.iter().enumerate() {
        if i != 0 {
            out.push(b',');
        }
        let slot = parse_leaderboard_slot(item, "/leaderboard")?;
        push_player(&mut out, &slot);
    }
    out.extend_from_slice(b"]},\"_isReplayUiHidden\":");
    push_bool(&mut out, !replay_ui_visible);
    out.extend_from_slice(b"},\"resultsScreen\":{\"0\":");
    write_i64(&mut out, result.statistics.miss);
    out.extend_from_slice(b",\"50\":");
    write_i64(&mut out, result.statistics.meh);
    out.extend_from_slice(b",\"100\":");
    write_i64(&mut out, result.statistics.ok);
    out.extend_from_slice(b",\"300\":");
    write_i64(&mut out, result.statistics.great);
    out.extend_from_slice(b",\"mode\":");
    write_i64(&mut out, play_mode);
    out.extend_from_slice(b",\"name\":");
    push_str(&mut out, result.name);
    out.extend_from_slice(b",\"score\":");
    push_js_number(&mut out, result.score);
    out.extend_from_slice(b",\"accuracy\":");
    push_js_number(&mut out, result.accuracy);
    out.extend_from_slice(b",\"maxCombo\":");
    write_i64(&mut out, result.max_combo);
    out.extend_from_slice(b",\"mods\":");
    push_mods(&mut out, result.mods);
    out.extend_from_slice(b",\"geki\":");
    write_i64(&mut out, result.statistics.perfect);
    out.extend_from_slice(b",\"katu\":");
    write_i64(&mut out, result.statistics.good);
    out.extend_from_slice(b",\"grade\":");
    push_str(&mut out, result.rank);
    out.extend_from_slice(b",\"createdAt\":");
    push_str(&mut out, result.created_at);
    out.extend_from_slice(b"},\"userProfile\":{");
    let mut prof_first = true;
    if let Some(v) = profile.raw_login_status {
        push_opt_sep(&mut out, &mut prof_first);
        out.extend_from_slice(b"\"rawLoginStatus\":");
        write_i64(&mut out, v);
    }
    if let Some(v) = profile.name {
        push_opt_sep(&mut out, &mut prof_first);
        out.extend_from_slice(b"\"name\":");
        push_str(&mut out, v);
    }
    if let Some(v) = profile.accuracy {
        push_opt_sep(&mut out, &mut prof_first);
        out.extend_from_slice(b"\"accuracy\":");
        push_js_number(&mut out, v);
    }
    if let Some(v) = profile.ranked_score {
        push_opt_sep(&mut out, &mut prof_first);
        out.extend_from_slice(b"\"rankedScore\":");
        push_js_number(&mut out, v);
    }
    if let Some(v) = profile.id {
        push_opt_sep(&mut out, &mut prof_first);
        out.extend_from_slice(b"\"id\":");
        write_i64(&mut out, v);
    }
    if let Some(v) = profile.level {
        push_opt_sep(&mut out, &mut prof_first);
        out.extend_from_slice(b"\"level\":");
        push_js_number(&mut out, v);
    }
    if let Some(v) = profile.play_count {
        push_opt_sep(&mut out, &mut prof_first);
        out.extend_from_slice(b"\"playCount\":");
        write_i64(&mut out, v);
    }
    if let Some(v) = profile.play_mode {
        push_opt_sep(&mut out, &mut prof_first);
        out.extend_from_slice(b"\"playMode\":");
        write_i64(&mut out, v);
    }
    if let Some(v) = profile.rank {
        push_opt_sep(&mut out, &mut prof_first);
        out.extend_from_slice(b"\"rank\":");
        write_i64(&mut out, v);
    }
    if let Some(v) = profile.country_code {
        push_opt_sep(&mut out, &mut prof_first);
        out.extend_from_slice(b"\"countryCode\":");
        write_i64(&mut out, v);
    }
    if let Some(v) = profile.performance_points {
        push_opt_sep(&mut out, &mut prof_first);
        out.extend_from_slice(b"\"performancePoints\":");
        push_js_number(&mut out, v);
    }
    if let Some(v) = profile.raw_bancho_status {
        push_opt_sep(&mut out, &mut prof_first);
        out.extend_from_slice(b"\"rawBanchoStatus\":");
        write_i64(&mut out, v);
    }
    if let Some(v) = profile.background_colour {
        push_opt_sep(&mut out, &mut prof_first);
        out.extend_from_slice(b"\"backgroundColour\":");
        push_str(&mut out, v);
    }
    out.push(b'}');
    if let Some(t) = emitted_tourney {
        out.extend_from_slice(b",\"tourney\":");
        write_tourney(&mut out, t, lazer)?;
    }
    out.push(b'}');
    Ok(out)
}

//! Zero-Serde single-pass CBOR parser for direct streamCompanion wire encoding.
use vosu_osu_model::source::{Combo, HealthRaw, Judgements, OverlayButton, OverlaySlots};
use vosu_plugin_api::CborValue;
use vosu_surface::state::CapturedSelection;

use super::slots::{ScSlots, Slot};
use crate::Error;

#[cold]
#[inline(never)]
fn source_err(ptr: &str, msg: &str) -> Error {
    Error::Source(format!("{ptr}: {msg}"))
}

/// Top-level `Null` on a required pointer maps to `Error::NotReady`, matching `view::Image::get`.
#[inline]
fn req_not_null<'a>(v: &'a CborValue, _ptr: &str) -> Result<&'a CborValue, Error> {
    if matches!(v, CborValue::Null) {
        Err(Error::NotReady)
    } else {
        Ok(v)
    }
}

#[inline]
fn as_i64(v: &CborValue, ptr: &str) -> Result<i64, Error> {
    match v {
        CborValue::Integer(n) => i64::try_from(*n).map_err(|_| source_err(ptr, "integer overflow")),
        _ => Err(source_err(ptr, "expected integer")),
    }
}

#[inline]
fn as_opt_i64(v: &CborValue, ptr: &str) -> Result<Option<i64>, Error> {
    if matches!(v, CborValue::Null) {
        Ok(None)
    } else {
        as_i64(v, ptr).map(Some)
    }
}

#[inline]
pub(super) fn as_f64(v: &CborValue, ptr: &str) -> Result<f64, Error> {
    match v {
        CborValue::Float(n) => Ok(*n),
        CborValue::Integer(n) => Ok(i128::from(*n) as f64),
        _ => Err(source_err(ptr, "expected float")),
    }
}

#[inline]
fn as_opt_f64(v: &CborValue, ptr: &str) -> Result<Option<f64>, Error> {
    if matches!(v, CborValue::Null) {
        Ok(None)
    } else {
        as_f64(v, ptr).map(Some)
    }
}

#[inline]
fn as_bool(v: &CborValue, ptr: &str) -> Result<bool, Error> {
    match v {
        CborValue::Bool(b) => Ok(*b),
        _ => Err(source_err(ptr, "expected bool")),
    }
}

#[inline]
fn as_str<'a>(v: &'a CborValue, ptr: &str) -> Result<&'a str, Error> {
    match v {
        CborValue::Text(s) => Ok(s.as_str()),
        _ => Err(source_err(ptr, "expected string")),
    }
}

#[inline]
fn as_opt_str<'a>(v: &'a CborValue, ptr: &str) -> Result<Option<&'a str>, Error> {
    match v {
        CborValue::Null => Ok(None),
        CborValue::Text(s) => Ok(Some(s.as_str())),
        _ => Err(source_err(ptr, "expected string or null")),
    }
}

#[inline]
fn as_map<'a>(v: &'a CborValue, ptr: &str) -> Result<&'a [(CborValue, CborValue)], Error> {
    match v {
        CborValue::Map(m) => Ok(m.as_slice()),
        _ => Err(source_err(ptr, "expected map")),
    }
}

#[inline]
fn as_array<'a>(v: &'a CborValue, ptr: &str) -> Result<&'a [CborValue], Error> {
    match v {
        CborValue::Array(a) => Ok(a.as_slice()),
        _ => Err(source_err(ptr, "expected array")),
    }
}

fn parse_opt_number_box(v: &CborValue, ptr: &str) -> Result<Option<i64>, Error> {
    let v = req_not_null(v, ptr)?;
    parse_nested_opt_number_box(v, ptr)
}

fn parse_nested_opt_number_box(v: &CborValue, ptr: &str) -> Result<Option<i64>, Error> {
    let mut number = None;
    for (k, val) in as_map(v, ptr)? {
        if k.as_text() == Some("number") {
            number = as_opt_i64(val, ptr)?;
        }
    }
    Ok(number)
}

fn parse_opt_float_box(v: &CborValue, ptr: &str) -> Result<Option<f64>, Error> {
    let mut number = None;
    for (k, val) in as_map(v, ptr)? {
        if k.as_text() == Some("number") {
            number = as_opt_f64(val, ptr)?;
        }
    }
    Ok(number)
}

fn parse_combo(v: &CborValue, ptr: &str) -> Result<Combo, Error> {
    let (mut current, mut max) = (None, None);
    for (k, val) in as_map(v, ptr)? {
        match k.as_text() {
            Some("current") => current = Some(as_i64(val, ptr)?),
            Some("max") => max = Some(as_i64(val, ptr)?),
            _ => {}
        }
    }
    Ok(Combo {
        current: current.ok_or_else(|| source_err(ptr, "missing current"))?,
        max: max.ok_or_else(|| source_err(ptr, "missing max"))?,
    })
}

fn parse_health(v: &CborValue, ptr: &str) -> Result<HealthRaw, Error> {
    let (mut normal, mut smooth) = (None, None);
    for (k, val) in as_map(v, ptr)? {
        match k.as_text() {
            Some("normal") => normal = Some(as_f64(val, ptr)?),
            Some("smooth") => smooth = Some(as_f64(val, ptr)?),
            _ => {}
        }
    }
    Ok(HealthRaw {
        normal: normal.ok_or_else(|| source_err(ptr, "missing normal"))?,
        smooth: smooth.ok_or_else(|| source_err(ptr, "missing smooth"))?,
    })
}

fn parse_judgements(v: &CborValue, ptr: &str) -> Result<Judgements, Error> {
    let (mut miss, mut meh, mut ok, mut good, mut great, mut perfect) =
        (None, None, None, None, None, None);
    for (k, val) in as_map(v, ptr)? {
        match k.as_text() {
            Some("miss") => miss = Some(as_i64(val, ptr)?),
            Some("meh") => meh = Some(as_i64(val, ptr)?),
            Some("ok") => ok = Some(as_i64(val, ptr)?),
            Some("good") => good = Some(as_i64(val, ptr)?),
            Some("great") => great = Some(as_i64(val, ptr)?),
            Some("perfect") => perfect = Some(as_i64(val, ptr)?),
            _ => {}
        }
    }
    Ok(Judgements {
        miss: miss.ok_or_else(|| source_err(ptr, "missing miss"))?,
        meh: meh.ok_or_else(|| source_err(ptr, "missing meh"))?,
        ok: ok.ok_or_else(|| source_err(ptr, "missing ok"))?,
        good: good.ok_or_else(|| source_err(ptr, "missing good"))?,
        great: great.ok_or_else(|| source_err(ptr, "missing great"))?,
        perfect: perfect.ok_or_else(|| source_err(ptr, "missing perfect"))?,
    })
}

fn parse_mods_ref<'a>(v: &'a CborValue, ptr: &str) -> Result<(i64, &'a str, f64), Error> {
    let (mut checksum, mut number, mut name, mut array, mut rate) = (None, None, None, None, None);
    for (k, val) in as_map(v, ptr)? {
        match k.as_text() {
            Some("checksum") => checksum = Some(as_str(val, ptr)?),
            Some("number") => number = Some(as_i64(val, ptr)?),
            Some("name") => name = Some(as_str(val, ptr)?),
            Some("array") => array = Some(as_array(val, ptr)?),
            Some("rate") => rate = Some(as_f64(val, ptr)?),
            _ => {}
        }
    }
    let _ = checksum.ok_or_else(|| source_err(ptr, "missing checksum"))?;
    let _ = array.ok_or_else(|| source_err(ptr, "missing array"))?;
    Ok((
        number.ok_or_else(|| source_err(ptr, "missing number"))?,
        name.ok_or_else(|| source_err(ptr, "missing name"))?,
        rate.ok_or_else(|| source_err(ptr, "missing rate"))?,
    ))
}

fn parse_overlay_button(v: &CborValue, ptr: &str) -> Result<Option<OverlayButton>, Error> {
    if matches!(v, CborValue::Null) {
        return Ok(None);
    }
    let (mut is_pressed, mut count) = (None, None);
    for (k, val) in as_map(v, ptr)? {
        match k.as_text() {
            Some("isPressed") => is_pressed = Some(as_bool(val, ptr)?),
            Some("count") => count = Some(as_i64(val, ptr)?),
            _ => {}
        }
    }
    Ok(Some(OverlayButton {
        is_pressed: is_pressed.ok_or_else(|| source_err(ptr, "missing isPressed"))?,
        count: count.ok_or_else(|| source_err(ptr, "missing count"))?,
    }))
}

fn parse_overlay_slots(v: &CborValue, ptr: &str) -> Result<OverlaySlots, Error> {
    if matches!(v, CborValue::Null) {
        return Ok(OverlaySlots {
            k1: None,
            k2: None,
            m1: None,
            m2: None,
        });
    }
    let (mut k1, mut k2, mut m1, mut m2) = (None, None, None, None);
    for (k, val) in as_map(v, ptr)? {
        match k.as_text() {
            Some("k1") => k1 = parse_overlay_button(val, ptr)?,
            Some("k2") => k2 = parse_overlay_button(val, ptr)?,
            Some("m1") => m1 = parse_overlay_button(val, ptr)?,
            Some("m2") => m2 = parse_overlay_button(val, ptr)?,
            _ => {}
        }
    }
    Ok(OverlaySlots { k1, k2, m1, m2 })
}

fn parse_stats_live_bpm(v: &CborValue, ptr: &str) -> Result<(f64, f64), Error> {
    let v = req_not_null(v, ptr)?;
    let (mut stars_val, mut bpm_val) = (None, None);
    for (k, val) in as_map(v, ptr)? {
        match k.as_text() {
            Some("stars") => stars_val = Some(val),
            Some("bpm") => bpm_val = Some(val),
            _ => {}
        }
    }
    let mut live_stars = None;
    for (k, val) in as_map(stars_val.ok_or_else(|| source_err(ptr, "missing stars"))?, ptr)? {
        if k.as_text() == Some("live") {
            live_stars = Some(as_f64(val, ptr)?);
        }
    }
    let mut realtime_bpm = None;
    for (k, val) in as_map(bpm_val.ok_or_else(|| source_err(ptr, "missing bpm"))?, ptr)? {
        if k.as_text() == Some("realtime") {
            realtime_bpm = Some(as_f64(val, ptr)?);
        }
    }
    Ok((
        live_stars.ok_or_else(|| source_err(ptr, "missing stars.live"))?,
        realtime_bpm.ok_or_else(|| source_err(ptr, "missing bpm.realtime"))?,
    ))
}

pub(super) struct LeaderboardEntryRef<'a> {
    pub(super) name: &'a str,
    pub(super) score: f64,
    pub(super) combo: i64,
    pub(super) max_combo: i64,
    pub(super) mods_number: i64,
    pub(super) hits: Judgements,
    pub(super) team: i64,
    pub(super) position: i64,
    pub(super) passing: bool,
}

pub(super) fn parse_leaderboard_slot<'a>(
    v: &'a CborValue,
    ptr: &str,
) -> Result<LeaderboardEntryRef<'a>, Error> {
    let (
        mut name,
        mut score,
        mut combo,
        mut mods,
        mut statistics,
        mut team,
        mut position,
        mut is_failed,
    ) = (None, None, None, None, None, None, None, None);
    for (k, val) in as_map(v, ptr)? {
        match k.as_text() {
            Some("name") => name = Some(as_str(val, ptr)?),
            Some("score") => score = Some(as_f64(val, ptr)?),
            Some("combo") => combo = Some(parse_combo(val, ptr)?),
            Some("mods") => mods = Some(parse_mods_ref(val, ptr)?),
            Some("statistics") => statistics = Some(parse_judgements(val, ptr)?),
            Some("team") => team = Some(as_i64(val, ptr)?),
            Some("position") => position = Some(as_i64(val, ptr)?),
            Some("isFailed") => is_failed = Some(as_bool(val, ptr)?),
            _ => {}
        }
    }
    let combo = combo.ok_or_else(|| source_err(ptr, "missing combo"))?;
    Ok(LeaderboardEntryRef {
        name: name.ok_or_else(|| source_err(ptr, "missing name"))?,
        score: score.ok_or_else(|| source_err(ptr, "missing score"))?,
        combo: combo.current,
        max_combo: combo.max,
        mods_number: mods.ok_or_else(|| source_err(ptr, "missing mods"))?.0,
        hits: statistics.ok_or_else(|| source_err(ptr, "missing statistics"))?,
        team: team.ok_or_else(|| source_err(ptr, "missing team"))?,
        position: position.ok_or_else(|| source_err(ptr, "missing position"))?,
        passing: !is_failed.ok_or_else(|| source_err(ptr, "missing isFailed"))?,
    })
}

pub(crate) struct ScParsed<'a> {
    pub(super) is_lazer: bool,
    pub(super) artist: Option<&'a str>,
    pub(super) artist_unicode: Option<&'a str>,
    pub(super) title: Option<&'a str>,
    pub(super) title_unicode: Option<&'a str>,
    pub(super) mapper: Option<&'a str>,
    pub(super) version: Option<&'a str>,
    pub(super) checksum: Option<&'a str>,
    pub(super) map_id: Option<i64>,
    pub(super) mapset_id: Option<i64>,
    pub(super) selection_mode: Option<i64>,
    pub(super) status_number: Option<f64>,
    pub(super) mp3_length: Option<f64>,
    pub(super) beatmap_folder: Option<&'a str>,
    pub(super) beatmap_file: Option<&'a str>,
    pub(super) background: Option<&'a str>,
    pub(super) audio: Option<&'a str>,
    pub(super) skin_folder: Option<&'a str>,
    pub(super) player_name: &'a str,
    pub(super) play_mode: Option<i64>,
    pub(super) score: f64,
    pub(super) combo: Combo,
    pub(super) accuracy_percent: f64,
    pub(super) health_raw: HealthRaw,
    pub(super) judgements: Judgements,
    pub(super) retries: i64,
    pub(super) precise_unstable_rate: f64,
    pub(super) mods_number: i64,
    pub(super) mods_name: &'a str,
    pub(super) mods_rate: f64,
    pub(super) rank_current: &'a str,
    pub(super) rank_max: &'a str,
    pub(super) slider_breaks: i64,
    pub(super) small_tick_miss: i64,
    pub(super) small_tick_hit: i64,
    pub(super) large_tick_miss: i64,
    pub(super) large_tick_hit: i64,
    pub(super) large_bonus: i64,
    pub(super) profile_id: Option<i64>,
    pub(super) profile_name: Option<&'a str>,
    pub(super) profile_user_status: Option<i64>,
    pub(super) profile_country_code: Option<i64>,
    pub(super) raw_status: i64,
    pub(super) watching_replay: bool,
    pub(super) play_time: f64,
    pub(super) chat_status: i64,
    pub(super) interface_visible: bool,
    pub(super) ranking_type: i64,
    pub(super) overlay: OverlaySlots,
    pub(super) hit_errors: &'a [CborValue],
    pub(super) leaderboard: &'a [CborValue],
    pub(super) lb_visible: bool,
    pub(super) lb_player: LeaderboardEntryRef<'a>,
    pub(super) pp_current: f64,
    pub(super) pp_fc: f64,
    pub(super) pp_det_acc: f64,
    pub(super) pp_det_aim: f64,
    pub(super) pp_det_speed: f64,
    pub(super) pp_det_diff: f64,
    pub(super) pp_acc: [f64; 7],
    pub(super) live_stars: f64,
    pub(super) current_bpm: f64,
    pub(super) result_mode: Option<i64>,
}

impl<'a> ScParsed<'a> {
    pub(super) fn parse(capture: &'a CapturedSelection) -> Result<Self, Error> {
        let session = capture.session.as_ref().ok_or(Error::NotReady)?;
        let is_lazer = session.variant == "lazer";
        let slots = ScSlots::index(capture)?;

        let beatmap_val = req_not_null(slots.get(Slot::Beatmap), "/beatmap")?;
        let mut artist = None;
        let mut artist_unicode = None;
        let mut title = None;
        let mut title_unicode = None;
        let mut mapper = None;
        let mut version = None;
        let mut checksum = None;
        let mut map_id = None;
        let mut mapset_id = None;
        let mut selection_mode = None;
        let mut status = None;
        let mut time_val = None;
        let mut nested_stats_val = None;
        for (k, val) in as_map(beatmap_val, "/beatmap")? {
            match k.as_text() {
                Some("artist") => artist = as_opt_str(val, "/beatmap")?,
                Some("artistUnicode") => artist_unicode = as_opt_str(val, "/beatmap")?,
                Some("title") => title = as_opt_str(val, "/beatmap")?,
                Some("titleUnicode") => title_unicode = as_opt_str(val, "/beatmap")?,
                Some("mapper") => mapper = as_opt_str(val, "/beatmap")?,
                Some("version") => version = as_opt_str(val, "/beatmap")?,
                Some("checksum") => checksum = as_opt_str(val, "/beatmap")?,
                Some("id") => map_id = as_opt_i64(val, "/beatmap")?,
                Some("set") => mapset_id = as_opt_i64(val, "/beatmap")?,
                Some("selectionMode") => selection_mode = as_opt_i64(val, "/beatmap")?,
                Some("status") => status = Some(parse_opt_float_box(val, "/beatmap")?),
                Some("time") => time_val = Some(val),
                Some("stats") => nested_stats_val = Some(val),
                _ => {}
            }
        }
        let status_number = status.ok_or_else(|| source_err("/beatmap", "missing status"))?;
        let (mut mp3_length, mut first_hit_object, mut nested_live) = (None, None, None);
        for (k, val) in as_map(
            time_val.ok_or_else(|| source_err("/beatmap", "missing time"))?,
            "/beatmap",
        )? {
            match k.as_text() {
                Some("mp3Length") => mp3_length = as_opt_f64(val, "/beatmap")?,
                Some("firstHitObject") => first_hit_object = as_opt_i64(val, "/beatmap")?,
                Some("live") => nested_live = Some(val),
                _ => {}
            }
        }
        let stats_src = match slots.beatmap_stats {
            Some(v) => v,
            None => nested_stats_val.ok_or(Error::NotReady)?,
        };
        let (live_stars, current_bpm) = parse_stats_live_bpm(stats_src, "/beatmap/stats")?;
        let live_src = match slots.beatmap_time_live {
            Some(v) => v,
            None => nested_live.ok_or(Error::NotReady)?,
        };
        let play_time = as_f64(
            req_not_null(live_src, "/beatmap/time/live")?,
            "/beatmap/time/live",
        )?;

        let paths_val = req_not_null(slots.get(Slot::Paths), "/internal/paths")?;
        let (mut beatmap_folder, mut beatmap_file, mut background, mut audio, mut skin_folder) =
            (None, None, None, None, None);
        for (k, val) in as_map(paths_val, "/internal/paths")? {
            match k.as_text() {
                Some("current") if !matches!(val, CborValue::Null) => {
                    for (ck, cval) in as_map(val, "/internal/paths")? {
                        match ck.as_text() {
                            Some("beatmapFolder") => {
                                beatmap_folder = as_opt_str(cval, "/internal/paths")?
                            }
                            Some("beatmapFile") => {
                                beatmap_file = as_opt_str(cval, "/internal/paths")?
                            }
                            Some("background") => background = as_opt_str(cval, "/internal/paths")?,
                            Some("audio") => audio = as_opt_str(cval, "/internal/paths")?,
                            _ => {}
                        }
                    }
                }
                Some("skinFolder") => skin_folder = as_opt_str(val, "/internal/paths")?,
                _ => {}
            }
        }

        let player_name = as_str(
            req_not_null(slots.get(Slot::PlayPlayerName), "/play/playerName")?,
            "/play/playerName",
        )?;
        let play_mode = parse_opt_number_box(slots.get(Slot::PlayMode), "/play/mode")?;
        let score = as_f64(
            req_not_null(slots.get(Slot::PlayScore), "/play/score")?,
            "/play/score",
        )?;
        let combo = parse_combo(
            req_not_null(slots.get(Slot::PlayCombo), "/play/combo")?,
            "/play/combo",
        )?;
        let accuracy_percent = as_f64(
            req_not_null(slots.get(Slot::PlayAccuracy), "/play/accuracyPercent")?,
            "/play/accuracyPercent",
        )?;
        let health_raw = parse_health(
            req_not_null(slots.get(Slot::PlayHealth), "/play/healthRaw")?,
            "/play/healthRaw",
        )?;
        let judgements = parse_judgements(
            req_not_null(slots.get(Slot::PlayJudgements), "/play/judgements")?,
            "/play/judgements",
        )?;
        let retries = as_i64(
            req_not_null(slots.get(Slot::PlayRetries), "/play/retries")?,
            "/play/retries",
        )?;
        let precise_unstable_rate = as_f64(
            req_not_null(
                slots.get(Slot::PlayUnstableRate),
                "/play/preciseUnstableRate",
            )?,
            "/play/preciseUnstableRate",
        )?;
        let (mods_number, mods_name, mods_rate) = parse_mods_ref(
            req_not_null(slots.get(Slot::PlayMods), "/play/mods")?,
            "/play/mods",
        )?;
        let (mut rank_current, mut rank_max) = (None, None);
        for (k, val) in as_map(
            req_not_null(slots.get(Slot::PlayRank), "/play/rank")?,
            "/play/rank",
        )? {
            match k.as_text() {
                Some("current") => rank_current = Some(as_str(val, "/play/rank")?),
                Some("maxThisPlay") => rank_max = Some(as_str(val, "/play/rank")?),
                _ => {}
            }
        }
        let rank_current = rank_current.ok_or_else(|| source_err("/play/rank", "missing current"))?;
        let rank_max = rank_max.ok_or_else(|| source_err("/play/rank", "missing maxThisPlay"))?;

        let (mut sb, mut stm, mut sth, mut ltm, mut lth, mut lb) =
            (None, None, None, None, None, None);
        for (k, val) in as_map(
            req_not_null(slots.get(Slot::PlayStatistics), "/play/statistics")?,
            "/play/statistics",
        )? {
            match k.as_text() {
                Some("sliderBreaks") => sb = Some(as_i64(val, "/play/statistics")?),
                Some("smallTickMiss") => stm = Some(as_i64(val, "/play/statistics")?),
                Some("smallTickHit") => sth = Some(as_i64(val, "/play/statistics")?),
                Some("largeTickMiss") => ltm = Some(as_i64(val, "/play/statistics")?),
                Some("largeTickHit") => lth = Some(as_i64(val, "/play/statistics")?),
                Some("largeBonus") => lb = Some(as_i64(val, "/play/statistics")?),
                _ => {}
            }
        }

        let (mut prof_id, mut prof_name, mut prof_user_status, mut prof_cc) =
            (None, None, None, None);
        for (k, val) in as_map(
            req_not_null(slots.get(Slot::Profile), "/profile")?,
            "/profile",
        )? {
            match k.as_text() {
                Some("id") => prof_id = as_opt_i64(val, "/profile")?,
                Some("name") => prof_name = as_opt_str(val, "/profile")?,
                Some("userStatus") => {
                    prof_user_status = Some(parse_nested_opt_number_box(val, "/profile")?)
                }
                Some("countryCode") => {
                    prof_cc = Some(parse_nested_opt_number_box(val, "/profile")?)
                }
                _ => {}
            }
        }
        let profile_user_status =
            prof_user_status.ok_or_else(|| source_err("/profile", "missing userStatus"))?;
        let profile_country_code =
            prof_cc.ok_or_else(|| source_err("/profile", "missing countryCode"))?;

        let raw_status =
            parse_opt_number_box(slots.get(Slot::SessionState), "/session/state")?
                .ok_or(Error::NotReady)?;
        let watching_replay = as_bool(
            req_not_null(slots.get(Slot::WatchingReplay), "/session/watchingReplay")?,
            "/session/watchingReplay",
        )?;
        let chat_status =
            parse_opt_number_box(slots.get(Slot::ChatStatus), "/settings/chatVisibilityStatus")?
                .ok_or(Error::NotReady)?;
        let interface_visible = as_bool(
            req_not_null(
                slots.get(Slot::InterfaceVisible),
                "/settings/interfaceVisible",
            )?,
            "/settings/interfaceVisible",
        )?;
        let ranking_type =
            parse_opt_number_box(slots.get(Slot::LeaderboardSetting), "/settings/leaderboard")?
                .unwrap_or_default();
        let overlay = parse_overlay_slots(slots.get(Slot::KeysOverlay), "/keys/overlay")?;
        let hit_errors = as_array(
            req_not_null(slots.get(Slot::HitErrors), "/play/hitErrors/all")?,
            "/play/hitErrors/all",
        )?;
        let leaderboard = as_array(
            req_not_null(slots.get(Slot::Leaderboard), "/leaderboard")?,
            "/leaderboard",
        )?;

        let (mut lb_vis, mut lb_player_val) = (None, None);
        for (k, val) in as_map(
            req_not_null(slots.get(Slot::LeaderboardState), "/leaderboardState")?,
            "/leaderboardState",
        )? {
            match k.as_text() {
                Some("visible") => lb_vis = Some(as_bool(val, "/leaderboardState")?),
                Some("player") => lb_player_val = Some(val),
                _ => {}
            }
        }
        let (
            mut lp_name,
            mut lp_score,
            mut lp_combo,
            mut lp_max,
            mut lp_mods,
            mut lp_judge,
            mut lp_team,
            mut lp_pos,
            mut lp_pass,
        ) = (None, None, None, None, None, None, None, None, None);
        for (k, val) in as_map(
            lb_player_val.ok_or_else(|| source_err("/leaderboardState", "missing player"))?,
            "/leaderboardState",
        )? {
            match k.as_text() {
                Some("name") => lp_name = Some(as_str(val, "/leaderboardState")?),
                Some("score") => lp_score = Some(as_f64(val, "/leaderboardState")?),
                Some("combo") => lp_combo = Some(as_i64(val, "/leaderboardState")?),
                Some("maxCombo") => lp_max = Some(as_i64(val, "/leaderboardState")?),
                Some("mods") => lp_mods = Some(parse_mods_ref(val, "/leaderboardState")?),
                Some("judgements") => lp_judge = Some(parse_judgements(val, "/leaderboardState")?),
                Some("team") => lp_team = Some(as_i64(val, "/leaderboardState")?),
                Some("position") => lp_pos = Some(as_i64(val, "/leaderboardState")?),
                Some("isPassing") => lp_pass = Some(as_bool(val, "/leaderboardState")?),
                _ => {}
            }
        }
        let lb_player = LeaderboardEntryRef {
            name: lp_name.ok_or_else(|| source_err("/leaderboardState", "missing name"))?,
            score: lp_score.ok_or_else(|| source_err("/leaderboardState", "missing score"))?,
            combo: lp_combo.ok_or_else(|| source_err("/leaderboardState", "missing combo"))?,
            max_combo: lp_max.ok_or_else(|| source_err("/leaderboardState", "missing maxCombo"))?,
            mods_number: lp_mods
                .ok_or_else(|| source_err("/leaderboardState", "missing mods"))?
                .0,
            hits: lp_judge
                .ok_or_else(|| source_err("/leaderboardState", "missing judgements"))?,
            team: lp_team.ok_or_else(|| source_err("/leaderboardState", "missing team"))?,
            position: lp_pos.ok_or_else(|| source_err("/leaderboardState", "missing position"))?,
            passing: lp_pass.ok_or_else(|| source_err("/leaderboardState", "missing isPassing"))?,
        };

        let (mut pp_current, mut pp_fc, mut pp_detailed) = (None, None, None);
        for (k, val) in as_map(req_not_null(slots.get(Slot::PlayPp), "/play/pp")?, "/play/pp")? {
            match k.as_text() {
                Some("current") => pp_current = Some(as_f64(val, "/play/pp")?),
                Some("fc") => pp_fc = Some(as_f64(val, "/play/pp")?),
                Some("detailed") => pp_detailed = Some(val),
                _ => {}
            }
        }
        let mut det_curr = None;
        for (k, val) in as_map(
            pp_detailed.ok_or_else(|| source_err("/play/pp", "missing detailed"))?,
            "/play/pp",
        )? {
            if k.as_text() == Some("current") {
                det_curr = Some(val);
            }
        }
        let (mut da, mut daim, mut ds, mut dd) = (None, None, None, None);
        for (k, val) in as_map(
            det_curr.ok_or_else(|| source_err("/play/pp", "missing detailed.current"))?,
            "/play/pp",
        )? {
            match k.as_text() {
                Some("accuracy") => da = Some(as_f64(val, "/play/pp")?),
                Some("aim") => daim = Some(as_f64(val, "/play/pp")?),
                Some("speed") => ds = Some(as_f64(val, "/play/pp")?),
                Some("difficulty") => dd = Some(as_f64(val, "/play/pp")?),
                _ => {}
            }
        }
        let pp_current = pp_current.ok_or_else(|| source_err("/play/pp", "missing current"))?;
        let mut pp_fc = pp_fc.ok_or_else(|| source_err("/play/pp", "missing fc"))?;

        let mut pp_acc = [0.0_f64; 7];
        for (k, val) in as_map(
            req_not_null(slots.get(Slot::PerfAccuracy), "/performance/accuracy")?,
            "/performance/accuracy",
        )? {
            let key_str = as_str(k, "/performance/accuracy")?;
            let acc_key: u8 = key_str
                .parse()
                .map_err(|_| Error::Source("invalid accuracy key".into()))?;
            let num = as_f64(val, "/performance/accuracy")?;
            match acc_key {
                90 => pp_acc[0] = num,
                95 => pp_acc[1] = num,
                96 => pp_acc[2] = num,
                97 => pp_acc[3] = num,
                98 => pp_acc[4] = num,
                99 => pp_acc[5] = num,
                100 => pp_acc[6] = num,
                _ => {}
            }
        }
        if let Some(first_object) = first_hit_object {
            pp_fc = vosu_adapter_support::full_combo_pp(
                pp_fc,
                pp_acc[6],
                raw_status,
                play_time,
                first_object,
            );
        }
        let result_mode = parse_opt_number_box(slots.get(Slot::ResultMode), "/result/mode")?;

        Ok(Self {
            is_lazer,
            artist,
            artist_unicode,
            title,
            title_unicode,
            mapper,
            version,
            checksum,
            map_id,
            mapset_id,
            selection_mode,
            status_number,
            mp3_length,
            beatmap_folder,
            beatmap_file,
            background,
            audio,
            skin_folder,
            player_name,
            play_mode,
            score,
            combo,
            accuracy_percent,
            health_raw,
            judgements,
            retries,
            precise_unstable_rate,
            mods_number,
            mods_name,
            mods_rate,
            rank_current,
            rank_max,
            slider_breaks: sb
                .ok_or_else(|| source_err("/play/statistics", "missing sliderBreaks"))?,
            small_tick_miss: stm
                .ok_or_else(|| source_err("/play/statistics", "missing smallTickMiss"))?,
            small_tick_hit: sth
                .ok_or_else(|| source_err("/play/statistics", "missing smallTickHit"))?,
            large_tick_miss: ltm
                .ok_or_else(|| source_err("/play/statistics", "missing largeTickMiss"))?,
            large_tick_hit: lth
                .ok_or_else(|| source_err("/play/statistics", "missing largeTickHit"))?,
            large_bonus: lb.ok_or_else(|| source_err("/play/statistics", "missing largeBonus"))?,
            profile_id: prof_id,
            profile_name: prof_name,
            profile_user_status,
            profile_country_code,
            raw_status,
            watching_replay,
            play_time,
            chat_status,
            interface_visible,
            ranking_type,
            overlay,
            hit_errors,
            leaderboard,
            lb_visible: lb_vis
                .ok_or_else(|| source_err("/leaderboardState", "missing visible"))?,
            lb_player,
            pp_current,
            pp_fc,
            pp_det_acc: da.ok_or_else(|| source_err("/play/pp", "missing accuracy"))?,
            pp_det_aim: daim.ok_or_else(|| source_err("/play/pp", "missing aim"))?,
            pp_det_speed: ds.ok_or_else(|| source_err("/play/pp", "missing speed"))?,
            pp_det_diff: dd.ok_or_else(|| source_err("/play/pp", "missing difficulty"))?,
            pp_acc,
            live_stars,
            current_bpm,
            result_mode,
        })
    }
}

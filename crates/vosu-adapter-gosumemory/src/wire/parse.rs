//! Zero-Serde CBOR parsers for direct gosuMemory wire encoding.
use vosu_osu_model::source::{Combo, HealthRaw, Judgements, OverlayButton, OverlaySlots};
use vosu_plugin_api::CborValue;

use crate::Error;

#[cold]
#[inline(never)]
pub(super) fn decode_err(ptr: &str) -> Error {
    Error::Decode(format!("invalid selected value at {ptr}"))
}

#[inline]
pub(super) fn as_i64(v: &CborValue, ptr: &str) -> Result<i64, Error> {
    match v {
        CborValue::Integer(n) => i64::try_from(*n).map_err(|_| decode_err(ptr)),
        _ => Err(decode_err(ptr)),
    }
}

#[inline]
pub(super) fn as_opt_i64(v: &CborValue, ptr: &str) -> Result<Option<i64>, Error> {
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
        _ => Err(decode_err(ptr)),
    }
}

#[inline]
pub(super) fn as_opt_f64(v: &CborValue, ptr: &str) -> Result<Option<f64>, Error> {
    if matches!(v, CborValue::Null) {
        Ok(None)
    } else {
        as_f64(v, ptr).map(Some)
    }
}

#[inline]
pub(super) fn as_bool(v: &CborValue, ptr: &str) -> Result<bool, Error> {
    match v {
        CborValue::Bool(b) => Ok(*b),
        _ => Err(decode_err(ptr)),
    }
}

#[inline]
pub(super) fn as_str<'a>(v: &'a CborValue, ptr: &str) -> Result<&'a str, Error> {
    match v {
        CborValue::Text(s) => Ok(s.as_str()),
        _ => Err(decode_err(ptr)),
    }
}

#[inline]
pub(super) fn as_opt_str<'a>(v: &'a CborValue, ptr: &str) -> Result<Option<&'a str>, Error> {
    match v {
        CborValue::Null => Ok(None),
        CborValue::Text(s) => Ok(Some(s.as_str())),
        _ => Err(decode_err(ptr)),
    }
}

#[inline]
pub(super) fn as_map<'a>(
    v: &'a CborValue,
    ptr: &str,
) -> Result<&'a [(CborValue, CborValue)], Error> {
    match v {
        CborValue::Map(m) => Ok(m.as_slice()),
        _ => Err(decode_err(ptr)),
    }
}

#[inline]
pub(super) fn as_array<'a>(v: &'a CborValue, ptr: &str) -> Result<&'a [CborValue], Error> {
    match v {
        CborValue::Array(a) => Ok(a.as_slice()),
        _ => Err(decode_err(ptr)),
    }
}

pub(super) fn parse_number(v: &CborValue, ptr: &str) -> Result<i64, Error> {
    let mut number = None;
    for (k, val) in as_map(v, ptr)? {
        if k.as_text() == Some("number") {
            number = Some(as_i64(val, ptr)?);
        }
    }
    number.ok_or_else(|| decode_err(ptr))
}

pub(super) fn parse_opt_number(v: &CborValue, ptr: &str) -> Result<Option<i64>, Error> {
    let mut number = None;
    for (k, val) in as_map(v, ptr)? {
        if k.as_text() == Some("number") {
            number = as_opt_i64(val, ptr)?;
        }
    }
    Ok(number)
}

pub(super) fn parse_opt_float_box(v: &CborValue, ptr: &str) -> Result<Option<f64>, Error> {
    let mut number = None;
    for (k, val) in as_map(v, ptr)? {
        if k.as_text() == Some("number") {
            number = as_opt_f64(val, ptr)?;
        }
    }
    Ok(number)
}

#[derive(Clone, Copy)]
pub(super) struct ModsRef<'a> {
    pub(super) number: i64,
    pub(super) name: &'a str,
}

pub(super) fn parse_mods<'a>(v: &'a CborValue, ptr: &str) -> Result<ModsRef<'a>, Error> {
    let (mut number, mut name) = (None, None);
    for (k, val) in as_map(v, ptr)? {
        match k.as_text() {
            Some("number") => number = Some(as_i64(val, ptr)?),
            Some("name") => name = Some(as_str(val, ptr)?),
            _ => {}
        }
    }
    Ok(ModsRef {
        number: number.ok_or_else(|| decode_err(ptr))?,
        name: name.ok_or_else(|| decode_err(ptr))?,
    })
}

pub(super) fn parse_combo(v: &CborValue, ptr: &str) -> Result<Combo, Error> {
    let (mut current, mut max) = (None, None);
    for (k, val) in as_map(v, ptr)? {
        match k.as_text() {
            Some("current") => current = Some(as_i64(val, ptr)?),
            Some("max") => max = Some(as_i64(val, ptr)?),
            _ => {}
        }
    }
    Ok(Combo {
        current: current.ok_or_else(|| decode_err(ptr))?,
        max: max.ok_or_else(|| decode_err(ptr))?,
    })
}

pub(super) fn parse_health(v: &CborValue, ptr: &str) -> Result<HealthRaw, Error> {
    let (mut normal, mut smooth) = (None, None);
    for (k, val) in as_map(v, ptr)? {
        match k.as_text() {
            Some("normal") => normal = Some(as_f64(val, ptr)?),
            Some("smooth") => smooth = Some(as_f64(val, ptr)?),
            _ => {}
        }
    }
    Ok(HealthRaw {
        normal: normal.ok_or_else(|| decode_err(ptr))?,
        smooth: smooth.ok_or_else(|| decode_err(ptr))?,
    })
}

pub(super) fn parse_judgements(v: &CborValue, ptr: &str) -> Result<Judgements, Error> {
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
        miss: miss.ok_or_else(|| decode_err(ptr))?,
        meh: meh.ok_or_else(|| decode_err(ptr))?,
        ok: ok.ok_or_else(|| decode_err(ptr))?,
        good: good.ok_or_else(|| decode_err(ptr))?,
        great: great.ok_or_else(|| decode_err(ptr))?,
        perfect: perfect.ok_or_else(|| decode_err(ptr))?,
    })
}

#[derive(Clone, Copy)]
pub(super) struct PlayStats {
    pub(super) slider_end_hits: i64,
    pub(super) small_tick_hit: i64,
    pub(super) large_tick_hit: i64,
    pub(super) small_tick_miss: i64,
    pub(super) large_tick_miss: i64,
    pub(super) large_bonus: i64,
    pub(super) slider_breaks: i64,
}

pub(super) fn parse_play_stats(v: &CborValue, ptr: &str) -> Result<PlayStats, Error> {
    let (mut seh, mut sth, mut lth, mut stm, mut ltm, mut lb, mut sb) =
        (None, None, None, None, None, None, None);
    for (k, val) in as_map(v, ptr)? {
        match k.as_text() {
            Some("sliderEndHits") => seh = Some(as_i64(val, ptr)?),
            Some("smallTickHit") => sth = Some(as_i64(val, ptr)?),
            Some("largeTickHit") => lth = Some(as_i64(val, ptr)?),
            Some("smallTickMiss") => stm = Some(as_i64(val, ptr)?),
            Some("largeTickMiss") => ltm = Some(as_i64(val, ptr)?),
            Some("largeBonus") => lb = Some(as_i64(val, ptr)?),
            Some("sliderBreaks") => sb = Some(as_i64(val, ptr)?),
            _ => {}
        }
    }
    Ok(PlayStats {
        slider_end_hits: seh.ok_or_else(|| decode_err(ptr))?,
        small_tick_hit: sth.ok_or_else(|| decode_err(ptr))?,
        large_tick_hit: lth.ok_or_else(|| decode_err(ptr))?,
        small_tick_miss: stm.ok_or_else(|| decode_err(ptr))?,
        large_tick_miss: ltm.ok_or_else(|| decode_err(ptr))?,
        large_bonus: lb.ok_or_else(|| decode_err(ptr))?,
        slider_breaks: sb.ok_or_else(|| decode_err(ptr))?,
    })
}

#[derive(Clone, Copy)]
pub(super) struct RankRef<'a> {
    pub(super) current: &'a str,
    pub(super) max_this_play: &'a str,
}

pub(super) fn parse_rank<'a>(v: &'a CborValue, ptr: &str) -> Result<RankRef<'a>, Error> {
    let (mut current, mut max_this_play) = (None, None);
    for (k, val) in as_map(v, ptr)? {
        match k.as_text() {
            Some("current") => current = Some(as_str(val, ptr)?),
            Some("maxThisPlay") => max_this_play = Some(as_str(val, ptr)?),
            _ => {}
        }
    }
    Ok(RankRef {
        current: current.ok_or_else(|| decode_err(ptr))?,
        max_this_play: max_this_play.ok_or_else(|| decode_err(ptr))?,
    })
}

pub(super) fn parse_overlay_button(
    v: &CborValue,
    ptr: &str,
) -> Result<Option<OverlayButton>, Error> {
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
        is_pressed: is_pressed.ok_or_else(|| decode_err(ptr))?,
        count: count.ok_or_else(|| decode_err(ptr))?,
    }))
}

pub(super) fn parse_overlay_slots(v: &CborValue, ptr: &str) -> Result<Option<OverlaySlots>, Error> {
    if matches!(v, CborValue::Null) {
        return Ok(None);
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
    Ok(Some(OverlaySlots { k1, k2, m1, m2 }))
}

pub(super) struct BeatmapRef<'a> {
    pub(super) selection_mode: Option<i64>,
    pub(super) id: Option<i64>,
    pub(super) set: Option<i64>,
    pub(super) checksum: Option<&'a str>,
    pub(super) status_number: Option<f64>,
    pub(super) artist: Option<&'a str>,
    pub(super) artist_unicode: Option<&'a str>,
    pub(super) title: Option<&'a str>,
    pub(super) title_unicode: Option<&'a str>,
    pub(super) mapper: Option<&'a str>,
    pub(super) version: Option<&'a str>,
    pub(super) time_live: f64,
    pub(super) time_first: Option<i64>,
    pub(super) time_last: f64,
    pub(super) time_mp3: Option<f64>,
    pub(super) ar_orig: f64,
    pub(super) ar_conv: f64,
    pub(super) cs_orig: f64,
    pub(super) cs_conv: f64,
    pub(super) od_orig: f64,
    pub(super) od_conv: f64,
    pub(super) hp_orig: f64,
    pub(super) hp_conv: f64,
    pub(super) stars_live: f64,
    pub(super) stars_total: f64,
    pub(super) bpm_realtime: f64,
    pub(super) bpm_common: f64,
    pub(super) bpm_min: f64,
    pub(super) bpm_max: f64,
    pub(super) circles: i64,
    pub(super) sliders: i64,
    pub(super) spinners: i64,
    pub(super) holds: i64,
    pub(super) max_combo: i64,
}

pub(super) fn parse_diff_pair(v: &CborValue, ptr: &str) -> Result<(f64, f64), Error> {
    let (mut orig, mut conv) = (None, None);
    for (k, val) in as_map(v, ptr)? {
        match k.as_text() {
            Some("original") => orig = Some(as_f64(val, ptr)?),
            Some("converted") => conv = Some(as_f64(val, ptr)?),
            _ => {}
        }
    }
    Ok((
        orig.ok_or_else(|| decode_err(ptr))?,
        conv.ok_or_else(|| decode_err(ptr))?,
    ))
}

pub(super) fn parse_beatmap<'a>(v: &'a CborValue, ptr: &str) -> Result<BeatmapRef<'a>, Error> {
    let mut selection_mode = None;
    let mut id = None;
    let mut set = None;
    let mut checksum = None;
    let mut status = None;
    let mut artist = None;
    let mut artist_unicode = None;
    let mut title = None;
    let mut title_unicode = None;
    let mut mapper = None;
    let mut version = None;
    let mut time_val = None;
    let mut stats_val = None;
    for (k, val) in as_map(v, ptr)? {
        match k.as_text() {
            Some("selectionMode") => selection_mode = as_opt_i64(val, ptr)?,
            Some("id") => id = as_opt_i64(val, ptr)?,
            Some("set") => set = as_opt_i64(val, ptr)?,
            Some("checksum") => checksum = as_opt_str(val, ptr)?,
            Some("status") => status = Some(parse_opt_float_box(val, ptr)?),
            Some("artist") => artist = as_opt_str(val, ptr)?,
            Some("artistUnicode") => artist_unicode = as_opt_str(val, ptr)?,
            Some("title") => title = as_opt_str(val, ptr)?,
            Some("titleUnicode") => title_unicode = as_opt_str(val, ptr)?,
            Some("mapper") => mapper = as_opt_str(val, ptr)?,
            Some("version") => version = as_opt_str(val, ptr)?,
            Some("time") => time_val = Some(val),
            Some("stats") => stats_val = Some(val),
            _ => {}
        }
    }
    let status_number = status.ok_or_else(|| decode_err(ptr))?;
    let (mut live, mut first, mut last, mut mp3) = (None, None, None, None);
    for (k, val) in as_map(time_val.ok_or_else(|| decode_err(ptr))?, ptr)? {
        match k.as_text() {
            Some("live") => live = Some(as_f64(val, ptr)?),
            Some("firstHitObject") => first = as_opt_i64(val, ptr)?,
            Some("lastObject") => last = Some(as_f64(val, ptr)?),
            Some("mp3Length") => mp3 = as_opt_f64(val, ptr)?,
            _ => {}
        }
    }
    let (mut ar, mut cs, mut od, mut hp) = (None, None, None, None);
    let (mut stars, mut bpm, mut objects, mut max_combo) = (None, None, None, None);
    for (k, val) in as_map(stats_val.ok_or_else(|| decode_err(ptr))?, ptr)? {
        match k.as_text() {
            Some("ar") => ar = Some(parse_diff_pair(val, ptr)?),
            Some("cs") => cs = Some(parse_diff_pair(val, ptr)?),
            Some("od") => od = Some(parse_diff_pair(val, ptr)?),
            Some("hp") => hp = Some(parse_diff_pair(val, ptr)?),
            Some("stars") => {
                let (mut sl, mut st) = (None, None);
                for (sk, sval) in as_map(val, ptr)? {
                    match sk.as_text() {
                        Some("live") => sl = Some(as_f64(sval, ptr)?),
                        Some("total") => st = Some(as_f64(sval, ptr)?),
                        _ => {}
                    }
                }
                stars = Some((
                    sl.ok_or_else(|| decode_err(ptr))?,
                    st.ok_or_else(|| decode_err(ptr))?,
                ));
            }
            Some("bpm") => {
                let (mut rt, mut cm, mut mn, mut mx) = (None, None, None, None);
                for (bk, bval) in as_map(val, ptr)? {
                    match bk.as_text() {
                        Some("realtime") => rt = Some(as_f64(bval, ptr)?),
                        Some("common") => cm = Some(as_f64(bval, ptr)?),
                        Some("min") => mn = Some(as_f64(bval, ptr)?),
                        Some("max") => mx = Some(as_f64(bval, ptr)?),
                        _ => {}
                    }
                }
                bpm = Some((
                    rt.ok_or_else(|| decode_err(ptr))?,
                    cm.ok_or_else(|| decode_err(ptr))?,
                    mn.ok_or_else(|| decode_err(ptr))?,
                    mx.ok_or_else(|| decode_err(ptr))?,
                ));
            }
            Some("objects") => {
                let (mut c, mut sl, mut sp, mut ho) = (None, None, None, None);
                for (ok, oval) in as_map(val, ptr)? {
                    match ok.as_text() {
                        Some("circles") => c = Some(as_i64(oval, ptr)?),
                        Some("sliders") => sl = Some(as_i64(oval, ptr)?),
                        Some("spinners") => sp = Some(as_i64(oval, ptr)?),
                        Some("holds") => ho = Some(as_i64(oval, ptr)?),
                        _ => {}
                    }
                }
                objects = Some((
                    c.ok_or_else(|| decode_err(ptr))?,
                    sl.ok_or_else(|| decode_err(ptr))?,
                    sp.ok_or_else(|| decode_err(ptr))?,
                    ho.ok_or_else(|| decode_err(ptr))?,
                ));
            }
            Some("maxCombo") => max_combo = Some(as_i64(val, ptr)?),
            _ => {}
        }
    }
    let (ar_orig, ar_conv) = ar.ok_or_else(|| decode_err(ptr))?;
    let (cs_orig, cs_conv) = cs.ok_or_else(|| decode_err(ptr))?;
    let (od_orig, od_conv) = od.ok_or_else(|| decode_err(ptr))?;
    let (hp_orig, hp_conv) = hp.ok_or_else(|| decode_err(ptr))?;
    let (stars_live, stars_total) = stars.ok_or_else(|| decode_err(ptr))?;
    let (bpm_realtime, bpm_common, bpm_min, bpm_max) = bpm.ok_or_else(|| decode_err(ptr))?;
    let (circles, sliders, spinners, holds) = objects.ok_or_else(|| decode_err(ptr))?;
    Ok(BeatmapRef {
        selection_mode,
        id,
        set,
        checksum,
        status_number,
        artist,
        artist_unicode,
        title,
        title_unicode,
        mapper,
        version,
        time_live: live.ok_or_else(|| decode_err(ptr))?,
        time_first: first,
        time_last: last.ok_or_else(|| decode_err(ptr))?,
        time_mp3: mp3,
        ar_orig,
        ar_conv,
        cs_orig,
        cs_conv,
        od_orig,
        od_conv,
        hp_orig,
        hp_conv,
        stars_live,
        stars_total,
        bpm_realtime,
        bpm_common,
        bpm_min,
        bpm_max,
        circles,
        sliders,
        spinners,
        holds,
        max_combo: max_combo.ok_or_else(|| decode_err(ptr))?,
    })
}

#[derive(Default)]
pub(super) struct PathsRef<'a> {
    pub(super) stable_game: Option<&'a str>,
    pub(super) stable_songs: Option<&'a str>,
    pub(super) lazer_data: Option<&'a str>,
    pub(super) lazer_files: Option<&'a str>,
    pub(super) beatmap_folder: Option<&'a str>,
    pub(super) beatmap_file: Option<&'a str>,
    pub(super) background: Option<&'a str>,
    pub(super) audio: Option<&'a str>,
    pub(super) skin_folder: Option<&'a str>,
}

pub(super) fn parse_paths<'a>(v: &'a CborValue, ptr: &str) -> Result<PathsRef<'a>, Error> {
    let mut out = PathsRef::default();
    for (k, val) in as_map(v, ptr)? {
        match k.as_text() {
            Some("stable") if !matches!(val, CborValue::Null) => {
                for (sk, sval) in as_map(val, ptr)? {
                    match sk.as_text() {
                        Some("game") => out.stable_game = as_opt_str(sval, ptr)?,
                        Some("songs") => out.stable_songs = as_opt_str(sval, ptr)?,
                        _ => {}
                    }
                }
            }
            Some("lazer") if !matches!(val, CborValue::Null) => {
                for (lk, lval) in as_map(val, ptr)? {
                    match lk.as_text() {
                        Some("data") => out.lazer_data = as_opt_str(lval, ptr)?,
                        Some("files") => out.lazer_files = as_opt_str(lval, ptr)?,
                        _ => {}
                    }
                }
            }
            Some("current") if !matches!(val, CborValue::Null) => {
                for (ck, cval) in as_map(val, ptr)? {
                    match ck.as_text() {
                        Some("beatmapFolder") => out.beatmap_folder = as_opt_str(cval, ptr)?,
                        Some("beatmapFile") => out.beatmap_file = as_opt_str(cval, ptr)?,
                        Some("background") => out.background = as_opt_str(cval, ptr)?,
                        Some("audio") => out.audio = as_opt_str(cval, ptr)?,
                        _ => {}
                    }
                }
            }
            Some("skinFolder") => out.skin_folder = as_opt_str(val, ptr)?,
            _ => {}
        }
    }
    Ok(out)
}

pub(super) struct SeriesRef<'a> {
    pub(super) name: &'a str,
    pub(super) data: &'a [CborValue],
}

pub(super) struct PerformanceRef<'a> {
    pub(super) acc: [f64; 11],
    pub(super) primary: &'a [CborValue],
    pub(super) series: Vec<SeriesRef<'a>>,
    pub(super) xaxis: &'a [CborValue],
}

pub(super) fn parse_performance<'a>(
    v: &'a CborValue,
    ptr: &str,
) -> Result<PerformanceRef<'a>, Error> {
    let mut acc_val = None;
    let mut graph_val = None;
    for (k, val) in as_map(v, ptr)? {
        match k.as_text() {
            Some("accuracy") => acc_val = Some(val),
            Some("graph") => graph_val = Some(val),
            _ => {}
        }
    }
    let mut acc = [0.0_f64; 11];
    for (k, val) in as_map(acc_val.ok_or_else(|| decode_err(ptr))?, ptr)? {
        let key = as_str(k, ptr)?;
        let num = as_f64(val, ptr)?;
        let idx = match key {
            "90" => Some(0),
            "91" => Some(1),
            "92" => Some(2),
            "93" => Some(3),
            "94" => Some(4),
            "95" => Some(5),
            "96" => Some(6),
            "97" => Some(7),
            "98" => Some(8),
            "99" => Some(9),
            "100" => Some(10),
            _ => None,
        };
        if let Some(i) = idx {
            acc[i] = num;
        }
    }
    let (mut primary, mut series_val, mut xaxis) = (None, None, None);
    for (k, val) in as_map(graph_val.ok_or_else(|| decode_err(ptr))?, ptr)? {
        match k.as_text() {
            Some("primary") => primary = Some(as_array(val, ptr)?),
            Some("series") => series_val = Some(as_array(val, ptr)?),
            Some("xaxis") => xaxis = Some(as_array(val, ptr)?),
            _ => {}
        }
    }
    let raw_series = series_val.ok_or_else(|| decode_err(ptr))?;
    let mut series = Vec::with_capacity(raw_series.len());
    for item in raw_series {
        let (mut name, mut data) = (None, None);
        for (k, val) in as_map(item, ptr)? {
            match k.as_text() {
                Some("name") => name = Some(as_str(val, ptr)?),
                Some("data") => data = Some(as_array(val, ptr)?),
                _ => {}
            }
        }
        series.push(SeriesRef {
            name: name.ok_or_else(|| decode_err(ptr))?,
            data: data.ok_or_else(|| decode_err(ptr))?,
        });
    }
    Ok(PerformanceRef {
        acc,
        primary: primary.ok_or_else(|| decode_err(ptr))?,
        series,
        xaxis: xaxis.ok_or_else(|| decode_err(ptr))?,
    })
}

pub(super) struct PlayerRef<'a> {
    pub(super) name: &'a str,
    pub(super) score: f64,
    pub(super) combo: i64,
    pub(super) max_combo: i64,
    pub(super) mods_name: &'a str,
    pub(super) judgements: Judgements,
    pub(super) team: i64,
    pub(super) position: i64,
    pub(super) passing: bool,
}

pub(super) fn parse_leaderboard_state<'a>(
    v: &'a CborValue,
    ptr: &str,
) -> Result<(bool, PlayerRef<'a>), Error> {
    let (mut visible, mut player_val) = (None, None);
    for (k, val) in as_map(v, ptr)? {
        match k.as_text() {
            Some("visible") => visible = Some(as_bool(val, ptr)?),
            Some("player") => player_val = Some(val),
            _ => {}
        }
    }
    let (
        mut name,
        mut score,
        mut combo,
        mut max_combo,
        mut mods,
        mut judgements,
        mut team,
        mut position,
        mut is_passing,
    ) = (None, None, None, None, None, None, None, None, None);
    for (k, val) in as_map(player_val.ok_or_else(|| decode_err(ptr))?, ptr)? {
        match k.as_text() {
            Some("name") => name = Some(as_str(val, ptr)?),
            Some("score") => score = Some(as_f64(val, ptr)?),
            Some("combo") => combo = Some(as_i64(val, ptr)?),
            Some("maxCombo") => max_combo = Some(as_i64(val, ptr)?),
            Some("mods") => mods = Some(parse_mods(val, ptr)?),
            Some("judgements") => judgements = Some(parse_judgements(val, ptr)?),
            Some("team") => team = Some(as_i64(val, ptr)?),
            Some("position") => position = Some(as_i64(val, ptr)?),
            Some("isPassing") => is_passing = Some(as_bool(val, ptr)?),
            _ => {}
        }
    }
    Ok((
        visible.ok_or_else(|| decode_err(ptr))?,
        PlayerRef {
            name: name.ok_or_else(|| decode_err(ptr))?,
            score: score.ok_or_else(|| decode_err(ptr))?,
            combo: combo.ok_or_else(|| decode_err(ptr))?,
            max_combo: max_combo.ok_or_else(|| decode_err(ptr))?,
            mods_name: mods.ok_or_else(|| decode_err(ptr))?.name,
            judgements: judgements.ok_or_else(|| decode_err(ptr))?,
            team: team.ok_or_else(|| decode_err(ptr))?,
            position: position.ok_or_else(|| decode_err(ptr))?,
            passing: is_passing.ok_or_else(|| decode_err(ptr))?,
        },
    ))
}

pub(super) fn parse_leaderboard_slot<'a>(
    v: &'a CborValue,
    ptr: &str,
) -> Result<PlayerRef<'a>, Error> {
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
            Some("name") => name = as_opt_str(val, ptr)?,
            Some("score") => score = Some(as_f64(val, ptr)?),
            Some("combo") => combo = Some(parse_combo(val, ptr)?),
            Some("mods") => mods = Some(parse_mods(val, ptr)?),
            Some("statistics") => statistics = Some(parse_judgements(val, ptr)?),
            Some("team") => team = Some(as_i64(val, ptr)?),
            Some("position") => position = Some(as_i64(val, ptr)?),
            Some("isFailed") => is_failed = Some(as_bool(val, ptr)?),
            _ => {}
        }
    }
    let combo = combo.ok_or_else(|| decode_err(ptr))?;
    Ok(PlayerRef {
        name: name.unwrap_or(""),
        score: score.ok_or_else(|| decode_err(ptr))?,
        combo: combo.current,
        max_combo: combo.max,
        mods_name: mods.ok_or_else(|| decode_err(ptr))?.name,
        judgements: statistics.ok_or_else(|| decode_err(ptr))?,
        team: team.ok_or_else(|| decode_err(ptr))?,
        position: position.ok_or_else(|| decode_err(ptr))?,
        passing: !is_failed.ok_or_else(|| decode_err(ptr))?,
    })
}

pub(super) struct ResultRef<'a> {
    pub(super) name: &'a str,
    pub(super) score: f64,
    pub(super) accuracy: f64,
    pub(super) max_combo: i64,
    pub(super) mods: ModsRef<'a>,
    pub(super) statistics: Judgements,
    pub(super) rank: &'a str,
    pub(super) created_at: &'a str,
}

pub(super) fn parse_result<'a>(v: &'a CborValue, ptr: &str) -> Result<ResultRef<'a>, Error> {
    let (
        mut name,
        mut score,
        mut accuracy,
        mut max_combo,
        mut mods,
        mut statistics,
        mut rank,
        mut created_at,
    ) = (None, None, None, None, None, None, None, None);
    for (k, val) in as_map(v, ptr)? {
        match k.as_text() {
            Some("name") => name = Some(as_str(val, ptr)?),
            Some("score") => score = Some(as_f64(val, ptr)?),
            Some("accuracy") => accuracy = Some(as_f64(val, ptr)?),
            Some("maxCombo") => max_combo = Some(as_i64(val, ptr)?),
            Some("mods") => mods = Some(parse_mods(val, ptr)?),
            Some("statistics") => statistics = Some(parse_judgements(val, ptr)?),
            Some("rank") => rank = Some(as_str(val, ptr)?),
            Some("createdAt") => created_at = Some(as_str(val, ptr)?),
            _ => {}
        }
    }
    Ok(ResultRef {
        name: name.ok_or_else(|| decode_err(ptr))?,
        score: score.ok_or_else(|| decode_err(ptr))?,
        accuracy: accuracy.ok_or_else(|| decode_err(ptr))?,
        max_combo: max_combo.ok_or_else(|| decode_err(ptr))?,
        mods: mods.ok_or_else(|| decode_err(ptr))?,
        statistics: statistics.ok_or_else(|| decode_err(ptr))?,
        rank: rank.ok_or_else(|| decode_err(ptr))?,
        created_at: created_at.ok_or_else(|| decode_err(ptr))?,
    })
}

pub(super) struct ProfileRef<'a> {
    pub(super) raw_login_status: Option<i64>,
    pub(super) name: Option<&'a str>,
    pub(super) accuracy: Option<f64>,
    pub(super) ranked_score: Option<f64>,
    pub(super) id: Option<i64>,
    pub(super) level: Option<f64>,
    pub(super) play_count: Option<i64>,
    pub(super) play_mode: Option<i64>,
    pub(super) rank: Option<i64>,
    pub(super) country_code: Option<i64>,
    pub(super) performance_points: Option<f64>,
    pub(super) raw_bancho_status: Option<i64>,
    pub(super) background_colour: Option<&'a str>,
}

pub(super) fn parse_profile<'a>(v: &'a CborValue, ptr: &str) -> Result<ProfileRef<'a>, Error> {
    let mut user_status = None;
    let mut bancho_status = None;
    let mut mode = None;
    let mut country_code = None;
    let mut id = None;
    let mut name = None;
    let mut ranked_score = None;
    let mut level = None;
    let mut accuracy = None;
    let mut pp = None;
    let mut play_count = None;
    let mut global_rank = None;
    let mut background_colour = None;
    for (k, val) in as_map(v, ptr)? {
        match k.as_text() {
            Some("userStatus") => user_status = Some(parse_opt_number(val, ptr)?),
            Some("banchoStatus") => bancho_status = Some(parse_opt_number(val, ptr)?),
            Some("mode") => mode = Some(parse_opt_number(val, ptr)?),
            Some("countryCode") => country_code = Some(parse_opt_number(val, ptr)?),
            Some("id") => id = as_opt_i64(val, ptr)?,
            Some("name") => name = as_opt_str(val, ptr)?,
            Some("rankedScore") => ranked_score = as_opt_f64(val, ptr)?,
            Some("level") => level = as_opt_f64(val, ptr)?,
            Some("accuracy") => accuracy = as_opt_f64(val, ptr)?,
            Some("pp") => pp = as_opt_f64(val, ptr)?,
            Some("playCount") => play_count = as_opt_i64(val, ptr)?,
            Some("globalRank") => global_rank = as_opt_i64(val, ptr)?,
            Some("backgroundColour") => background_colour = as_opt_str(val, ptr)?,
            _ => {}
        }
    }
    Ok(ProfileRef {
        raw_login_status: user_status.ok_or_else(|| decode_err(ptr))?,
        name,
        accuracy,
        ranked_score,
        id,
        level,
        play_count,
        play_mode: mode.ok_or_else(|| decode_err(ptr))?,
        rank: global_rank,
        country_code: country_code.ok_or_else(|| decode_err(ptr))?,
        performance_points: pp,
        raw_bancho_status: bancho_status.ok_or_else(|| decode_err(ptr))?,
        background_colour,
    })
}


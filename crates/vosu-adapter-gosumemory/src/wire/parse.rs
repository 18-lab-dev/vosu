//! Zero-Serde CBOR parsers for direct gosuMemory wire encoding.
use vosu_adapter_support::cbor_struct_fields;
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
        _ => Err(decode_err(ptr)),
    }
}

/// Matches our `number::float` visitor, which accepts f64, i64, and u64.
#[inline]
pub(super) fn as_number(v: &CborValue, ptr: &str) -> Result<f64, Error> {
    if let CborValue::Integer(n) = v {
        if let Ok(n) = u64::try_from(*n) {
            return Ok(n as f64);
        }
        return i64::try_from(*n)
            .map(|n| n as f64)
            .map_err(|_| decode_err(ptr));
    }
    as_f64(v, ptr)
}

#[inline]
pub(super) fn as_opt_f64(v: &CborValue, ptr: &str) -> Result<Option<f64>, Error> {
    if matches!(v, CborValue::Null) {
        Ok(None)
    } else {
        as_number(v, ptr).map(Some)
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
    cbor_struct_fields!(as_map(v, ptr)?, || decode_err(ptr), |val| {
        Number: "number" => {
            number = Some(as_i64(val, ptr)?);
        }
    });
    number.ok_or_else(|| decode_err(ptr))
}

pub(super) fn parse_opt_number(v: &CborValue, ptr: &str) -> Result<Option<i64>, Error> {
    let mut number = None;
    cbor_struct_fields!(as_map(v, ptr)?, || decode_err(ptr), |val| {
        Number: "number" => {
            number = as_opt_i64(val, ptr)?;
        }
    });
    Ok(number)
}

pub(super) fn parse_opt_float_box(v: &CborValue, ptr: &str) -> Result<Option<f64>, Error> {
    let mut number = None;
    cbor_struct_fields!(as_map(v, ptr)?, || decode_err(ptr), |val| {
        Number: "number" => {
            number = Some(as_opt_f64(val, ptr)?);
        }
    });
    number.ok_or_else(|| decode_err(ptr))
}

#[derive(Clone, Copy)]
pub(super) struct ModsRef<'a> {
    pub(super) number: i64,
    pub(super) name: &'a str,
}

pub(super) fn parse_mods<'a>(v: &'a CborValue, ptr: &str) -> Result<ModsRef<'a>, Error> {
    let (mut number, mut name) = (None, None);
    cbor_struct_fields!(as_map(v, ptr)?, || decode_err(ptr), |val| {
            Number: "number" => number = Some(as_i64(val, ptr)?),
            Name: "name" => name = Some(as_str(val, ptr)?),
    });
    Ok(ModsRef {
        number: number.ok_or_else(|| decode_err(ptr))?,
        name: name.ok_or_else(|| decode_err(ptr))?,
    })
}

pub(super) fn parse_combo(v: &CborValue, ptr: &str) -> Result<Combo, Error> {
    let (mut current, mut max) = (None, None);
    cbor_struct_fields!(as_map(v, ptr)?, || decode_err(ptr), |val| {
            Current: "current" => current = Some(as_i64(val, ptr)?),
            Max: "max" => max = Some(as_i64(val, ptr)?),
    });
    Ok(Combo {
        current: current.ok_or_else(|| decode_err(ptr))?,
        max: max.ok_or_else(|| decode_err(ptr))?,
    })
}

pub(super) fn parse_health(v: &CborValue, ptr: &str) -> Result<HealthRaw, Error> {
    let (mut normal, mut smooth) = (None, None);
    cbor_struct_fields!(as_map(v, ptr)?, || decode_err(ptr), |val| {
            Normal: "normal" => normal = Some(as_f64(val, ptr)?),
            Smooth: "smooth" => smooth = Some(as_f64(val, ptr)?),
    });
    Ok(HealthRaw {
        normal: normal.ok_or_else(|| decode_err(ptr))?,
        smooth: smooth.ok_or_else(|| decode_err(ptr))?,
    })
}

pub(super) fn parse_judgements(v: &CborValue, ptr: &str) -> Result<Judgements, Error> {
    let (mut miss, mut meh, mut ok, mut good, mut great, mut perfect) =
        (None, None, None, None, None, None);
    cbor_struct_fields!(as_map(v, ptr)?, || decode_err(ptr), |val| {
            Miss: "miss" => miss = Some(as_i64(val, ptr)?),
            Meh: "meh" => meh = Some(as_i64(val, ptr)?),
            Ok: "ok" => ok = Some(as_i64(val, ptr)?),
            Good: "good" => good = Some(as_i64(val, ptr)?),
            Great: "great" => great = Some(as_i64(val, ptr)?),
            Perfect: "perfect" => perfect = Some(as_i64(val, ptr)?),
    });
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
    cbor_struct_fields!(as_map(v, ptr)?, || decode_err(ptr), |val| {
            SliderEndHits: "sliderEndHits" => seh = Some(as_i64(val, ptr)?),
            SmallTickHit: "smallTickHit" => sth = Some(as_i64(val, ptr)?),
            LargeTickHit: "largeTickHit" => lth = Some(as_i64(val, ptr)?),
            SmallTickMiss: "smallTickMiss" => stm = Some(as_i64(val, ptr)?),
            LargeTickMiss: "largeTickMiss" => ltm = Some(as_i64(val, ptr)?),
            LargeBonus: "largeBonus" => lb = Some(as_i64(val, ptr)?),
            SliderBreaks: "sliderBreaks" => sb = Some(as_i64(val, ptr)?),
    });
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
    cbor_struct_fields!(as_map(v, ptr)?, || decode_err(ptr), |val| {
            Current: "current" => current = Some(as_str(val, ptr)?),
            MaxThisPlay: "maxThisPlay" => max_this_play = Some(as_str(val, ptr)?),
    });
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
    cbor_struct_fields!(as_map(v, ptr)?, || decode_err(ptr), |val| {
            IsPressed: "isPressed" => is_pressed = Some(as_bool(val, ptr)?),
            Count: "count" => count = Some(as_i64(val, ptr)?),
    });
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
    cbor_struct_fields!(as_map(v, ptr)?, || decode_err(ptr), |val| {
            K1: "k1" => k1 = parse_overlay_button(val, ptr)?,
            K2: "k2" => k2 = parse_overlay_button(val, ptr)?,
            M1: "m1" => m1 = parse_overlay_button(val, ptr)?,
            M2: "m2" => m2 = parse_overlay_button(val, ptr)?,
    });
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
    cbor_struct_fields!(as_map(v, ptr)?, || decode_err(ptr), |val| {
            Original: "original" => orig = Some(as_number(val, ptr)?),
            Converted: "converted" => conv = Some(as_number(val, ptr)?),
    });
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
    cbor_struct_fields!(as_map(v, ptr)?, || decode_err(ptr), |val| {
            SelectionMode: "selectionMode" => selection_mode = as_opt_i64(val, ptr)?,
            Id: "id" => id = as_opt_i64(val, ptr)?,
            Set: "set" => set = as_opt_i64(val, ptr)?,
            Checksum: "checksum" => checksum = as_opt_str(val, ptr)?,
            Status: "status" => status = Some(parse_opt_float_box(val, ptr)?),
            Artist: "artist" => artist = as_opt_str(val, ptr)?,
            ArtistUnicode: "artistUnicode" => artist_unicode = as_opt_str(val, ptr)?,
            Title: "title" => title = as_opt_str(val, ptr)?,
            TitleUnicode: "titleUnicode" => title_unicode = as_opt_str(val, ptr)?,
            Mapper: "mapper" => mapper = as_opt_str(val, ptr)?,
            Version: "version" => version = as_opt_str(val, ptr)?,
            Time: "time" => time_val = Some(val),
            Stats: "stats" => stats_val = Some(val),
    });
    let status_number = status.ok_or_else(|| decode_err(ptr))?;
    let (mut live, mut first, mut last, mut mp3) = (None, None, None, None);
    cbor_struct_fields!(as_map(time_val.ok_or_else(|| decode_err(ptr))?, ptr)?, || decode_err(ptr), |val| {
            Live: "live" => live = Some(as_number(val, ptr)?),
            FirstHitObject: "firstHitObject" => first = as_opt_i64(val, ptr)?,
            LastObject: "lastObject" => last = Some(as_number(val, ptr)?),
            Mp3Length: "mp3Length" => mp3 = Some(as_opt_f64(val, ptr)?),
    });
    let (mut ar, mut cs, mut od, mut hp) = (None, None, None, None);
    let (mut stars, mut bpm, mut objects, mut max_combo) = (None, None, None, None);
    cbor_struct_fields!(as_map(stats_val.ok_or_else(|| decode_err(ptr))?, ptr)?, || decode_err(ptr), |val| {
            Ar: "ar" => ar = Some(parse_diff_pair(val, ptr)?),
            Cs: "cs" => cs = Some(parse_diff_pair(val, ptr)?),
            Od: "od" => od = Some(parse_diff_pair(val, ptr)?),
            Hp: "hp" => hp = Some(parse_diff_pair(val, ptr)?),
            Stars: "stars" => {
                let (mut sl, mut st) = (None, None);
                cbor_struct_fields!(as_map(val, ptr)?, || decode_err(ptr), |sval| {
                        Live: "live" => sl = Some(as_number(sval, ptr)?),
                        Total: "total" => st = Some(as_number(sval, ptr)?),
                });
                stars = Some((
                    sl.ok_or_else(|| decode_err(ptr))?,
                    st.ok_or_else(|| decode_err(ptr))?,
                ));
            },
            Bpm: "bpm" => {
                let (mut rt, mut cm, mut mn, mut mx) = (None, None, None, None);
                cbor_struct_fields!(as_map(val, ptr)?, || decode_err(ptr), |bval| {
                        Realtime: "realtime" => rt = Some(as_number(bval, ptr)?),
                        Common: "common" => cm = Some(as_number(bval, ptr)?),
                        Min: "min" => mn = Some(as_number(bval, ptr)?),
                        Max: "max" => mx = Some(as_number(bval, ptr)?),
                });
                bpm = Some((
                    rt.ok_or_else(|| decode_err(ptr))?,
                    cm.ok_or_else(|| decode_err(ptr))?,
                    mn.ok_or_else(|| decode_err(ptr))?,
                    mx.ok_or_else(|| decode_err(ptr))?,
                ));
            },
            Objects: "objects" => {
                let (mut c, mut sl, mut sp, mut ho) = (None, None, None, None);
                cbor_struct_fields!(as_map(val, ptr)?, || decode_err(ptr), |oval| {
                        Circles: "circles" => c = Some(as_i64(oval, ptr)?),
                        Sliders: "sliders" => sl = Some(as_i64(oval, ptr)?),
                        Spinners: "spinners" => sp = Some(as_i64(oval, ptr)?),
                        Holds: "holds" => ho = Some(as_i64(oval, ptr)?),
                });
                objects = Some((
                    c.ok_or_else(|| decode_err(ptr))?,
                    sl.ok_or_else(|| decode_err(ptr))?,
                    sp.ok_or_else(|| decode_err(ptr))?,
                    ho.ok_or_else(|| decode_err(ptr))?,
                ));
            },
            MaxCombo: "maxCombo" => max_combo = Some(as_i64(val, ptr)?),
    });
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
        time_mp3: mp3.ok_or_else(|| decode_err(ptr))?,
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
    cbor_struct_fields!(as_map(v, ptr)?, || decode_err(ptr), |val| {
            Stable: "stable" => if !matches!(val, CborValue::Null) {
                cbor_struct_fields!(as_map(val, ptr)?, || decode_err(ptr), |sval| {
                        Game: "game" => out.stable_game = as_opt_str(sval, ptr)?,
                        Songs: "songs" => out.stable_songs = as_opt_str(sval, ptr)?,
                });
            },
            Lazer: "lazer" => if !matches!(val, CborValue::Null) {
                cbor_struct_fields!(as_map(val, ptr)?, || decode_err(ptr), |lval| {
                        Data: "data" => out.lazer_data = as_opt_str(lval, ptr)?,
                        Files: "files" => out.lazer_files = as_opt_str(lval, ptr)?,
                });
            },
            Current: "current" => if !matches!(val, CborValue::Null) {
                cbor_struct_fields!(as_map(val, ptr)?, || decode_err(ptr), |cval| {
                        BeatmapFolder: "beatmapFolder" => out.beatmap_folder = as_opt_str(cval, ptr)?,
                        BeatmapFile: "beatmapFile" => out.beatmap_file = as_opt_str(cval, ptr)?,
                        Background: "background" => out.background = as_opt_str(cval, ptr)?,
                        Audio: "audio" => out.audio = as_opt_str(cval, ptr)?,
                });
            },
            SkinFolder: "skinFolder" => out.skin_folder = as_opt_str(val, ptr)?,
    });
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
    cbor_struct_fields!(as_map(v, ptr)?, || decode_err(ptr), |val| {
            Accuracy: "accuracy" => acc_val = Some(val),
            Graph: "graph" => graph_val = Some(val),
    });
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
    cbor_struct_fields!(as_map(graph_val.ok_or_else(|| decode_err(ptr))?, ptr)?, || decode_err(ptr), |val| {
            Primary: "primary" => primary = Some(as_array(val, ptr)?),
            Series: "series" => series_val = Some(as_array(val, ptr)?),
            Xaxis: "xaxis" => xaxis = Some(as_array(val, ptr)?),
    });
    let raw_series = series_val.ok_or_else(|| decode_err(ptr))?;
    let mut series = Vec::with_capacity(raw_series.len());
    for item in raw_series {
        let (mut name, mut data) = (None, None);
        cbor_struct_fields!(as_map(item, ptr)?, || decode_err(ptr), |val| {
                Name: "name" => name = Some(as_str(val, ptr)?),
                Data: "data" => data = Some(as_array(val, ptr)?),
        });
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
    cbor_struct_fields!(as_map(v, ptr)?, || decode_err(ptr), |val| {
            Visible: "visible" => visible = Some(as_bool(val, ptr)?),
            Player: "player" => player_val = Some(val),
    });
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
    cbor_struct_fields!(as_map(player_val.ok_or_else(|| decode_err(ptr))?, ptr)?, || decode_err(ptr), |val| {
            Name: "name" => name = Some(as_str(val, ptr)?),
            Score: "score" => score = Some(as_number(val, ptr)?),
            Combo: "combo" => combo = Some(as_i64(val, ptr)?),
            MaxCombo: "maxCombo" => max_combo = Some(as_i64(val, ptr)?),
            Mods: "mods" => mods = Some(parse_mods(val, ptr)?),
            Judgements: "judgements" => judgements = Some(parse_judgements(val, ptr)?),
            Team: "team" => team = Some(as_i64(val, ptr)?),
            Position: "position" => position = Some(as_i64(val, ptr)?),
            IsPassing: "isPassing" => is_passing = Some(as_bool(val, ptr)?),
    });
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
    cbor_struct_fields!(as_map(v, ptr)?, || decode_err(ptr), |val| {
            Name: "name" => name = as_opt_str(val, ptr)?,
            Score: "score" => score = Some(as_number(val, ptr)?),
            Combo: "combo" => combo = Some(parse_combo(val, ptr)?),
            Mods: "mods" => mods = Some(parse_mods(val, ptr)?),
            Statistics: "statistics" => statistics = Some(parse_judgements(val, ptr)?),
            Team: "team" => team = Some(as_i64(val, ptr)?),
            Position: "position" => position = Some(as_i64(val, ptr)?),
            IsFailed: "isFailed" => is_failed = Some(as_bool(val, ptr)?),
    });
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
    cbor_struct_fields!(as_map(v, ptr)?, || decode_err(ptr), |val| {
            Name: "name" => name = Some(as_str(val, ptr)?),
            Score: "score" => score = Some(as_number(val, ptr)?),
            Accuracy: "accuracy" => accuracy = Some(as_number(val, ptr)?),
            MaxCombo: "maxCombo" => max_combo = Some(as_i64(val, ptr)?),
            Mods: "mods" => mods = Some(parse_mods(val, ptr)?),
            Statistics: "statistics" => statistics = Some(parse_judgements(val, ptr)?),
            Rank: "rank" => rank = Some(as_str(val, ptr)?),
            CreatedAt: "createdAt" => created_at = Some(as_str(val, ptr)?),
    });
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
    cbor_struct_fields!(as_map(v, ptr)?, || decode_err(ptr), |val| {
            UserStatus: "userStatus" => user_status = Some(parse_opt_number(val, ptr)?),
            BanchoStatus: "banchoStatus" => bancho_status = Some(parse_opt_number(val, ptr)?),
            Mode: "mode" => mode = Some(parse_opt_number(val, ptr)?),
            CountryCode: "countryCode" => country_code = Some(parse_opt_number(val, ptr)?),
            Id: "id" => id = as_opt_i64(val, ptr)?,
            Name: "name" => name = as_opt_str(val, ptr)?,
            RankedScore: "rankedScore" => ranked_score = Some(as_opt_f64(val, ptr)?),
            Level: "level" => level = Some(as_opt_f64(val, ptr)?),
            Accuracy: "accuracy" => accuracy = Some(as_opt_f64(val, ptr)?),
            Pp: "pp" => pp = Some(as_opt_f64(val, ptr)?),
            PlayCount: "playCount" => play_count = as_opt_i64(val, ptr)?,
            GlobalRank: "globalRank" => global_rank = as_opt_i64(val, ptr)?,
            BackgroundColour: "backgroundColour" => background_colour = as_opt_str(val, ptr)?,
    });
    Ok(ProfileRef {
        raw_login_status: user_status.ok_or_else(|| decode_err(ptr))?,
        name,
        accuracy: accuracy.ok_or_else(|| decode_err(ptr))?,
        ranked_score: ranked_score.ok_or_else(|| decode_err(ptr))?,
        id,
        level: level.ok_or_else(|| decode_err(ptr))?,
        play_count,
        play_mode: mode.ok_or_else(|| decode_err(ptr))?,
        rank: global_rank,
        country_code: country_code.ok_or_else(|| decode_err(ptr))?,
        performance_points: pp.ok_or_else(|| decode_err(ptr))?,
        raw_bancho_status: bancho_status.ok_or_else(|| decode_err(ptr))?,
        background_colour,
    })
}

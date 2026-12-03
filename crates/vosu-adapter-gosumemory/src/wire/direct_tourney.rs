//! Direct CBOR tournament parser and writer for gosuMemory `/json`.
use vosu_adapter_support::json::{push_bool, push_js_number, push_str, write_i64};
use vosu_osu_model::{
    JsNumberBuffer,
    source::{Combo, HealthRaw, Judgements, TourneyAvailability},
};
use vosu_plugin_api::CborValue;

use super::parse::{
    ModsRef, RankRef, as_array, as_bool, as_f64, as_i64, as_map, as_str, decode_err, parse_combo,
    parse_health, parse_judgements, parse_mods, parse_number, parse_play_stats, parse_rank,
};
use crate::Error;

pub(super) struct TourneyMsgRef<'a> {
    pub(super) timestamp: &'a str,
    pub(super) name: &'a str,
    pub(super) message: &'a str,
}

pub(super) struct TourneyClientRef<'a> {
    pub(super) team: &'a str,
    pub(super) user_id: i64,
    pub(super) user_name: &'a str,
    pub(super) user_country: &'a str,
    pub(super) user_accuracy: f64,
    pub(super) user_ranked_score: f64,
    pub(super) user_play_count: i64,
    pub(super) user_global_rank: i64,
    pub(super) user_total_pp: f64,
    pub(super) play_mode: i64,
    pub(super) play_name: &'a str,
    pub(super) play_score: f64,
    pub(super) play_accuracy: f64,
    pub(super) play_combo: Combo,
    pub(super) play_health: HealthRaw,
    pub(super) play_judgements: Judgements,
    pub(super) play_slider_breaks: i64,
    pub(super) play_rank: RankRef<'a>,
    pub(super) play_unstable_rate: f64,
    pub(super) play_hit_errors: &'a [CborValue],
    pub(super) play_mods: ModsRef<'a>,
}

pub(super) struct TourneyRef<'a> {
    pub(super) ipc_state: i64,
    pub(super) best_of: i64,
    pub(super) team_left: &'a str,
    pub(super) team_right: &'a str,
    pub(super) points_left: i64,
    pub(super) points_right: i64,
    pub(super) score_visible: bool,
    pub(super) stars_visible: bool,
    pub(super) chat: Vec<TourneyMsgRef<'a>>,
    pub(super) score_left: f64,
    pub(super) score_right: f64,
    pub(super) clients: Vec<TourneyClientRef<'a>>,
}

pub(super) fn parse_tourney_availability(
    v: &CborValue,
    ptr: &str,
) -> Result<TourneyAvailability, Error> {
    match as_str(v, ptr)? {
        "pending" => Ok(TourneyAvailability::Pending),
        "ready" => Ok(TourneyAvailability::Ready),
        "missingScore" => Ok(TourneyAvailability::MissingScore),
        _ => Err(decode_err(ptr)),
    }
}

pub(super) fn parse_tourney<'a>(
    v: &'a CborValue,
    ptr: &str,
) -> Result<Option<TourneyRef<'a>>, Error> {
    if matches!(v, CborValue::Null) {
        return Ok(None);
    }
    let (
        mut ipc_state,
        mut best_of,
        mut team,
        mut points,
        mut score_visible,
        mut stars_visible,
        mut chat_val,
        mut total_score,
        mut clients_val,
    ) = (None, None, None, None, None, None, None, None, None);
    for (k, val) in as_map(v, ptr)? {
        match k.as_text() {
            Some("ipcState") => ipc_state = Some(as_i64(val, ptr)?),
            Some("bestOf") => best_of = Some(as_i64(val, ptr)?),
            Some("team") => {
                let (mut l, mut r) = (None, None);
                for (sk, sval) in as_map(val, ptr)? {
                    match sk.as_text() {
                        Some("left") => l = Some(as_str(sval, ptr)?),
                        Some("right") => r = Some(as_str(sval, ptr)?),
                        _ => {}
                    }
                }
                team = Some((
                    l.ok_or_else(|| decode_err(ptr))?,
                    r.ok_or_else(|| decode_err(ptr))?,
                ));
            }
            Some("points") => {
                let (mut l, mut r) = (None, None);
                for (sk, sval) in as_map(val, ptr)? {
                    match sk.as_text() {
                        Some("left") => l = Some(as_i64(sval, ptr)?),
                        Some("right") => r = Some(as_i64(sval, ptr)?),
                        _ => {}
                    }
                }
                points = Some((
                    l.ok_or_else(|| decode_err(ptr))?,
                    r.ok_or_else(|| decode_err(ptr))?,
                ));
            }
            Some("scoreVisible") => score_visible = Some(as_bool(val, ptr)?),
            Some("starsVisible") => stars_visible = Some(as_bool(val, ptr)?),
            Some("chat") => chat_val = Some(as_array(val, ptr)?),
            Some("totalScore") => {
                let (mut l, mut r) = (None, None);
                for (sk, sval) in as_map(val, ptr)? {
                    match sk.as_text() {
                        Some("left") => l = Some(as_f64(sval, ptr)?),
                        Some("right") => r = Some(as_f64(sval, ptr)?),
                        _ => {}
                    }
                }
                total_score = Some((
                    l.ok_or_else(|| decode_err(ptr))?,
                    r.ok_or_else(|| decode_err(ptr))?,
                ));
            }
            Some("clients") => clients_val = Some(as_array(val, ptr)?),
            _ => {}
        }
    }
    let raw_chat = chat_val.ok_or_else(|| decode_err(ptr))?;
    let mut chat = Vec::with_capacity(raw_chat.len());
    for item in raw_chat {
        let (mut ts, mut name, mut msg) = (None, None, None);
        for (k, val) in as_map(item, ptr)? {
            match k.as_text() {
                Some("timestamp") => ts = Some(as_str(val, ptr)?),
                Some("name") => name = Some(as_str(val, ptr)?),
                Some("message") => msg = Some(as_str(val, ptr)?),
                _ => {}
            }
        }
        chat.push(TourneyMsgRef {
            timestamp: ts.ok_or_else(|| decode_err(ptr))?,
            name: name.ok_or_else(|| decode_err(ptr))?,
            message: msg.ok_or_else(|| decode_err(ptr))?,
        });
    }
    let raw_clients = clients_val.ok_or_else(|| decode_err(ptr))?;
    let mut clients = Vec::with_capacity(raw_clients.len());
    for item in raw_clients {
        clients.push(parse_tourney_client(item, ptr)?);
    }
    let (team_left, team_right) = team.ok_or_else(|| decode_err(ptr))?;
    let (points_left, points_right) = points.ok_or_else(|| decode_err(ptr))?;
    let (score_left, score_right) = total_score.ok_or_else(|| decode_err(ptr))?;
    Ok(Some(TourneyRef {
        ipc_state: ipc_state.ok_or_else(|| decode_err(ptr))?,
        best_of: best_of.ok_or_else(|| decode_err(ptr))?,
        team_left,
        team_right,
        points_left,
        points_right,
        score_visible: score_visible.ok_or_else(|| decode_err(ptr))?,
        stars_visible: stars_visible.ok_or_else(|| decode_err(ptr))?,
        chat,
        score_left,
        score_right,
        clients,
    }))
}

pub(super) fn parse_tourney_client<'a>(
    v: &'a CborValue,
    ptr: &str,
) -> Result<TourneyClientRef<'a>, Error> {
    let (mut team, mut user_val, mut play_val) = (None, None, None);
    for (k, val) in as_map(v, ptr)? {
        match k.as_text() {
            Some("team") => team = Some(as_str(val, ptr)?),
            Some("user") => user_val = Some(val),
            Some("play") => play_val = Some(val),
            _ => {}
        }
    }
    let (mut id, mut uname, mut country, mut uacc, mut rscore, mut pcount, mut grank, mut tpp) =
        (None, None, None, None, None, None, None, None);
    for (k, val) in as_map(user_val.ok_or_else(|| decode_err(ptr))?, ptr)? {
        match k.as_text() {
            Some("id") => id = Some(as_i64(val, ptr)?),
            Some("name") => uname = Some(as_str(val, ptr)?),
            Some("country") => country = Some(as_str(val, ptr)?),
            Some("accuracy") => uacc = Some(as_f64(val, ptr)?),
            Some("rankedScore") => rscore = Some(as_f64(val, ptr)?),
            Some("playCount") => pcount = Some(as_i64(val, ptr)?),
            Some("globalRank") => grank = Some(as_i64(val, ptr)?),
            Some("totalPP") => tpp = Some(as_f64(val, ptr)?),
            _ => {}
        }
    }
    let (
        mut pname,
        mut pmode,
        mut pscore,
        mut pacc,
        mut pcombo,
        mut phealth,
        mut pjudge,
        mut pstats,
        mut phits,
        mut pmods,
        mut prank,
        mut pur,
    ) = (
        None, None, None, None, None, None, None, None, None, None, None, None,
    );
    for (k, val) in as_map(play_val.ok_or_else(|| decode_err(ptr))?, ptr)? {
        match k.as_text() {
            Some("playerName") => pname = Some(as_str(val, ptr)?),
            Some("mode") => pmode = Some(parse_number(val, ptr)?),
            Some("score") => pscore = Some(as_f64(val, ptr)?),
            Some("accuracy") => pacc = Some(as_f64(val, ptr)?),
            Some("combo") => pcombo = Some(parse_combo(val, ptr)?),
            Some("healthRaw") => phealth = Some(parse_health(val, ptr)?),
            Some("rawJudgements") => pjudge = Some(parse_judgements(val, ptr)?),
            Some("statistics") => pstats = Some(parse_play_stats(val, ptr)?),
            Some("hitErrors") => {
                let mut all = None;
                for (hk, hval) in as_map(val, ptr)? {
                    if hk.as_text() == Some("all") {
                        all = Some(as_array(hval, ptr)?);
                    }
                }
                phits = Some(all.ok_or_else(|| decode_err(ptr))?);
            }
            Some("mods") => pmods = Some(parse_mods(val, ptr)?),
            Some("rank") => prank = Some(parse_rank(val, ptr)?),
            Some("unstableRate") => pur = Some(as_f64(val, ptr)?),
            _ => {}
        }
    }
    Ok(TourneyClientRef {
        team: team.ok_or_else(|| decode_err(ptr))?,
        user_id: id.ok_or_else(|| decode_err(ptr))?,
        user_name: uname.ok_or_else(|| decode_err(ptr))?,
        user_country: country.ok_or_else(|| decode_err(ptr))?,
        user_accuracy: uacc.ok_or_else(|| decode_err(ptr))?,
        user_ranked_score: rscore.ok_or_else(|| decode_err(ptr))?,
        user_play_count: pcount.ok_or_else(|| decode_err(ptr))?,
        user_global_rank: grank.ok_or_else(|| decode_err(ptr))?,
        user_total_pp: tpp.ok_or_else(|| decode_err(ptr))?,
        play_mode: pmode.ok_or_else(|| decode_err(ptr))?,
        play_name: pname.ok_or_else(|| decode_err(ptr))?,
        play_score: pscore.ok_or_else(|| decode_err(ptr))?,
        play_accuracy: pacc.ok_or_else(|| decode_err(ptr))?,
        play_combo: pcombo.ok_or_else(|| decode_err(ptr))?,
        play_health: phealth.ok_or_else(|| decode_err(ptr))?,
        play_judgements: pjudge.ok_or_else(|| decode_err(ptr))?,
        play_slider_breaks: pstats.ok_or_else(|| decode_err(ptr))?.slider_breaks,
        play_rank: prank.ok_or_else(|| decode_err(ptr))?,
        play_unstable_rate: pur.ok_or_else(|| decode_err(ptr))?,
        play_hit_errors: phits.ok_or_else(|| decode_err(ptr))?,
        play_mods: pmods.ok_or_else(|| decode_err(ptr))?,
    })
}

pub(super) fn write_f64_cbor_array(
    out: &mut Vec<u8>,
    items: &[CborValue],
    ptr: &str,
) -> Result<(), Error> {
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
pub(super) fn push_mods(out: &mut Vec<u8>, mods: ModsRef<'_>) {
    out.extend_from_slice(b"{\"num\":");
    write_i64(out, mods.number);
    out.extend_from_slice(b",\"str\":");
    push_str(out, mods.name);
    out.push(b'}');
}

#[inline]
pub(super) fn write_tourney(
    out: &mut Vec<u8>,
    t: &TourneyRef<'_>,
    lazer: bool,
) -> Result<(), Error> {
    out.extend_from_slice(b"{\"manager\":{\"ipcState\":");
    write_i64(out, t.ipc_state);
    out.extend_from_slice(b",\"bestOF\":");
    write_i64(out, t.best_of);
    out.extend_from_slice(b",\"teamName\":{\"left\":");
    push_str(out, t.team_left);
    out.extend_from_slice(b",\"right\":");
    push_str(out, t.team_right);
    out.extend_from_slice(b"},\"stars\":{\"left\":");
    write_i64(out, t.points_left);
    out.extend_from_slice(b",\"right\":");
    write_i64(out, t.points_right);
    out.extend_from_slice(b"},\"bools\":{\"scoreVisible\":");
    push_bool(out, t.score_visible);
    out.extend_from_slice(b",\"starsVisible\":");
    push_bool(out, t.stars_visible);
    out.extend_from_slice(b"},\"chat\":[");
    for (i, m) in t.chat.iter().enumerate() {
        if i != 0 {
            out.push(b',');
        }
        let team = t
            .clients
            .iter()
            .find(|c| c.user_name == m.name)
            .map(|c| c.team)
            .unwrap_or(if m.name == "BanchoBot" {
                "bot"
            } else {
                "unknown"
            });
        out.extend_from_slice(b"{\"team\":");
        push_str(out, team);
        out.extend_from_slice(b",\"time\":");
        push_str(out, m.timestamp);
        out.extend_from_slice(b",\"name\":");
        push_str(out, m.name);
        out.extend_from_slice(b",\"messageBody\":");
        push_str(out, m.message);
        out.push(b'}');
    }
    out.extend_from_slice(b"],\"gameplay\":{\"score\":{\"left\":");
    push_js_number(out, t.score_left);
    out.extend_from_slice(b",\"right\":");
    push_js_number(out, t.score_right);
    out.extend_from_slice(b"}}},\"ipcClients\":[");
    for (i, c) in t.clients.iter().enumerate() {
        if i != 0 {
            out.push(b',');
        }
        let h = &c.play_judgements;
        out.extend_from_slice(b"{\"team\":");
        push_str(out, c.team);
        out.extend_from_slice(b",\"spectating\":{\"name\":");
        push_str(out, c.user_name);
        out.extend_from_slice(b",\"country\":");
        push_str(out, c.user_country);
        out.extend_from_slice(b",\"userID\":");
        write_i64(out, c.user_id);
        out.extend_from_slice(b",\"accuracy\":");
        push_js_number(out, c.user_accuracy);
        out.extend_from_slice(b",\"rankedScore\":");
        push_js_number(out, c.user_ranked_score);
        out.extend_from_slice(b",\"playCount\":");
        write_i64(out, c.user_play_count);
        out.extend_from_slice(b",\"globalRank\":");
        write_i64(out, c.user_global_rank);
        out.extend_from_slice(b",\"totalPP\":");
        push_js_number(out, c.user_total_pp);
        out.extend_from_slice(b"},\"gameplay\":{\"gameMode\":");
        write_i64(out, c.play_mode);
        out.extend_from_slice(b",\"name\":");
        push_str(out, c.play_name);
        out.extend_from_slice(b",\"score\":");
        push_js_number(out, c.play_score);
        out.extend_from_slice(b",\"accuracy\":");
        push_js_number(out, c.play_accuracy);
        out.extend_from_slice(b",\"combo\":{\"current\":");
        write_i64(out, c.play_combo.current);
        out.extend_from_slice(b",\"max\":");
        write_i64(out, c.play_combo.max);
        out.extend_from_slice(b"},\"hp\":{\"normal\":");
        push_js_number(out, c.play_health.normal);
        out.extend_from_slice(b",\"smooth\":");
        push_js_number(out, c.play_health.smooth);
        out.extend_from_slice(b"},\"hits\":{\"0\":");
        write_i64(out, h.miss);
        out.extend_from_slice(b",\"50\":");
        write_i64(out, h.meh);
        out.extend_from_slice(b",\"100\":");
        write_i64(out, h.ok);
        out.extend_from_slice(b",\"300\":");
        write_i64(out, h.great);
        out.extend_from_slice(b",\"geki\":");
        write_i64(out, h.perfect);
        out.extend_from_slice(b",\"katu\":");
        write_i64(out, h.good);
        out.extend_from_slice(b",\"sliderBreaks\":");
        write_i64(out, c.play_slider_breaks);
        out.extend_from_slice(b",\"grade\":{\"current\":");
        push_str(out, c.play_rank.current);
        out.extend_from_slice(b",\"maxThisPlay\":");
        push_str(out, if lazer { "" } else { c.play_rank.max_this_play });
        out.extend_from_slice(b"},\"unstableRate\":");
        push_js_number(out, c.play_unstable_rate);
        out.extend_from_slice(b",\"hitErrorArray\":");
        write_f64_cbor_array(out, c.play_hit_errors, "/tourney")?;
        out.extend_from_slice(b"},\"mods\":");
        push_mods(out, c.play_mods);
        out.extend_from_slice(b"}}");
    }
    out.extend_from_slice(b"]}");
    Ok(())
}


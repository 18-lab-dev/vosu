//! Single-pass slot table over `CapturedSelection::values` for streamCompanion.
use vosu_plugin_api::CborValue;
use vosu_surface::state::CapturedSelection;

use crate::{Error, view::POINTERS};

const SLOT_COUNT: usize = 27;

#[derive(Clone, Copy)]
#[repr(usize)]
pub(super) enum Slot {
    Beatmap = 0,
    Paths = 1,
    PlayPlayerName = 2,
    PlayMode = 3,
    PlayScore = 4,
    PlayCombo = 5,
    PlayAccuracy = 6,
    PlayHealth = 7,
    PlayJudgements = 8,
    PlayRetries = 9,
    PlayUnstableRate = 10,
    PlayMods = 11,
    PlayRank = 12,
    PlayStatistics = 13,
    Profile = 14,
    SessionState = 15,
    WatchingReplay = 16,
    ChatStatus = 17,
    InterfaceVisible = 18,
    LeaderboardSetting = 19,
    KeysOverlay = 20,
    HitErrors = 21,
    Leaderboard = 22,
    LeaderboardState = 23,
    PlayPp = 24,
    PerfAccuracy = 25,
    ResultMode = 26,
}

fn pointer_slot(pointer: &str) -> Option<usize> {
    Some(match pointer {
        "/beatmap" => Slot::Beatmap as usize,
        "/internal/paths" => Slot::Paths as usize,
        "/play/playerName" => Slot::PlayPlayerName as usize,
        "/play/mode" => Slot::PlayMode as usize,
        "/play/score" => Slot::PlayScore as usize,
        "/play/combo" => Slot::PlayCombo as usize,
        "/play/accuracyPercent" => Slot::PlayAccuracy as usize,
        "/play/healthRaw" => Slot::PlayHealth as usize,
        "/play/judgements" => Slot::PlayJudgements as usize,
        "/play/retries" => Slot::PlayRetries as usize,
        "/play/preciseUnstableRate" => Slot::PlayUnstableRate as usize,
        "/play/mods" => Slot::PlayMods as usize,
        "/play/rank" => Slot::PlayRank as usize,
        "/play/statistics" => Slot::PlayStatistics as usize,
        "/profile" => Slot::Profile as usize,
        "/session/state" => Slot::SessionState as usize,
        "/session/watchingReplay" => Slot::WatchingReplay as usize,
        "/settings/chatVisibilityStatus" => Slot::ChatStatus as usize,
        "/settings/interfaceVisible" => Slot::InterfaceVisible as usize,
        "/settings/leaderboard" => Slot::LeaderboardSetting as usize,
        "/keys/overlay" => Slot::KeysOverlay as usize,
        "/play/hitErrors/all" => Slot::HitErrors as usize,
        "/leaderboard" => Slot::Leaderboard as usize,
        "/leaderboardState" => Slot::LeaderboardState as usize,
        "/play/pp" => Slot::PlayPp as usize,
        "/performance/accuracy" => Slot::PerfAccuracy as usize,
        "/result/mode" => Slot::ResultMode as usize,
        _ => return None,
    })
}

pub(super) struct ScSlots<'a> {
    values: [&'a CborValue; SLOT_COUNT],
    pub(super) beatmap_stats: Option<&'a CborValue>,
    pub(super) beatmap_time_live: Option<&'a CborValue>,
}

fn resolve_prefix<'a>(
    capture: &'a CapturedSelection,
    pointer: &str,
) -> Result<&'a CborValue, Error> {
    let entry = capture
        .values
        .iter()
        .filter(|entry| {
            entry.ns == "vosu.osu"
                && (entry.pointer == pointer
                    || pointer
                        .strip_prefix(&entry.pointer)
                        .is_some_and(|rest| rest.starts_with('/')))
        })
        .max_by_key(|entry| entry.pointer.len())
        .ok_or(Error::NotReady)?;
    if entry.error.is_some() {
        return Err(Error::NotReady);
    }
    let mut value = entry.value.as_ref().ok_or(Error::NotReady)?;
    for token in pointer[entry.pointer.len()..]
        .strip_prefix('/')
        .into_iter()
        .flat_map(|rest| rest.split('/'))
    {
        let CborValue::Map(fields) = value else {
            return Err(Error::NotReady);
        };
        value = fields
            .iter()
            .find_map(|(key, value)| (key.as_text() == Some(token)).then_some(value))
            .ok_or(Error::NotReady)?;
    }
    Ok(value)
}

impl<'a> ScSlots<'a> {
    pub(super) fn index(capture: &'a CapturedSelection) -> Result<Self, Error> {
        let entries = &capture.values;
        // Fast path: entries match `selectors()` order (27 vosu.osu + optional 1 vosu.chart).
        let fast_len = entries.len() == SLOT_COUNT
            || (entries.len() == SLOT_COUNT + 1
                && entries[SLOT_COUNT].ns == "vosu.chart"
                && entries[SLOT_COUNT].pointer == "/resources/file");
        if fast_len {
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
                    beatmap_stats: None,
                    beatmap_time_live: None,
                });
            }
        }

        let mut indices: [Option<usize>; SLOT_COUNT] = [None; SLOT_COUNT];
        let mut beatmap_stats_idx: Option<usize> = None;
        let mut beatmap_time_live_idx: Option<usize> = None;
        let mut beatmap_time_idx: Option<usize> = None;
        for (idx, entry) in entries.iter().enumerate() {
            if entry.ns != "vosu.osu" {
                continue;
            }
            match entry.pointer.as_str() {
                "/beatmap/stats" => beatmap_stats_idx = Some(idx),
                "/beatmap/time/live" => beatmap_time_live_idx = Some(idx),
                "/beatmap/time" => beatmap_time_idx = Some(idx),
                other => {
                    if let Some(slot) = pointer_slot(other) {
                        indices[slot] = Some(idx);
                    }
                }
            }
        }
        let mut resolved: [Option<&'a CborValue>; SLOT_COUNT] = [None; SLOT_COUNT];
        for (i, slot_idx) in indices.into_iter().enumerate() {
            let value = match slot_idx {
                Some(idx) => {
                    let entry = &entries[idx];
                    if entry.error.is_some() {
                        return Err(Error::NotReady);
                    }
                    entry.value.as_ref().ok_or(Error::NotReady)?
                }
                None => resolve_prefix(capture, POINTERS[i])?,
            };
            resolved[i] = Some(value);
        }
        let beatmap_stats = match beatmap_stats_idx {
            Some(idx) => {
                let entry = &entries[idx];
                if entry.error.is_some() {
                    return Err(Error::NotReady);
                }
                Some(entry.value.as_ref().ok_or(Error::NotReady)?)
            }
            None => None,
        };
        let beatmap_time_live = match beatmap_time_live_idx {
            Some(idx) => {
                let entry = &entries[idx];
                if entry.error.is_some() {
                    return Err(Error::NotReady);
                }
                Some(entry.value.as_ref().ok_or(Error::NotReady)?)
            }
            None => match beatmap_time_idx {
                Some(idx) => {
                    let entry = &entries[idx];
                    if entry.error.is_some() {
                        return Err(Error::NotReady);
                    }
                    let map = entry.value.as_ref().ok_or(Error::NotReady)?;
                    let CborValue::Map(fields) = map else {
                        return Err(Error::NotReady);
                    };
                    Some(
                        fields
                            .iter()
                            .find_map(|(k, v)| (k.as_text() == Some("live")).then_some(v))
                            .ok_or(Error::NotReady)?,
                    )
                }
                None => None,
            },
        };
        Ok(Self {
            values: resolved.map(|v| v.expect("all slots resolved")),
            beatmap_stats,
            beatmap_time_live,
        })
    }

    #[inline]
    pub(super) fn get(&self, slot: Slot) -> &'a CborValue {
        self.values[slot as usize]
    }
}


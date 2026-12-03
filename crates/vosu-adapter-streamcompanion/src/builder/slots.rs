//! Ordered-slot fast path for the caller's authorized selection.
use vosu_plugin_api::CborValue;
use vosu_surface::state::CapturedSelection;

use crate::{
    Error,
    view::{Image, POINTERS, descend, selected_value},
};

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

pub(super) struct ScSlots<'a> {
    capture: &'a CapturedSelection,
    ordered: bool,
}

impl<'a> ScSlots<'a> {
    pub(super) fn index(capture: &'a CapturedSelection) -> Self {
        let entries = &capture.values;
        let count = POINTERS.len();
        let ordered = (entries.len() == count
            || (entries.len() == count + 1
                && entries[count].ns == "vosu.chart"
                && entries[count].pointer == "/resources/file"))
            && entries
                .iter()
                .zip(POINTERS)
                .all(|(entry, pointer)| entry.ns == "vosu.osu" && entry.pointer == *pointer);
        Self { capture, ordered }
    }

    #[inline]
    pub(super) fn get(&self, slot: Slot) -> Result<&'a CborValue, Error> {
        if self.ordered {
            selected_value(&self.capture.values[slot as usize])
        } else {
            Image(self.capture).value(POINTERS[slot as usize])
        }
    }

    pub(super) fn beatmap_child<const N: usize>(
        &self,
        pointer: &str,
        tokens: [&str; N],
    ) -> Result<&'a CborValue, Error> {
        if self.ordered {
            descend(self.get(Slot::Beatmap)?, tokens)
        } else {
            Image(self.capture).value(pointer)
        }
    }
}

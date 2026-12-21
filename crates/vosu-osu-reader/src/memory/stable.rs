use chrono::SecondsFormat;
use indexmap::IndexMap;
use md5::{Digest, Md5};
use serde_json::{Value, json};
use vosu_osu_model::{js_round_number, net_date_binary_to_date};

use super::{MemoryReader, ReaderSynchronization, SynchronizedMemoryReader};
use crate::process::{ProcessHandle, checked_address_add};
use vosu_osu_model::memory::{
    AudioVelocityBase, Gameplay, Global, GlobalPrecise, HitErrors, KeyOverlay, Leaderboard, Menu,
    MenuChecksum, MenuFull, Mp3Length, RankedPlay, ResultScreen, Settings, StableReplayFrame,
    StableReplayFrameBatch, Tourney, TourneyChat, TourneyUser, User,
};
use vosu_osu_model::states::{
    CalculateMods, HitErrorArray, KeyOverlayButton, LeaderboardPlayer, LegacyComboBonus, Mod,
    Statistics, TourneyManagerChatItem,
};
use vosu_plugin_api::memory::{
    IndirectReadRequest, MemoryError, MemoryRead, Pattern, ProcessBitness, ReadRequest, ReadStatus,
};

mod background_scan;
mod batched;
mod helpers;
mod models;
mod play_clock;
mod readers;
mod replay_frames;
mod settings;
mod signatures;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_batch;

pub use models::StableMemory;
pub use signatures::StablePatterns;

use helpers::*;
use settings::*;
use signatures::{CHAT_PATTERN, LEADER_START, MANIA_PATTERN};
#[cfg(test)]
use signatures::{PATTERNS, shifted};

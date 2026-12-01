use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use super::enums::RankedPlayStage;
use super::states::{
    CalculateMods, HitErrorArray, KeyOverlayButton, LeaderboardPlayer, MultiplayerTeamType,
    SettingsObject, Statistics, TourneyManagerChatItem,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanPattern {
    pub pattern: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<i64>,
    #[serde(rename = "nonZeroMask", skip_serializing_if = "Option::is_none")]
    pub non_zero_mask: Option<bool>,
    #[serde(rename = "isTourneyOnly", skip_serializing_if = "Option::is_none")]
    pub is_tourney_only: Option<bool>,
}

pub type ScanPatterns = IndexMap<String, ScanPattern>;

/// The bass-density samples exposed to state and wire builders.
///
/// Reader readiness is represented by `process::ReadStatus`, never by a string
/// inhabiting this payload.
pub type AudioVelocityBase = Vec<f64>;
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchmakingStats {
    pub rating: f64,
    pub rank: Option<i64>,
    pub plays: i64,
    pub wins: i64,
    #[serde(rename = "isProvisional")]
    pub is_provisional: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct User {
    pub name: String,
    pub accuracy: f64,
    #[serde(rename = "rankedScore")]
    pub ranked_score: f64,
    pub id: i64,
    pub level: f64,
    #[serde(rename = "playCount")]
    pub play_count: i64,
    #[serde(rename = "playMode")]
    pub play_mode: i64,
    pub rank: i64,
    #[serde(rename = "countryCode")]
    pub country_code: i64,
    #[serde(rename = "performancePoints")]
    pub performance_points: f64,
    #[serde(rename = "rawBanchoStatus")]
    pub raw_bancho_status: i64,
    #[serde(rename = "backgroundColour")]
    pub background_colour: i64,
    #[serde(rename = "rawLoginStatus")]
    pub raw_login_status: i64,
    pub matchmaking: Option<MatchmakingStats>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LazerRoomUser {
    pub id: i64,
    pub username: String,
    #[serde(rename = "countryCode")]
    pub country_code: i64,
    #[serde(rename = "avatarUrl", skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LazerRoom {
    #[serde(rename = "roomID")]
    pub room_id: i64,
    pub users: Vec<LazerRoomUser>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsPointers {
    pub config: usize,
    pub binding: usize,
}

pub type Offsets = Vec<usize>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigValue {
    pub key: String,
    pub value: serde_json::Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BindingValue {
    pub key: i64,
    pub value: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResultScreen {
    #[serde(rename = "onlineId")]
    pub online_id: f64,
    #[serde(rename = "playerName")]
    pub player_name: String,
    pub mods: CalculateMods,
    pub mode: i64,
    pub accuracy: f64,
    #[serde(rename = "maxCombo")]
    pub max_combo: i64,
    pub score: f64,
    pub statistics: Statistics,
    #[serde(rename = "maximumStatistics")]
    pub maximum_statistics: Statistics,
    pub date: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Score {
    pub failed: bool,
    pub retries: i64,
    #[serde(rename = "playerName")]
    pub player_name: String,
    pub mods: CalculateMods,
    pub mode: i64,
    pub score: f64,
    #[serde(rename = "playerHPSmooth")]
    pub player_hp_smooth: f64,
    #[serde(rename = "playerHP")]
    pub player_hp: f64,
    pub accuracy: f64,
    pub statistics: Statistics,
    #[serde(rename = "maximumStatistics")]
    pub maximum_statistics: Statistics,
    pub combo: i64,
    #[serde(rename = "maxCombo")]
    pub max_combo: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pp: Option<f64>,
}

pub type Gameplay = Score;
pub type Mp3Length = f64;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StableReplayFrame {
    pub time: i64,
    pub x: f32,
    pub buttons: u8,
    pub buttons_raw: u32,
    pub y: f32,
}

impl StableReplayFrame {
    pub fn mania_keys(&self) -> u32 {
        self.x as u32
    }
}

/// Immutable 256-frame chunks bound append copying independently of map duration.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StableReplayFrames {
    chunks: Vec<Arc<[StableReplayFrame]>>,
    len: usize,
}

impl From<Vec<StableReplayFrame>> for StableReplayFrames {
    fn from(frames: Vec<StableReplayFrame>) -> Self {
        let mut result = Self::default();
        result.extend(frames);
        result
    }
}

impl StableReplayFrames {
    pub const LIMIT: usize = 8_192;
    /// Stable's play clock steps back by about 1 ms a few times per second (observed live
    /// while watching a replay). Frame consumers treat a step back up to this size as
    /// jitter; a larger one is a real rewind, such as the clock leaving the song-select
    /// preview position.
    pub const CLOCK_STEP_BACK_MS: i64 = 1_000;
    const CHUNK: usize = 256;

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &StableReplayFrame> {
        self.chunks.iter().flat_map(|chunk| chunk.iter())
    }

    pub fn extend(&mut self, frames: Vec<StableReplayFrame>) {
        let mut frames = frames.into_iter();
        if let Some(chunk) = self.chunks.pop_if(|chunk| chunk.len() < Self::CHUNK) {
            let mut tail = chunk.to_vec();
            self.len -= tail.len();
            tail.extend(frames.by_ref().take(Self::CHUNK - tail.len()));
            self.len += tail.len();
            self.chunks.push(tail.into());
        }
        loop {
            let chunk: Vec<_> = frames.by_ref().take(Self::CHUNK).collect();
            if chunk.is_empty() {
                break;
            }
            self.len += chunk.len();
            self.chunks.push(chunk.into());
        }
        while self.len > Self::LIMIT {
            self.len -= self.chunks.remove(0).len();
        }
    }
}

/// Rolling history independent of hit-error acknowledgement. Consumers acknowledge `index`;
/// a cursor older than `start_index` has fallen behind and must resynchronise.
/// At most 8192 frames are retained; chunk eviction can leave up to 255 fewer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StableReplayFrameBatch {
    pub start_index: i64,
    pub index: i64,
    pub frames: Arc<StableReplayFrames>,
}

impl StableReplayFrameBatch {
    pub fn newest(&self) -> Option<&StableReplayFrame> {
        self.frames
            .iter()
            .rev()
            .find(|frame| frame.time != -12_345 || frame.y != -500.0)
    }

    pub fn frames_since(&self, index: i64) -> Option<impl Iterator<Item = &StableReplayFrame>> {
        (self.start_index..=self.index).contains(&index).then(|| {
            let offset = (index - self.start_index) as usize;
            self.frames
                .chunks
                .iter()
                .skip(offset / StableReplayFrames::CHUNK)
                .enumerate()
                .flat_map(move |(index, chunk)| {
                    chunk.iter().skip(if index == 0 {
                        offset % StableReplayFrames::CHUNK
                    } else {
                        0
                    })
                })
        })
    }
}

/// Client-stored catch playfield position, without screen-space transforms.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Catcher {
    pub x: f32,
    pub dashing: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HitErrors {
    pub index: i64,
    #[serde(flatten)]
    pub errors: HitErrorArray,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub release_corrections: Vec<ReleaseCorrection>,
    /// Length of the client's hit-error list when this capture read it. `index` stops short
    /// of it while a bounded suffix read is still catching up.
    #[serde(skip)]
    pub list_len: i64,
    #[serde(skip)]
    pub stable_replay_frames: Option<StableReplayFrameBatch>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReleaseCorrection {
    pub value: f64,
    pub press_offset: usize,
}

/// Current imported lazer skin. Paths are relative to its content-addressed files root.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CurrentSkin {
    pub name: String,
    pub builtin: Option<String>,
    #[serde(default)]
    pub base: Option<String>,
    pub files: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PlaybackClock {
    pub rate: f64,
    pub running: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ClientRenderState {
    pub spectating: bool,
    pub clock: Option<PlaybackClock>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Global {
    #[serde(rename = "isWatchingReplay")]
    pub is_watching_replay: bool,
    #[serde(rename = "isReplayUiHidden")]
    pub is_replay_ui_hidden: bool,
    #[serde(rename = "isMultiSpectating")]
    pub is_multi_spectating: bool,
    #[serde(rename = "showInterface")]
    pub show_interface: bool,
    #[serde(rename = "chatStatus")]
    pub chat_status: i64,
    pub status: i64,
    /// Authoritative pause flag when the client exposes one (lazer gameplay).
    /// `None` means the reducer should derive pause from the play-time stall heuristic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<bool>,
    #[serde(rename = "playTime")]
    pub play_time: f64,
    #[serde(rename = "gameTime")]
    pub game_time: i64,
    #[serde(rename = "menuMods")]
    pub menu_mods: CalculateMods,
    #[serde(rename = "skinFolder")]
    pub skin_folder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_skin: Option<std::sync::Arc<CurrentSkin>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render: Option<ClientRenderState>,
    #[serde(rename = "memorySongsFolder")]
    pub memory_songs_folder: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GlobalPrecise {
    pub status: i64,
    pub time: f64,
}

mod ranked_status_number {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S>(value: &f64, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        if !value.is_finite() {
            serializer.serialize_none()
        } else if value.fract() == 0.0 && *value >= i64::MIN as f64 && *value <= i64::MAX as f64 {
            serializer.serialize_i64(*value as i64)
        } else {
            serializer.serialize_f64(*value)
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<f64, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(Option::<f64>::deserialize(deserializer)?.unwrap_or(f64::NAN))
    }
}

/// Cold lazer set index, decoded only when the selected chart changes.
/// Hashes are content-store identities; names retain their logical tree spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BeatmapResources {
    pub files: IndexMap<String, String>,
    pub audio_name: String,
    pub background_name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MenuFull {
    pub gamemode: i64,
    pub checksum: String,
    /// An empty filename in a full read means there is no selected beatmap.
    pub filename: String,
    pub plays: i64,
    pub artist: String,
    #[serde(rename = "artistOriginal")]
    pub artist_original: String,
    pub title: String,
    #[serde(rename = "titleOriginal")]
    pub title_original: String,
    pub ar: f64,
    pub cs: f64,
    pub hp: f64,
    pub od: f64,
    #[serde(rename = "audioFilename")]
    pub audio_filename: String,
    #[serde(rename = "audioFileMimetype")]
    pub audio_file_mimetype: String,
    #[serde(rename = "backgroundFilename")]
    pub background_filename: String,
    #[serde(rename = "backgroundFileMimetype")]
    pub background_file_mimetype: String,
    pub folder: String,
    pub creator: String,
    pub difficulty: String,
    #[serde(rename = "mapID")]
    pub map_id: i64,
    #[serde(rename = "setID")]
    pub set_id: i64,
    #[serde(rename = "rankedStatus")]
    #[serde(with = "ranked_status_number")]
    pub ranked_status: f64,
    #[serde(rename = "objectCount")]
    pub object_count: i64,
    /// Internal capture facts, never an additional legacy/public wire field.
    #[serde(skip)]
    pub resources: Option<Arc<BeatmapResources>>,
}

/// The short menu result is still data: mode and ranked status must survive
/// even when the checksum itself has not changed.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MenuChecksum {
    pub gamemode: i64,
    #[serde(rename = "rankedStatus")]
    #[serde(with = "ranked_status_number")]
    pub ranked_status: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
#[expect(
    clippy::large_enum_variant,
    reason = "keep both tagged wire payloads inline; boxing would alter the public model API"
)]
pub enum Menu {
    #[serde(rename = "update")]
    Full(MenuFull),
    #[serde(rename = "checksum")]
    Checksum(MenuChecksum),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tourney {
    #[serde(rename = "ipcState")]
    pub ipc_state: i64,
    #[serde(rename = "leftStars")]
    pub left_stars: i64,
    #[serde(rename = "rightStars")]
    pub right_stars: i64,
    #[serde(rename = "bestOf")]
    pub best_of: i64,
    #[serde(rename = "starsVisible")]
    pub stars_visible: bool,
    #[serde(rename = "scoreVisible")]
    pub score_visible: bool,
    #[serde(rename = "firstTeamName")]
    pub first_team_name: String,
    #[serde(rename = "secondTeamName")]
    pub second_team_name: String,
    #[serde(rename = "firstTeamScore")]
    pub first_team_score: i64,
    #[serde(rename = "secondTeamScore")]
    pub second_team_score: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TourneyUser {
    pub id: i64,
    pub name: String,
    pub country: String,
    pub accuracy: f64,
    pub playcount: i64,
    #[serde(rename = "rankedScore")]
    pub ranked_score: f64,
    #[serde(rename = "globalRank")]
    pub global_rank: i64,
    pub pp: f64,
}

pub type TourneyChat = Vec<TourneyManagerChatItem>;
pub type Leaderboard = (bool, Option<LeaderboardPlayer>, Vec<LeaderboardPlayer>);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LazerSpectatorEntry {
    pub team: MultiplayerTeamType,
    pub user: User,
    #[serde(rename = "resultScreen", skip_serializing_if = "Option::is_none")]
    pub result_screen: Option<ResultScreen>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<Score>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LazerSpectator {
    pub chat: Vec<TourneyManagerChatItem>,
    #[serde(rename = "spectatingClients")]
    pub spectating_clients: Vec<LazerSpectatorEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RankedPlayUserInfo {
    pub id: i64,
    pub rating: f64,
    pub life: f64,
    #[serde(rename = "roundsWon")]
    pub rounds_won: i64,
    #[serde(rename = "damageMultiplier")]
    pub damage_multiplier: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RankedPlay {
    pub stage: RankedPlayStage,
    #[serde(rename = "currentRound")]
    pub current_round: i64,
    #[serde(rename = "starRating")]
    pub star_rating: f64,
    #[serde(rename = "damageMultiplier")]
    pub damage_multiplier: f64,
    #[serde(rename = "activeUserId")]
    pub active_user_id: i64,
    #[serde(rename = "winningUserId")]
    pub winning_user_id: i64,
    pub users: Vec<RankedPlayUserInfo>,
}

pub type Settings = SettingsObject;
pub type KeyOverlay = Vec<KeyOverlayButton>;

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Menu, MenuChecksum, RankedPlay};
    use crate::enums::RankedPlayStage;

    #[test]
    fn menu_checksum_is_a_typed_wire_payload() {
        let value = serde_json::to_value(Menu::Checksum(MenuChecksum {
            gamemode: 1,
            ranked_status: 4.0,
        }))
        .unwrap();

        assert_eq!(
            value,
            json!({"type": "checksum", "gamemode": 1, "rankedStatus": 4})
        );
    }
    #[test]
    fn ranked_status_preserves_finite_numbers_and_serializes_unknown_as_null() {
        let known = serde_json::to_value(Menu::Checksum(MenuChecksum {
            gamemode: 0,
            ranked_status: 7.0,
        }))
        .unwrap();
        assert!(known["rankedStatus"].is_number());
        assert_eq!(known["rankedStatus"], json!(7));

        let unknown = serde_json::to_value(Menu::Checksum(MenuChecksum {
            gamemode: 0,
            ranked_status: f64::NAN,
        }))
        .unwrap();
        assert_eq!(unknown["rankedStatus"], serde_json::Value::Null);
    }

    #[test]
    fn ranked_play_serializes_in_source_declaration_order() {
        let encoded = serde_json::to_string(&RankedPlay {
            stage: RankedPlayStage::CardDiscard,
            current_round: 2,
            star_rating: 6.5,
            damage_multiplier: 1.25,
            active_user_id: 3,
            winning_user_id: 4,
            users: Vec::new(),
        })
        .unwrap();

        assert_eq!(
            encoded,
            r#"{"stage":2,"currentRound":2,"starRating":6.5,"damageMultiplier":1.25,"activeUserId":3,"winningUserId":4,"users":[]}"#
        );
    }
}

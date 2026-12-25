use super::*;

/// Immutable scan input supplied by the lifecycle/offset loader.
#[derive(Debug, Clone)]
pub struct LazerPattern {
    pub scaling_container_target_draw_size: Pattern,
    pub offset: isize,
}

impl LazerPattern {
    /// Pinned production scaling-container signature from the source daemon.
    #[must_use]
    pub fn source_default() -> Self {
        Self {
            scaling_container_target_draw_size: Pattern::parse(
                "01 01 00 00 00 00 80 44 00 00 40 44",
                false,
            )
            .expect("pinned lazer signature is valid"),
            offset: 0,
        }
    }
}

pub(super) const OSU_MOD_CATEGORIES: [&[&str]; 6] = [
    &["EZ", "NF", "HT", "DC"],
    &[
        "HR", "SD", "PF", "DT", "NC", "HD", "TC", "FL", "BL", "ST", "AC",
    ],
    &["TP", "DA", "CL", "RD", "MR", "AL", "SG"],
    &["AT", "CN", "RX", "AP", "SO"],
    &[
        "TR", "WG", "SI", "GR", "DF", "WU", "WD", "BR", "AD", "MU", "NS", "MG", "RP", "AS", "FR",
        "BU", "SY", "DP", "BM",
    ],
    &["TD", "SV2"],
];
pub(super) const OSU_OLD_MOD_CATEGORIES: [&[&str]; 6] = [
    &["EZ", "NF", "HT", "DC"],
    &["HR", "SD", "PF", "DT", "NC", "HD", "FL", "BL", "ST", "AC"],
    &["TP", "DA", "CL", "RD", "MR", "AL", "SG"],
    &["AT", "CN", "RX", "AP", "SO"],
    &[
        "TR", "WG", "SI", "GR", "DF", "WU", "WD", "TC", "BR", "AD", "MU", "NS", "MG", "RP", "AS",
        "FR", "BU", "SY", "DP", "BM",
    ],
    &["TD", "SV2"],
];
pub(super) const TAIKO_MOD_CATEGORIES: [&[&str]; 6] = [
    &["EZ", "NF", "HT", "DC", "SR"],
    &["HR", "SD", "PF", "DT", "NC", "HD", "FL", "AC"],
    &["RD", "DA", "CL", "SW", "SG", "CS"],
    &["AT", "CN", "RX"],
    &["WU", "WD", "MU", "AS"],
    &["TD", "SV2"],
];
pub(super) const FRUITS_MOD_CATEGORIES: [&[&str]; 6] = [
    &["EZ", "NF", "HT", "DC"],
    &["HR", "SD", "PF", "DT", "NC", "HD", "FL", "AC"],
    &["DA", "CL", "MR", "RF"],
    &["AT", "CN", "RX"],
    &["WU", "WD", "FF", "MU", "NS", "MF"],
    &["TD", "SV2"],
];
pub(super) const MANIA_MOD_CATEGORIES: [&[&str]; 6] = [
    &["EZ", "NF", "HT", "DC", "NR"],
    &["HR", "SD", "PF", "DT", "NC", "FI", "HD", "CO", "FL", "AC"],
    &[
        "RD", "DS", "MR", "DA", "CL", "IN", "CS", "HO", "1K", "2K", "3K", "4K", "5K", "6K", "7K",
        "8K", "9K", "10K",
    ],
    &["AT", "CN"],
    &["WU", "WD", "MU", "AS"],
    &["TD", "SV2"],
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum HitErrorEvent {
    Timing { value: f64, object: usize },
    ManiaHoldAggregate { tail: usize },
}

#[derive(Clone, Copy)]
pub(super) struct PrecisePlayerCache {
    pub(super) screen: usize,
    pub(super) player: usize,
    pub(super) key_used: bool,
    pub(super) hit_used: bool,
}

#[derive(Clone, Copy)]
pub(super) struct CapturedClock {
    pub(super) player: usize,
    pub(super) decoupled: usize,
    pub(super) running: u8,
    pub(super) track: usize,
    pub(super) audio: usize,
}

#[derive(Clone, Copy)]
pub(super) struct CapturedSkin {
    pub(super) manager: usize,
    pub(super) current: usize,
    pub(super) skin: usize,
    pub(super) live: Option<usize>,
    pub(super) name_object: usize,
}

impl CapturedSkin {
    /// Incomplete pointer chains leave skin to the sequential decoder;
    /// invalid pointer bytes reject the prefetch, as with its other fields.
    pub(super) fn from_prefetch(
        manager: usize,
        current: Option<usize>,
        skin: Option<usize>,
        live: Option<&[u8; 8]>,
        name: Option<&[u8; 8]>,
    ) -> Option<Option<Self>> {
        if manager != 0
            && !current.is_some_and(|current| {
                current == 0 || skin.is_some_and(|skin| skin == 0 || name.is_some())
            })
        {
            return Some(None);
        }
        Some(Some(Self {
            manager,
            current: current.unwrap_or(0),
            skin: skin.unwrap_or(0),
            live: match live {
                Some(bytes) => Some(le_pointer(bytes)?),
                None => None,
            },
            name_object: match name {
                Some(bytes) => le_pointer(bytes)?,
                None => 0,
            },
        }))
    }
}

#[derive(Clone, Copy)]
pub(super) struct CapturedConfigHeaders {
    pub(super) local: [u8; DICTIONARY_HEADER_LEN],
    pub(super) framework: [u8; DICTIONARY_HEADER_LEN],
    pub(super) cache: [u8; DICTIONARY_HEADER_LEN],
}

/// Source-faithful osu!lazer managed-memory decoder.
pub struct LazerMemory {
    pub(super) process: ProcessHandle,
    pub(super) offsets: Arc<LazerOffsets>,
    pub(super) pattern: LazerPattern,
    pub(super) game_base_address: RwLock<usize>,
    pub(super) validated_game_base: AtomicUsize,
    /// Per-capture game roots (see `roots.rs`); `UNCACHED_POINTER` until read.
    pub(super) root_span: Option<(usize, usize)>,
    pub(super) capture_roots: [AtomicUsize; GAME_ROOTS],
    pub(super) capture_roots_loaded: AtomicBool,
    /// Per-capture player classification of `capture_player_screen` (0: none cached).
    pub(super) capture_player_screen: AtomicUsize,
    pub(super) capture_player: AtomicUsize,
    /// Skin name from the last batched configuration read, for `settings` (see
    /// `configuration.rs`); `None` when that read was sequential.
    pub(super) batched_skin: Option<Option<String>>,
    /// Ruleset config cache `(entries, count)` from the last batched configuration read.
    pub(super) batched_ruleset_cache: Option<(usize, usize)>,
    pub(super) skin_cache: Option<(usize, usize, Arc<vosu_osu_model::memory::CurrentSkin>)>,
    /// Per-capture snapshot of the current screen's field span (see `roots.rs`).
    pub(super) screen_span: (usize, usize),
    pub(super) capture_screen: AtomicUsize,
    pub(super) capture_screen_pending: AtomicBool,
    pub(super) capture_screen_words: [AtomicU64; SCREEN_SPAN_WORDS],
    /// Pointers the batched `global` reads earlier in the capture for later readers:
    /// `multiplayer_room()`, the beatmap track, the local API user, and the ranked-play state;
    /// `UNCACHED_POINTER` until then (see `roots.rs`).
    pub(super) capture_multiplayer_room: AtomicUsize,
    pub(super) capture_track: AtomicUsize,
    pub(super) capture_user: AtomicUsize,
    pub(super) capture_ranked_state: AtomicUsize,
    /// The personal leaderboard entry the batched `gameplay` decoded this capture, keyed by
    /// player screen, for `leaderboard`.
    pub(super) captured_personal: Option<(usize, LeaderboardPlayer)>,
    /// The beatmap head, gamemode, and (when the player path read it) MD5 string the batched
    /// `global` read this capture, for `menu`; and the track length, for `mp3_length`.
    pub(super) captured_beatmap: Option<(BeatmapHead, i64, Option<String>)>,
    pub(super) captured_track_length: Option<f64>,
    /// Playback clock chain carried from the batched `global` for `render_state`.
    pub(super) captured_clock: Option<CapturedClock>,
    /// Current skin chain carried from the batched `global` for `read_current_skin` and `settings`.
    pub(super) captured_skin: Option<CapturedSkin>,
    /// Dictionary headers for local/framework/ruleset configs carried from `global` for `settings`.
    pub(super) captured_config_headers: Option<CapturedConfigHeaders>,
    /// OsuLogo visualizer frequency array pointer carried from `global` for `audio_velocity_base`.
    pub(super) captured_audio_array: Option<usize>,
    /// Decoded local API user carried from `room_batched` when it matches `capture_user`.
    pub(super) captured_user: Option<(usize, User)>,
    /// Non-player `global` reads taken ahead this capture (see `menu_global.rs`).
    pub(super) menu_global: MenuGlobal,
    /// The room head the batched `global` read this capture (see `room_batch.rs`).
    pub(super) captured_room: Option<RoomHead>,
    pub(super) current_screen: usize,
    pub(super) precise_player: Option<PrecisePlayerCache>,
    pub(super) catcher_cache: Option<(usize, usize, std::time::Instant)>,
    pub(super) selected_gamemode: i64,
    pub(super) mania_key_hit_errors: bool,
    pub(super) hit_offsets: bool,
    pub(super) scoring_display_mode: i32,
    pub(super) watching_replay: bool,
    pub(super) spectating: bool,
    pub(super) player_loading: bool,
    pub(super) status: i64,
    pub(super) menu_mods: CalculateMods,
    pub(super) replay_settings_overlay: bool,
    pub(super) show_interface: bool,
    pub(super) leaderboard_visible: bool,
    pub(super) mod_mappings: BTreeMap<(i64, usize), &'static str>,
    pub(super) mapped_modes: [bool; 4],
    /// Reused destination for batched configuration dictionary entries.
    pub(super) config_scratch: Vec<u8>,
}

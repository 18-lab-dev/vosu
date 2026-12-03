//! Direct zero-Serde O(|filter|) [`Project`] implementations for upstream v2 DTOs.
use std::io;

use vosu_adapter_support::filtered::{Project, ProjectMode, impl_project_struct};

use super::*;

impl_project_struct!(NumberName, |s| {
    opt "number" => s.number,
    "name" => s.name,
});

impl_project_struct!(Game, |s| {
    opt "focused" => s.focused,
    opt "paused" => s.paused,
});

impl_project_struct!(Session, |s| {
    "playTime" => s.play_time,
    "playCount" => s.play_count,
});

impl_project_struct!(BeatmapTime, |s| {
    "live" => s.live,
    "firstObject" => s.first_object,
    "lastObject" => s.last_object,
    opt "mp3Length" => s.mp3_length,
});

impl_project_struct!(MatchmakingStats, |s| {
    "rating" => s.rating,
    "rank" => s.rank,
    "plays" => s.plays,
    "wins" => s.wins,
    "isProvisional" => s.is_provisional,
});

impl_project_struct!(Profile, |s| {
    opt "userStatus" => s.user_status,
    opt "banchoStatus" => s.bancho_status,
    opt "id" => s.id,
    opt "name" => s.name,
    opt "mode" => s.mode,
    opt "rankedScore" => s.ranked_score,
    opt "level" => s.level,
    opt "accuracy" => s.accuracy,
    opt "pp" => s.pp,
    opt "playCount" => s.play_count,
    opt "globalRank" => s.global_rank,
    opt "countryCode" => s.country_code,
    opt "backgroundColour" => s.background_colour,
    opt "matchmaking" => s.matchmaking,
});

impl_project_struct!(Stars, |s| {
    "live" => s.live,
    opt "aim" => s.aim,
    opt "speed" => s.speed,
    opt "flashlight" => s.flashlight,
    opt "sliderFactor" => s.slider_factor,
    opt "stamina" => s.stamina,
    opt "rhythm" => s.rhythm,
    opt "color" => s.color,
    opt "reading" => s.reading,
    opt "hitWindow" => s.hit_window,
    "total" => s.total,
});

impl_project_struct!(Ar, |s| { "original" => s.original, "converted" => s.converted });
impl_project_struct!(Cs, |s| { "original" => s.original, "converted" => s.converted });
impl_project_struct!(Od, |s| { "original" => s.original, "converted" => s.converted });
impl_project_struct!(Hp, |s| { "original" => s.original, "converted" => s.converted });

impl_project_struct!(Bpm, |s| {
    "realtime" => s.realtime,
    "common" => s.common,
    "min" => s.min,
    "max" => s.max,
});

impl_project_struct!(Objects, |s| {
    "circles" => s.circles,
    "sliders" => s.sliders,
    "spinners" => s.spinners,
    "holds" => s.holds,
    "total" => s.total,
});

impl_project_struct!(HitWindow, |s| {
    opt "miss" => s.miss,
    opt "meh" => s.meh,
    opt "ok" => s.ok,
    opt "good" => s.good,
    opt "great" => s.great,
    opt "perfect" => s.perfect,
});

impl_project_struct!(Stats, |s| {
    "stars" => s.stars,
    "ar" => s.ar,
    "cs" => s.cs,
    "od" => s.od,
    "hp" => s.hp,
    "bpm" => s.bpm,
    "objects" => s.objects,
    "hitWindow" => s.hit_window,
    "maxCombo" => s.max_combo,
});

impl_project_struct!(BeatmapStatus, |s| {
    opt "number" => s.number,
    "name" => s.name,
});

impl_project_struct!(Beatmap, |s| {
    "isKiai" => s.is_kiai,
    "isBreak" => s.is_break,
    "isConvert" => s.is_convert,
    "time" => s.time,
    "status" => s.status,
    opt "checksum" => s.checksum,
    opt "id" => s.id,
    opt "set" => s.set,
    "mode" => s.mode,
    opt "artist" => s.artist,
    opt "artistUnicode" => s.artist_unicode,
    opt "title" => s.title,
    opt "titleUnicode" => s.title_unicode,
    opt "mapper" => s.mapper,
    opt "version" => s.version,
    "source" => s.source,
    "tags" => s.tags,
    "stats" => s.stats,
});

impl_project_struct!(HealthBar, |s| {
    "normal" => s.normal,
    "smooth" => s.smooth,
});

impl_project_struct!(Hits, |s| {
    "0" => s.h0,
    "50" => s.h50,
    "100" => s.h100,
    "300" => s.h300,
    "geki" => s.geki,
    "katu" => s.katu,
    "sliderBreaks" => s.slider_breaks,
    "sliderEndHits" => s.slider_end_hits,
    "smallTickHits" => s.small_tick_hits,
    "largeTickHits" => s.large_tick_hits,
});

impl_project_struct!(LazerHits, |s| {
    "0" => s.h0,
    "50" => s.h50,
    "100" => s.h100,
    "300" => s.h300,
    "geki" => s.geki,
    "katu" => s.katu,
    "sliderEndHits" => s.slider_end_hits,
    "smallTickHits" => s.small_tick_hits,
    "largeTickHits" => s.large_tick_hits,
    "sliderBreaks" => s.slider_breaks,
});

impl Project for PlayHits {
    fn write_whole(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            PlayHits::Normal(h) => h.write_whole(out),
            PlayHits::Lazer(h) => h.write_whole(out),
        }
    }
    #[inline]
    fn has_projected(&self, key: &str, nested: bool) -> bool {
        match self {
            PlayHits::Normal(h) => h.has_projected(key, nested),
            PlayHits::Lazer(h) => h.has_projected(key, nested),
        }
    }
    #[inline]
    fn write_projected(
        &self,
        out: &mut Vec<u8>,
        key: &str,
        mode: ProjectMode<'_>,
        written: &mut bool,
    ) -> io::Result<()> {
        match self {
            PlayHits::Normal(h) => h.write_projected(out, key, mode, written),
            PlayHits::Lazer(h) => h.write_projected(out, key, mode, written),
        }
    }
}

impl_project_struct!(Combo, |s| { "current" => s.current, "max" => s.max });
impl_project_struct!(Rank, |s| { "current" => s.current, "maxThisPlay" => s.max_this_play });

impl_project_struct!(DetailedPpAttributes, |s| {
    "aim" => s.aim,
    "speed" => s.speed,
    "accuracy" => s.accuracy,
    "difficulty" => s.difficulty,
    "flashlight" => s.flashlight,
    "total" => s.total,
});

impl_project_struct!(DetailedPp, |s| { "current" => s.current, "fc" => s.fc });

impl_project_struct!(Pp, |s| {
    "current" => s.current,
    "fc" => s.fc,
    "maxAchieved" => s.max_achieved,
    "maxAchievable" => s.max_achievable,
    "detailed" => s.detailed,
});

impl_project_struct!(<V: Project> Play<V>, |s| {
    "failed" => s.failed,
    "playerName" => s.player_name,
    "mode" => s.mode,
    "score" => s.score,
    "accuracy" => s.accuracy,
    "healthBar" => s.health_bar,
    "hits" => s.hits,
    "hitErrorArray" => s.hit_error_array,
    "combo" => s.combo,
    "mods" => s.mods,
    "rank" => s.rank,
    "pp" => s.pp,
    "unstableRate" => s.unstable_rate,
});

impl_project_struct!(LeaderboardHits, |s| {
    "0" => s.h0,
    "50" => s.h50,
    "100" => s.h100,
    "300" => s.h300,
    "geki" => s.geki,
    "katu" => s.katu,
});

impl_project_struct!(Leaderboard, |s| {
    "isFailed" => s.is_failed,
    "position" => s.position,
    "team" => s.team,
    "id" => s.id,
    "name" => s.name,
    "score" => s.score,
    "accuracy" => s.accuracy,
    "hits" => s.hits,
    "combo" => s.combo,
    "mods" => s.mods,
    "rank" => s.rank,
});

impl_project_struct!(KeyOverlayButton, |s| {
    "isPressed" => s.is_pressed,
    "count" => s.count,
});

impl_project_struct!(Keys, |s| {
    "k1" => s.k1,
    "k2" => s.k2,
    "m1" => s.m1,
    "m2" => s.m2,
});

impl_project_struct!(PreciseTourney, |s| {
    "ipcId" => s.ipc_id,
    "keys" => s.keys,
    "hitErrors" => s.hit_errors,
});

impl_project_struct!(PreciseResponse, |s| {
    "keys" => s.keys,
    "hitErrors" => s.hit_errors,
    "tourney" => s.tourney,
});

impl_project_struct!(Accuracy, |s| {
    "90" => s.acc_90,
    "91" => s.acc_91,
    "92" => s.acc_92,
    "93" => s.acc_93,
    "94" => s.acc_94,
    "95" => s.acc_95,
    "96" => s.acc_96,
    "97" => s.acc_97,
    "98" => s.acc_98,
    "99" => s.acc_99,
    "100" => s.acc_100,
});

impl_project_struct!(Series, |s| { "name" => s.name, "data" => s.data });
impl_project_struct!(Graph, |s| { "series" => s.series, "xaxis" => s.xaxis });
impl_project_struct!(Performance, |s| { "accuracy" => s.accuracy, "graph" => s.graph });

impl_project_struct!(ResultsHits, |s| {
    "0" => s.h0,
    "50" => s.h50,
    "100" => s.h100,
    "300" => s.h300,
    "geki" => s.geki,
    "katu" => s.katu,
    "sliderEndHits" => s.slider_end_hits,
    "smallTickHits" => s.small_tick_hits,
    "largeTickHits" => s.large_tick_hits,
});

impl_project_struct!(ResultsPp, |s| { "current" => s.current, "fc" => s.fc });

impl_project_struct!(ResultsScreen, |s| {
    "scoreId" => s.score_id,
    "playerName" => s.player_name,
    "mode" => s.mode,
    "score" => s.score,
    "accuracy" => s.accuracy,
    "name" => s.name,
    "hits" => s.hits,
    "mods" => s.mods,
    "maxCombo" => s.max_combo,
    "rank" => s.rank,
    "pp" => s.pp,
    "createdAt" => s.created_at,
});

impl_project_struct!(Folders, |s| {
    "game" => s.game,
    "skin" => s.skin,
    "songs" => s.songs,
    opt "beatmap" => s.beatmap,
});

impl_project_struct!(Files, |s| {
    opt "beatmap" => s.beatmap,
    opt "background" => s.background,
    opt "audio" => s.audio,
});

impl_project_struct!(DirectPath, |s| {
    "beatmapFile" => s.beatmap_file,
    "beatmapBackground" => s.beatmap_background,
    "beatmapAudio" => s.beatmap_audio,
    opt "beatmapFolder" => s.beatmap_folder,
    "skinFolder" => s.skin_folder,
});

impl_project_struct!(<T: Project> Sides<T>, |s| { "left" => s.left, "right" => s.right });

impl_project_struct!(StableTourneyChatMessage, |s| {
    "team" => s.team,
    "name" => s.name,
    "message" => s.message,
    "timestamp" => s.timestamp,
});

impl_project_struct!(LazerTourneyChatMessage, |s| {
    "team" => s.team,
    "timestamp" => s.timestamp,
    "name" => s.name,
    "message" => s.message,
});

impl Project for TourneyChatMessage {
    fn write_whole(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            TourneyChatMessage::Stable(m) => m.write_whole(out),
            TourneyChatMessage::Lazer(m) => m.write_whole(out),
        }
    }
    #[inline]
    fn has_projected(&self, key: &str, nested: bool) -> bool {
        match self {
            TourneyChatMessage::Stable(m) => m.has_projected(key, nested),
            TourneyChatMessage::Lazer(m) => m.has_projected(key, nested),
        }
    }
    #[inline]
    fn write_projected(
        &self,
        out: &mut Vec<u8>,
        key: &str,
        mode: ProjectMode<'_>,
        written: &mut bool,
    ) -> io::Result<()> {
        match self {
            TourneyChatMessage::Stable(m) => m.write_projected(out, key, mode, written),
            TourneyChatMessage::Lazer(m) => m.write_projected(out, key, mode, written),
        }
    }
}

impl Project for TourneyTeam {
    #[inline]
    fn write_whole(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(match self {
            TourneyTeam::Left => b"\"left\"",
            TourneyTeam::Right => b"\"right\"",
        });
        Ok(())
    }
    #[inline]
    fn has_projected(&self, key: &str, nested: bool) -> bool {
        let s = match self {
            TourneyTeam::Left => "left",
            TourneyTeam::Right => "right",
        };
        s.has_projected(key, nested)
    }
    #[inline]
    fn write_projected(
        &self,
        out: &mut Vec<u8>,
        key: &str,
        mode: ProjectMode<'_>,
        written: &mut bool,
    ) -> io::Result<()> {
        let s = match self {
            TourneyTeam::Left => "left",
            TourneyTeam::Right => "right",
        };
        s.write_projected(out, key, mode, written)
    }
}

impl_project_struct!(TourneyManiaSettings, |s| { "scrollSpeed" => s.scroll_speed });
impl_project_struct!(TourneyClientSettings, |s| { "mania" => s.mania });

impl_project_struct!(TourneyUser, |s| {
    "id" => s.id,
    "name" => s.name,
    "country" => s.country,
    "accuracy" => s.accuracy,
    "rankedScore" => s.ranked_score,
    "playCount" => s.play_count,
    "globalRank" => s.global_rank,
    "totalPP" => s.total_pp,
});

impl_project_struct!(TourneyBeatmap, |s| { "stats" => s.stats });

impl_project_struct!(TourneyClient, |s| {
    "ipcId" => s.ipc_id,
    "team" => s.team,
    "settings" => s.settings,
    "user" => s.user,
    "beatmap" => s.beatmap,
    "play" => s.play,
});

impl_project_struct!(Tourney, |s| {
    "scoreVisible" => s.score_visible,
    "starsVisible" => s.stars_visible,
    "ipcState" => s.ipc_state,
    "bestOF" => s.best_of,
    "team" => s.team,
    "points" => s.points,
    "chat" => s.chat,
    "totalScore" => s.total_score,
    "clients" => s.clients,
});

impl_project_struct!(RoomUser, |s| {
    "id" => s.id,
    "username" => s.username,
    "countryCode" => s.country_code,
    opt "avatarUrl" => s.avatar_url,
});

impl_project_struct!(Room, |s| { "roomID" => s.room_id, "users" => s.users });

impl_project_struct!(LeaderboardSettings, |s| { "visible" => s.visible, "type" => s.kind });

impl_project_struct!(Resolution, |s| {
    "fullscreen" => s.fullscreen,
    "width" => s.width,
    "height" => s.height,
    "widthFullscreen" => s.width_fullscreen,
    "heightFullscreen" => s.height_fullscreen,
});

impl_project_struct!(Client, |s| {
    "updateAvailable" => s.update_available,
    "branch" => s.branch,
    "version" => s.version,
});

impl_project_struct!(ScoreMeter, |s| { "type" => s.kind, "size" => s.size });

impl_project_struct!(Cursor, |s| {
    "useSkinCursor" => s.use_skin_cursor,
    "autoSize" => s.auto_size,
    "size" => s.size,
    "menuSize" => s.menu_size,
});

impl_project_struct!(Mouse, |s| {
    "rawInput" => s.raw_input,
    "disableButtons" => s.disable_buttons,
    "disableWheel" => s.disable_wheel,
    "sensitivity" => s.sensitivity,
});

impl_project_struct!(Tablet, |s| {
    "enabled" => s.enabled,
    "x" => s.x,
    "y" => s.y,
    "width" => s.width,
    "height" => s.height,
    "rotation" => s.rotation,
    "pressureThreshold" => s.pressure_threshold,
});

impl_project_struct!(ScrollDirection, |s| {
    "number" => s.number,
    opt "name" => s.name,
});

impl_project_struct!(Mania, |s| {
    "speedBPMScale" => s.speed_bpm_scale,
    "usePerBeatmapSpeedScale" => s.use_per_beatmap_speed_scale,
    "scrollSpeed" => s.scroll_speed,
    "scrollDirection" => s.scroll_direction,
});

impl_project_struct!(Skin, |s| {
    "useDefaultSkinInEditor" => s.use_default_skin_in_editor,
    "ignoreBeatmapSkins" => s.ignore_beatmap_skins,
    "tintSliderBall" => s.tint_slider_ball,
    "useTaikoSkin" => s.use_taiko_skin,
    "name" => s.name,
});

impl_project_struct!(Volume, |s| {
    "masterInactive" => s.master_inactive,
    "master" => s.master,
    "music" => s.music,
    "effect" => s.effect,
});

impl_project_struct!(Offset, |s| { "universal" => s.universal });

impl_project_struct!(Audio, |s| {
    "ignoreBeatmapSounds" => s.ignore_beatmap_sounds,
    "useSkinSamples" => s.use_skin_samples,
    "volume" => s.volume,
    "offset" => s.offset,
});

impl_project_struct!(Background, |s| {
    "storyboard" => s.storyboard,
    "video" => s.video,
    "blur" => s.blur,
    "dim" => s.dim,
});

impl_project_struct!(KeybindsOsu, |s| {
    "k1" => s.k1,
    "k2" => s.k2,
    "smokeKey" => s.smoke_key,
});

impl_project_struct!(KeybindsFruits, |s| {
    "k1" => s.k1,
    "k2" => s.k2,
    "Dash" => s.dash,
});

impl_project_struct!(KeybindsTaiko, |s| {
    "innerLeft" => s.inner_left,
    "innerRight" => s.inner_right,
    "outerLeft" => s.outer_left,
    "outerRight" => s.outer_right,
});

impl_project_struct!(Keybinds, |s| {
    "osu" => s.osu,
    "fruits" => s.fruits,
    "taiko" => s.taiko,
    "quickRetry" => s.quick_retry,
});

impl_project_struct!(Settings, |s| {
    "interfaceVisible" => s.interface_visible,
    "replayUIVisible" => s.replay_ui_visible,
    "chatVisibilityStatus" => s.chat_visibility_status,
    "leaderboard" => s.leaderboard,
    "progressBar" => s.progress_bar,
    "bassDensity" => s.bass_density,
    "resolution" => s.resolution,
    "client" => s.client,
    "scoreMeter" => s.score_meter,
    "cursor" => s.cursor,
    "mouse" => s.mouse,
    "tablet" => s.tablet,
    "mania" => s.mania,
    "sort" => s.sort,
    "group" => s.group,
    "skin" => s.skin,
    "mode" => s.mode,
    "audio" => s.audio,
    "background" => s.background,
    "keybinds" => s.keybinds,
});

impl_project_struct!(<V: Project> Response<V>, |s| {
    "game" => s.game,
    "client" => s.client,
    "server" => s.server,
    "state" => s.state,
    "session" => s.session,
    opt "rankedPlay" => s.ranked_play,
    "settings" => s.settings,
    "profile" => s.profile,
    "beatmap" => s.beatmap,
    "play" => s.play,
    "leaderboard" => s.leaderboard,
    "performance" => s.performance,
    "resultsScreen" => s.results_screen,
    "folders" => s.folders,
    "files" => s.files,
    "directPath" => s.direct_path,
    opt "tourney" => s.tourney,
    opt "room" => s.room,
});

impl_project_struct!(ErrorResponse, |s| {
    opt "error" => s.error,
});

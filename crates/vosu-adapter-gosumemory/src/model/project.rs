//! Direct zero-Serde O(|filter|) [`Project`] implementations for gosuMemory DTOs.
use vosu_adapter_support::filtered::{Project, impl_project_struct};

use super::*;

impl_project_struct!(<V: Project> BeatmapStrainSeries<V>, |s| {
    "name" => s.name,
    "data" => s.data,
});

impl_project_struct!(<V: Project> BeatmapStrains<V>, |s| {
    "series" => s.series,
    "xaxis" => s.xaxis,
});

impl_project_struct!(Folders, |s| {
    "game" => s.game,
    "skin" => s.skin,
    "songs" => s.songs,
});

impl_project_struct!(Settings, |s| {
    "showInterface" => s.show_interface,
    "folders" => s.folders,
});

impl_project_struct!(MainMenu, |s| { "bassDensity" => s.bass_density });

impl_project_struct!(BeatmapTimings, |s| {
    "firstObj" => s.first_obj,
    "current" => s.current,
    "full" => s.full,
    opt "mp3" => s.mp3,
});

impl_project_struct!(BeatmapMetadata, |s| {
    opt "artist" => s.artist,
    opt "artistOriginal" => s.artist_original,
    opt "title" => s.title,
    opt "titleOriginal" => s.title_original,
    opt "mapper" => s.mapper,
    opt "difficulty" => s.difficulty,
});

impl_project_struct!(Bpm, |s| {
    "realtime" => s.realtime,
    "common" => s.common,
    "min" => s.min,
    "max" => s.max,
});

impl_project_struct!(BeatmapStats, |s| {
    "AR" => s.ar,
    "CS" => s.cs,
    "OD" => s.od,
    "HP" => s.hp,
    "SR" => s.sr,
    "BPM" => s.bpm,
    "circles" => s.circles,
    "sliders" => s.sliders,
    "spinners" => s.spinners,
    "holds" => s.holds,
    "maxCombo" => s.max_combo,
    "fullSR" => s.full_sr,
    "memoryAR" => s.memory_ar,
    "memoryCS" => s.memory_cs,
    "memoryOD" => s.memory_od,
    "memoryHP" => s.memory_hp,
});

impl_project_struct!(BeatmapPaths, |s| {
    "full" => s.full,
    opt "folder" => s.folder,
    opt "file" => s.file,
    opt "bg" => s.bg,
    opt "audio" => s.audio,
});

impl_project_struct!(Beatmap, |s| {
    "time" => s.time,
    opt "id" => s.id,
    opt "set" => s.set,
    opt "md5" => s.md5,
    opt "rankedStatus" => s.ranked_status,
    "metadata" => s.metadata,
    "stats" => s.stats,
    "path" => s.path,
});

impl_project_struct!(SelectedMods, |s| { "num" => s.num, "str" => s.text });

impl_project_struct!(<V: Project> PerformancePoints<V>, |s| {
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
    "strains" => s.strains,
    "strainsAll" => s.strains_all,
});

impl_project_struct!(<V: Project> Menu<V>, |s| {
    "mainMenu" => s.main_menu,
    "state" => s.state,
    opt "gameMode" => s.game_mode,
    "isChatEnabled" => s.is_chat_enabled,
    "bm" => s.bm,
    "mods" => s.mods,
    "pp" => s.pp,
});

impl_project_struct!(Combo, |s| { "current" => s.current, "max" => s.max });
impl_project_struct!(Health, |s| { "normal" => s.normal, "smooth" => s.smooth });
impl_project_struct!(GameplayGrade, |s| { "current" => s.current, "maxThisPlay" => s.max_this_play });

impl_project_struct!(<V: Project> GameplayHits<V>, |s| {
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
    "grade" => s.grade,
    "unstableRate" => s.unstable_rate,
    "hitErrorArray" => s.hit_error_array,
});

impl_project_struct!(GameplayPerformancePoints, |s| {
    "current" => s.current,
    "fc" => s.fc,
    "maxThisPlay" => s.max_this_play,
});

impl_project_struct!(KeyOverlayButton, |s| {
    "isPressed" => s.is_pressed,
    "count" => s.count,
});

impl_project_struct!(KeyOverlay, |s| {
    "k1" => s.k1,
    "k2" => s.k2,
    "m1" => s.m1,
    "m2" => s.m2,
});

impl_project_struct!(LeaderboardPlayer, |s| {
    "name" => s.name,
    "score" => s.score,
    "combo" => s.combo,
    "maxCombo" => s.max_combo,
    "mods" => s.mods,
    "h300" => s.h300,
    "geki" => s.geki,
    "h100" => s.h100,
    "katu" => s.katu,
    "h50" => s.h50,
    "h0" => s.h0,
    "team" => s.team,
    "position" => s.position,
    "isPassing" => s.is_passing,
});

impl_project_struct!(Leaderboard, |s| {
    "hasLeaderboard" => s.has_leaderboard,
    "isVisible" => s.is_visible,
    "ourplayer" => s.ourplayer,
    "slots" => s.slots,
});

impl_project_struct!(<V: Project> Gameplay<V>, |s| {
    "gameMode" => s.game_mode,
    "name" => s.name,
    "score" => s.score,
    "accuracy" => s.accuracy,
    "combo" => s.combo,
    "hp" => s.hp,
    "hits" => s.hits,
    "pp" => s.pp,
    "keyOverlay" => s.key_overlay,
    "leaderboard" => s.leaderboard,
    "_isReplayUiHidden" => s.is_replay_ui_hidden,
});

impl_project_struct!(ResultsScreen, |s| {
    "0" => s.h0,
    "50" => s.h50,
    "100" => s.h100,
    "300" => s.h300,
    "mode" => s.mode,
    "name" => s.name,
    "score" => s.score,
    "accuracy" => s.accuracy,
    "maxCombo" => s.max_combo,
    "mods" => s.mods,
    "geki" => s.geki,
    "katu" => s.katu,
    "grade" => s.grade,
    "createdAt" => s.created_at,
});

impl_project_struct!(TourneyMessage, |s| {
    "team" => s.team,
    "time" => s.time,
    "name" => s.name,
    "messageBody" => s.message_body,
});

impl_project_struct!(TourneyScore, |s| { "left" => s.left, "right" => s.right });
impl_project_struct!(TourneyManagerGameplay, |s| { "score" => s.score });

impl_project_struct!(TourneyBools, |s| {
    "scoreVisible" => s.score_visible,
    "starsVisible" => s.stars_visible,
});

impl_project_struct!(TourneyName, |s| { "left" => s.left, "right" => s.right });
impl_project_struct!(TourneyStars, |s| { "left" => s.left, "right" => s.right });

impl_project_struct!(TourneyManager, |s| {
    "ipcState" => s.ipc_state,
    "bestOF" => s.best_of,
    "teamName" => s.team_name,
    "stars" => s.stars,
    "bools" => s.bools,
    "chat" => s.chat,
    "gameplay" => s.gameplay,
});

impl_project_struct!(TourneyHits, |s| {
    "0" => s.h0,
    "50" => s.h50,
    "100" => s.h100,
    "300" => s.h300,
    "geki" => s.geki,
    "katu" => s.katu,
    "sliderBreaks" => s.slider_breaks,
    "grade" => s.grade,
    "unstableRate" => s.unstable_rate,
    "hitErrorArray" => s.hit_error_array,
});

impl_project_struct!(TourneyGameplay, |s| {
    "gameMode" => s.game_mode,
    "name" => s.name,
    "score" => s.score,
    "accuracy" => s.accuracy,
    "combo" => s.combo,
    "hp" => s.hp,
    "hits" => s.hits,
    "mods" => s.mods,
});

impl_project_struct!(TourneyIpcSpec, |s| {
    "name" => s.name,
    "country" => s.country,
    "userID" => s.user_id,
    "accuracy" => s.accuracy,
    "rankedScore" => s.ranked_score,
    "playCount" => s.play_count,
    "globalRank" => s.global_rank,
    "totalPP" => s.total_pp,
});

impl_project_struct!(TourneyIpcClient, |s| {
    "team" => s.team,
    "spectating" => s.spectating,
    "gameplay" => s.gameplay,
});

impl_project_struct!(Tourney, |s| {
    "manager" => s.manager,
    "ipcClients" => s.ipc_clients,
});

impl_project_struct!(UserProfile, |s| {
    opt "rawLoginStatus" => s.raw_login_status,
    opt "name" => s.name,
    opt "accuracy" => s.accuracy,
    opt "rankedScore" => s.ranked_score,
    opt "id" => s.id,
    opt "level" => s.level,
    opt "playCount" => s.play_count,
    opt "playMode" => s.play_mode,
    opt "rank" => s.rank,
    opt "countryCode" => s.country_code,
    opt "performancePoints" => s.performance_points,
    opt "rawBanchoStatus" => s.raw_bancho_status,
    opt "backgroundColour" => s.background_colour,
});

impl_project_struct!(<V: Project> Response<V>, |s| {
    "client" => s.client,
    "settings" => s.settings,
    "menu" => s.menu,
    "gameplay" => s.gameplay,
    "resultsScreen" => s.results_screen,
    "userProfile" => s.user_profile,
    opt "tourney" => s.tourney,
});

//! Direct zero-Serde O(|filter|) [`Project`] implementations for streamCompanion DTOs.
use std::io;

use indexmap::IndexMap;
use vosu_adapter_support::filtered::{
    Project, ProjectMode, impl_project_struct, write_js_entries, write_projected_value,
};

use super::*;

struct StrainsMap<'a>(&'a IndexMap<String, f64>);

impl Project for StrainsMap<'_> {
    fn write_whole(&self, out: &mut Vec<u8>) -> io::Result<()> {
        write_js_entries(out, self.0.iter())
    }

    #[inline]
    fn has_projected(&self, key: &str, _nested: bool) -> bool {
        self.0.contains_key(key)
    }

    #[inline]
    fn write_projected(
        &self,
        out: &mut Vec<u8>,
        key: &str,
        mode: ProjectMode<'_>,
        written: &mut bool,
    ) -> io::Result<()> {
        if let Some(value) = self.0.get(key) {
            write_projected_value(out, key, value, mode, written)?;
        }
        Ok(())
    }
}

impl_project_struct!(MapBreak, |s| {
    "startTime" => s.start_time,
    "endTime" => s.end_time,
    "hasEffect" => s.has_effect,
});

impl_project_struct!(MapKiaiPoint, |s| {
    "startTime" => s.start_time,
    "duration" => s.duration,
});

impl_project_struct!(MapTimingPoint, |s| {
    "startTime" => s.start_time,
    opt "bpm" => s.bpm,
    "beatLength" => s.beat_length,
});

impl_project_struct!(Response, |s| {
    "osuIsRunning" => s.osu_is_running,
    "chatIsEnabled" => s.chat_is_enabled,
    "ingameInterfaceIsEnabled" => s.ingame_interface_is_enabled,
    "isBreakTime" => s.is_break_time,
    "banchoIsConnected" => s.bancho_is_connected,
    opt "banchoId" => s.bancho_id,
    opt "banchoUsername" => s.bancho_username,
    opt "banchoStatus" => s.bancho_status,
    "banchoCountry" => s.bancho_country,
    opt "artistRoman" => s.artist_roman,
    opt "artistUnicode" => s.artist_unicode,
    opt "titleRoman" => s.title_roman,
    opt "titleUnicode" => s.title_unicode,
    "mapArtistTitle" => s.map_artist_title,
    "mapArtistTitleUnicode" => s.map_artist_title_unicode,
    opt "diffName" => s.diff_name,
    "mapDiff" => s.map_diff,
    opt "creator" => s.creator,
    "liveStarRating" => s.live_star_rating,
    "mStars" => s.m_stars,
    "ar" => s.ar,
    "mAR" => s.m_ar,
    "od" => s.od,
    "mOD" => s.m_od,
    "cs" => s.cs,
    "mCS" => s.m_cs,
    "hp" => s.hp,
    "mHP" => s.m_hp,
    "currentBpm" => s.current_bpm,
    "bpm" => s.bpm,
    "mainBpm" => s.main_bpm,
    "maxBpm" => s.max_bpm,
    "minBpm" => s.min_bpm,
    "mMainBpm" => s.m_main_bpm,
    "mMaxBpm" => s.m_max_bpm,
    "mMinBpm" => s.m_min_bpm,
    "mBpm" => s.m_bpm,
    opt "md5" => s.md5,
    opt "gameMode" => s.game_mode,
    opt "mode" => s.mode,
    "time" => s.time,
    "previewtime" => s.previewtime,
    "totaltime" => s.totaltime,
    "timeLeft" => s.time_left,
    "drainingtime" => s.drainingtime,
    opt "totalAudioTime" => s.total_audio_time,
    "firstHitObjectTime" => s.first_hit_object_time,
    opt "mapid" => s.mapid,
    opt "mapsetid" => s.mapsetid,
    "mapStrains" => StrainsMap(&s.map_strains),
    "mapBreaks" => s.map_breaks,
    "mapKiaiPoints" => s.map_kiai_points,
    "mapPosition" => s.map_position,
    "mapTimingPoints" => s.map_timing_points,
    "sliders" => s.sliders,
    "circles" => s.circles,
    "spinners" => s.spinners,
    "maxCombo" => s.max_combo,
    opt "mp3Name" => s.mp3_name,
    opt "osuFileName" => s.osu_file_name,
    opt "backgroundImageFileName" => s.background_image_file_name,
    "osuFileLocation" => s.osu_file_location,
    "backgroundImageLocation" => s.background_image_location,
    "retries" => s.retries,
    "username" => s.username,
    "score" => s.score,
    "playerHp" => s.player_hp,
    "playerHpSmooth" => s.player_hp_smooth,
    "combo" => s.combo,
    "currentMaxCombo" => s.current_max_combo,
    "keyOverlay" => s.key_overlay,
    "geki" => s.geki,
    "c300" => s.c300,
    "katsu" => s.katsu,
    "c100" => s.c100,
    "c50" => s.c50,
    "miss" => s.miss,
    "sliderBreaks" => s.slider_breaks,
    "acc" => s.acc,
    "unstableRate" => s.unstable_rate,
    "convertedUnstableRate" => s.converted_unstable_rate,
    opt "grade" => s.grade,
    opt "maxGrade" => s.max_grade,
    "hitErrors" => s.hit_errors,
    "mods" => s.mods,
    "modsEnum" => s.mods_enum,
    "ppIfMapEndsNow" => s.pp_if_map_ends_now,
    "ppIfRestFced" => s.pp_if_rest_fced,
    "leaderBoardMainPlayer" => s.leader_board_main_player,
    "leaderBoardPlayers" => s.leader_board_players,
    opt "rankedStatus" => s.ranked_status,
    "songSelectionRankingType" => s.song_selection_ranking_type,
    "rawStatus" => s.raw_status,
    opt "dir" => s.dir,
    "dl" => s.dl,
    "osu_90PP" => s.osu_90_pp,
    "osu_95PP" => s.osu_95_pp,
    "osu_96PP" => s.osu_96_pp,
    "osu_97PP" => s.osu_97_pp,
    "osu_98PP" => s.osu_98_pp,
    "osu_99PP" => s.osu_99_pp,
    "osu_SSPP" => s.osu_sspp,
    "osu_m90PP" => s.osu_m90_pp,
    "osu_m95PP" => s.osu_m95_pp,
    "osu_m96PP" => s.osu_m96_pp,
    "osu_m97PP" => s.osu_m97_pp,
    "osu_m98PP" => s.osu_m98_pp,
    "osu_m99PP" => s.osu_m99_pp,
    "osu_mSSPP" => s.osu_m_sspp,
    "accPpIfMapEndsNow" => s.acc_pp_if_map_ends_now,
    "aimPpIfMapEndsNow" => s.aim_pp_if_map_ends_now,
    "speedPpIfMapEndsNow" => s.speed_pp_if_map_ends_now,
    "strainPpIfMapEndsNow" => s.strain_pp_if_map_ends_now,
    "noChokePp" => s.no_choke_pp,
    "skin" => s.skin,
    "skinPath" => s.skin_path,
    "songSelectionScores" => s.song_selection_scores,
    "songSelectionMainPlayerScore" => s.song_selection_main_player_score,
    "songSelectionTotalScores" => s.song_selection_total_scores,
    "status" => s.status,
    "osu_99_9PP" => s.osu_99_9_pp,
    "osu_m99_9PP" => s.osu_m99_9_pp,
    "mania_1_000_000PP" => s.mania_1_000_000_pp,
    "mania_m1_000_000PP" => s.mania_m1_000_000_pp,
    "simulatedPp" => s.simulated_pp,
    "plays" => s.plays,
    "tags" => s.tags,
    "source" => s.source,
    "starsNomod" => s.stars_nomod,
    "comboLeft" => s.combo_left,
    "localTime" => s.local_time,
    "localTimeISO" => s.local_time_iso,
    "sl" => s.sl,
    "sv" => s.sv,
    "threadid" => s.threadid,
    "test" => s.test,
});

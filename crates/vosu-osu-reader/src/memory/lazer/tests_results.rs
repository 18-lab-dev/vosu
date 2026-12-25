//! Which screens count as results screens, and the score each one shows.
use super::test_support::*;
use super::*;

const BASE: usize = 0x10_000;
const SCREEN: usize = 0x20_000;
const API: usize = 0x30_000;
const LOGO: usize = 0x31_000;
const CACHE: usize = 0x32_000;
const SCREEN_TYPE: usize = 0x33_000;
const SCORE: usize = 0x40_000;
const SCORE_TYPE: usize = 0x41_000;
const BINDABLE: usize = 0x42_000;

/// The game, one screen without any recognisable field, and one finished score.
fn game(offsets: &LazerOffsets) -> SparseMemory {
    let mut memory = SparseMemory::default();
    memory.put(BASE, [0u8; 0x800]);
    memory.valid_base(BASE, offsets);
    let game = &offsets.osu_game_osu_game_base;
    memory.ptr(BASE + game.api_k_backing_field, API);
    memory.ptr(BASE + game.difficulty_cache, CACHE);
    memory.ptr(BASE + offsets.osu_game_osu_game.osu_logo, LOGO);
    // Every service has its own address, so no field matches one by being null.
    memory.ptr(BASE + game.spectator_client_k_backing_field, 0x34_000);
    memory.ptr(BASE + game.score_manager_k_backing_field, 0x35_000);
    memory.ptr(BASE + game.leaderboard_manager_k_backing_field, 0x36_000);
    memory.ptr(BASE + game.realm, 0x37_000);
    let clock = 0x38_000;
    memory.ptr(BASE + game.beatmap_clock, clock);
    memory.put(clock, [0u8; 0x400]);
    let source = 0x39_000;
    memory.ptr(
        clock
            + offsets
                .osu_game_beatmaps_framed_beatmap_clock
                .final_clock_source,
        source,
    );
    memory.put(source, [0u8; 0x100]);

    memory.put(SCREEN, [0u8; 0x600]);
    memory.ptr(SCREEN, SCREEN_TYPE);
    memory.i64(SCREEN_TYPE, 0x600_0100_0000);

    let o = &offsets.osu_game_scoring_score_info;
    memory.put(SCORE, [0u8; 0x200]);
    memory.ptr(SCORE, SCORE_TYPE);
    memory.i64(SCORE_TYPE, o.method_table as i64);
    memory.i64(SCORE + o.online_id_k_backing_field, 4_321);
    memory.i64(SCORE + o.legacy_online_id_k_backing_field, -1);
    memory.i64(SCORE + o.date_k_backing_field + 8, 638_002_880_000_000_000);
    memory.i64(SCORE + o.total_score_k_backing_field, 987_654);
    memory.f64(SCORE + o.accuracy_k_backing_field, 0.9876);
    memory.i32(SCORE + o.max_combo_k_backing_field, 456);
    memory.string_ptr(
        SCORE + o.mods_json_k_backing_field,
        0x43_000,
        r#"[{"acronym":"DT"}]"#,
    );
    let (ruleset, user, statistics, entries) = (0x44_000, 0x45_000, 0x46_000, 0x47_000);
    memory.ptr(SCORE + o.ruleset_k_backing_field, ruleset);
    memory.i32(
        ruleset
            + offsets
                .osu_game_rulesets_ruleset_info
                .online_id_k_backing_field,
        3,
    );
    memory.ptr(SCORE + o.realm_user_k_backing_field, user);
    memory.string_ptr(
        user + offsets.osu_game_models_realm_user.username_k_backing_field,
        0x48_000,
        "Player",
    );
    memory.ptr(SCORE + o.statistics, statistics);
    memory.ptr(statistics + 0x10, entries);
    memory.i32(statistics + 0x38, 1);
    memory.put(entries + 0x10, [0u8; 0x10]);
    memory.i32(entries + 0x18, 5);
    memory.i32(entries + 0x1c, 321);
    memory
}

fn show_logo(memory: &mut SparseMemory, offsets: &LazerOffsets) {
    memory.ptr(
        SCREEN + offsets.osu_game_screens_osu_screen.logo_k_backing_field,
        LOGO,
    );
}

fn open_old_screen(memory: &mut SparseMemory, offsets: &LazerOffsets) {
    show_logo(memory, offsets);
    let solo = &offsets.osu_game_screens_ranking_solo_results_screen;
    memory.ptr(SCREEN + solo.api_k_backing_field, API);
    memory.ptr(SCREEN + solo.selected_score, BINDABLE);
    memory.ptr(BINDABLE + 0x20, SCORE);
}

fn open_new_screen(memory: &mut SparseMemory, offsets: &LazerOffsets) {
    show_logo(memory, offsets);
    let v2 = offsets.solo_results_v2().unwrap();
    memory.i64(SCREEN_TYPE, v2.method_table as i64);
    memory.ptr(SCREEN + v2.difficulty_cache, CACHE);
    memory.ptr(SCREEN + v2.score, BINDABLE);
    memory.ptr(BINDABLE + 0x20, SCORE);
}

/// The published status and result, read as one capture and again as a precise cycle.
fn read(memory: SparseMemory, offsets: LazerOffsets) -> (i64, ReadStatus<ResultScreen>) {
    let mut decoder = LazerMemory::new(
        ProcessHandle::new(Arc::new(memory), ProcessBitness::X64),
        Arc::new(offsets),
        LazerPattern::source_default(),
    );
    decoder.set_resolved_state(BASE, SCREEN);
    let mut observed = [true, false].map(|together| {
        decoder.reset_capture_roots(together);
        let ReadStatus::Ready(precise) = decoder.global_precise().unwrap() else {
            panic!("not ready")
        };
        (precise.status, decoder.result_screen().unwrap())
    });
    assert_eq!(observed[0], observed[1]);
    std::mem::replace(&mut observed[0], (0, ReadStatus::NotReady))
}

const RESULTS: i64 = GameState::ResultScreen as i64;
const MENU: i64 = GameState::Menu as i64;

#[test]
fn both_results_screens_publish_the_same_result() {
    let offsets = LazerOffsets::embedded().unwrap();
    let results = [open_old_screen, open_new_screen].map(|open| {
        let mut memory = game(&offsets);
        open(&mut memory, &offsets);
        let (status, result) = read(memory, offsets.clone());
        assert_eq!(status, RESULTS);
        let ReadStatus::Ready(result) = result else {
            panic!("no result")
        };
        result
    });
    assert_eq!(results[0], results[1]);
    let result = &results[1];
    assert_eq!(
        (
            result.online_id,
            result.player_name.as_str(),
            result.mode,
            result.score,
            result.max_combo,
            result.mods.name.as_str(),
            result.statistics.great,
        ),
        (4_321.0, "Player", 3, 987_654.0, 456, "DT", 321)
    );
    assert_eq!(result.date, "2022-10-02T06:13:20.000Z");
}

#[test]
fn screens_sharing_one_trait_with_the_new_results_screen_stay_in_the_menu() {
    let offsets = LazerOffsets::embedded().unwrap();
    let v2 = *offsets.solo_results_v2().unwrap();
    // 2026.1223.1's matchmaking queue screen has the same object size and flags.
    let same_signature: fn(&mut SparseMemory, usize) = |memory, field| memory.ptr(field, 0x50_000);
    // A smaller screen followed in memory by an object that refers to the difficulty cache.
    let same_pointer: fn(&mut SparseMemory, usize) =
        |memory, _| memory.i64(SCREEN_TYPE, 0x358_0100_0000);
    // Not loaded yet, or a client that never resolved the cache.
    let null_pointer: fn(&mut SparseMemory, usize) = |memory, field| {
        memory.ptr(field, 0);
        let offsets = LazerOffsets::embedded().unwrap();
        memory.ptr(BASE + offsets.osu_game_osu_game_base.difficulty_cache, 0);
    };
    for change in [same_signature, same_pointer, null_pointer] {
        let mut memory = game(&offsets);
        open_new_screen(&mut memory, &offsets);
        change(&mut memory, SCREEN + v2.difficulty_cache);
        assert_eq!(read(memory, offsets.clone()), (MENU, ReadStatus::NotReady));
    }
}

#[test]
fn new_results_screen_only_decodes_a_score_info() {
    let offsets = LazerOffsets::embedded().unwrap();
    let mut other = game(&offsets);
    open_new_screen(&mut other, &offsets);
    other.i64(SCORE_TYPE, 0x120_0100_0200);
    let (status, result) = read(other, offsets.clone());
    assert_eq!(status, RESULTS);
    assert!(matches!(result, ReadStatus::Unsupported(_)));

    let mut empty = game(&offsets);
    open_new_screen(&mut empty, &offsets);
    empty.ptr(BINDABLE + 0x20, 0);
    assert_eq!(read(empty, offsets), (RESULTS, ReadStatus::NotReady));
}

#[test]
fn clients_without_the_new_results_screen_keep_the_old_one() {
    let asset = crate::assets::DaemonAssets::get("offsets.json").unwrap();
    let current = LazerOffsets::embedded().unwrap();
    let group = "osu.Game.Screens.RankingV2.SoloResultsScreenV2";
    let mut absent: Value = serde_json::from_slice(&asset.data).unwrap();
    let mut unmeasured = absent.clone();
    absent.as_object_mut().unwrap().remove(group);
    for (_, offset) in unmeasured[group].as_object_mut().unwrap() {
        *offset = Value::from(0);
    }
    for value in [absent, unmeasured] {
        let offsets = LazerOffsets::from_json(&serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(offsets.solo_results_v2().is_none());
        let mut old = game(&offsets);
        open_old_screen(&mut old, &offsets);
        let (status, result) = read(old, offsets.clone());
        assert_eq!(status, RESULTS);
        assert!(matches!(result, ReadStatus::Ready(_)));

        let mut unknown = game(&offsets);
        open_new_screen(&mut unknown, &current);
        assert_eq!(read(unknown, offsets).0, MENU);
    }
}

#[test]
fn spectating_is_recognised_wherever_the_client_keeps_the_player_api() {
    // 2026.1223.1 moved every `Player` field by 8 bytes.
    for api_field in [0x3f0, 0x3f8] {
        let mut offsets = LazerOffsets::embedded().unwrap();
        offsets.osu_game_screens_play_player.api_k_backing_field = api_field;
        let mut memory = game(&offsets);
        memory.ptr(
            SCREEN + offsets.osu_game_screens_play_player.api_k_backing_field,
            API,
        );
        memory.ptr(
            SCREEN
                + offsets
                    .osu_game_screens_play_spectator_player
                    .spectator_client_k_backing_field,
            0x34_000,
        );
        memory.ptr(
            SCREEN + offsets.osu_game_screens_play_spectator_player.score,
            0x51_000,
        );
        let mut decoder = LazerMemory::new(
            ProcessHandle::new(Arc::new(memory), ProcessBitness::X64),
            Arc::new(offsets),
            LazerPattern::source_default(),
        );
        decoder.set_resolved_state(BASE, SCREEN);
        assert!(decoder.check_spectator(SCREEN).unwrap());
    }
}

#[test]
fn result_and_chat_dates_truncate_dotnet_ticks_to_javascript_milliseconds() {
    const UNIX_EPOCH_TICKS: u64 = 621_355_968_000_000_000;
    let result_date = 0x1000usize;
    let chat_date = 0x2000usize;
    let mut memory = SparseMemory::default();
    memory.i64(result_date, (UNIX_EPOCH_TICKS - 9_999) as i64);
    memory.i64(chat_date, (UNIX_EPOCH_TICKS - 9_999) as i64);
    let process = ProcessHandle::new(Arc::new(memory), ProcessBitness::X64);
    assert_eq!(
        net_date(&process, result_date).unwrap(),
        "1970-01-01T00:00:00.000Z"
    );
    assert_eq!(
        net_date(&process, chat_date).unwrap(),
        "1970-01-01T00:00:00.000Z"
    );
}

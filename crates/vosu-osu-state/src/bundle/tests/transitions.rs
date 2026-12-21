mod pause;

use super::*;
use vosu_proptest::bounded;

#[test]
fn settings_snapshots_share_defaults_and_copy_only_changed_values() {
    let initial = SettingsState::default();
    let mut settings = initial.clone();
    assert!(Arc::ptr_eq(
        &initial.values,
        &SettingsState::default().values
    ));
    assert!(Arc::ptr_eq(&initial.values, &settings.values));

    let unchanged = [
        ("mania.scrollDirection".into(), json!(1)),
        ("visual.hitLighting".into(), Value::Null),
        ("missing".into(), json!(1)),
        ("mania.missing".into(), json!(1)),
        ("mania.scrollSpeed.missing".into(), json!(1)),
    ]
    .into_iter()
    .collect();
    settings.apply(&unchanged);
    assert!(Arc::ptr_eq(&initial.values, &settings.values));

    let update = [
        ("mania.scrollDirection".into(), json!(0)),
        ("visual.hitLighting".into(), json!(true)),
        ("groupType".into(), json!(7)),
    ]
    .into_iter()
    .collect();
    settings.apply(&update);
    assert!(!Arc::ptr_eq(&initial.values, &settings.values));
    assert_eq!(initial.values["mania"]["scrollDirection"], 1);
    assert_eq!(initial.values["visual"]["hitLighting"], Value::Null);
    assert_eq!(settings.values["mania"]["scrollDirection"], 0);
    assert_eq!(settings.values["visual"]["hitLighting"], true);
    assert_eq!(settings.values["groupType"], 7);
    let published = settings.clone();
    settings.apply(&update);
    assert!(Arc::ptr_eq(&published.values, &settings.values));

    settings.apply(&[("mania".into(), Value::Null)].into_iter().collect());
    assert_eq!(settings.values["mania"], Value::Null);
    assert_eq!(published.values["mania"]["scrollDirection"], 0);
    assert_eq!(*SettingsState::default().values, *initial.values);
}

#[test]
fn settings_updates_preserve_nested_object_order_and_number_representation() {
    let mut settings = SettingsState::default();
    let original: Value =
        serde_json::from_str(r#"{"first":{"a":1,"b":2},"array":[{"x":1,"y":2}],"zero":0.0}"#)
            .unwrap();
    settings.apply(&[("mania".into(), original)].into_iter().collect());
    let published = settings.clone();
    let replacement = r#"{"zero":-0.0,"array":[{"y":2,"x":1}],"first":{"b":2,"a":1}}"#;
    settings.apply(
        &[("mania".into(), serde_json::from_str(replacement).unwrap())]
            .into_iter()
            .collect(),
    );
    assert!(!Arc::ptr_eq(&published.values, &settings.values));
    assert_eq!(
        serde_json::to_string(&settings.values["mania"]).unwrap(),
        replacement
    );

    let published = settings.clone();
    settings.apply(
        &[("mania.zero".into(), serde_json::json!(0.0))]
            .into_iter()
            .collect(),
    );
    assert!(!Arc::ptr_eq(&published.values, &settings.values));
    assert_eq!(
        settings.values["mania"]["zero"].as_f64().unwrap().to_bits(),
        0.0_f64.to_bits()
    );
}

#[test]
fn state_defaults_and_retry_retention_match_source_contract() {
    let settings = SettingsState::default();
    assert_eq!(settings.values["mania"]["scrollDirection"], 1);
    assert_eq!(settings.values["keybinds"]["osu"]["k1"], "");
    let snapshot = StateBundle::new(ClientType::Stable, 9, Arc::new(EchoCalculation)).snapshot();
    assert!(snapshot.regular.menu.checksum.is_none());
    assert!(snapshot.regular.user.profile.is_none());
    assert_eq!(snapshot.precise.status, GameState::Menu.value() as i64);
    let mut configured = StateBundle::new(ClientType::Stable, 10, Arc::new(EchoCalculation));
    configured.set_capture_config(false, true);
    configured.gameplay.mode = 3;
    configured.gameplay.keypress_mode = 3;
    assert_eq!(configured.materialize_current().precise.mode, 3);
    let plan = configured.capture_plan();
    assert!(!plan.read_mania_scroll_speed);
    assert!(plan.show_mp_commands);

    let mut gameplay = GameplayState::default();
    assert_eq!(gameplay.grade_current, "");
    assert_eq!(gameplay.grade_expected, "");
    gameplay.is_default_state = false;
    gameplay.retries = 8;
    gameplay.mods.array = vec![vosu_osu_model::states::Mod {
        acronym: "HD".into(),
        settings: None,
    }];
    gameplay.player_name = "retained".into();
    gameplay.mode = 3;
    gameplay.keypress_mode = 3;
    gameplay.mods.checksum = "mods".into();
    gameplay.leaderboard_scores.push(raw_leaderboard_player());
    gameplay.hit_errors.all.push(10.0);
    gameplay.total_hit_error_squares = 100.0;
    gameplay.reset(true, ClientType::Stable);
    assert_eq!(
        (
            gameplay.retries,
            gameplay.player_name.as_str(),
            gameplay.mode,
            gameplay.keypress_mode,
        ),
        (8, "retained", 3, 3)
    );
    assert_eq!(gameplay.mods.checksum, "mods");
    assert_eq!(gameplay.leaderboard_scores.len(), 1);
    let expected_retry_grade = calculate_grade(
        false,
        &gameplay.mods.array,
        gameplay.mode as i32,
        gameplay.accuracy,
        &default_statistics(),
    );
    assert_eq!(gameplay.grade_current, expected_retry_grade);
    assert_eq!(gameplay.grade_expected, expected_retry_grade);
    let mut non_retry = gameplay.clone();
    let expected_non_retry_grade = calculate_grade(
        false,
        &non_retry.mods.array,
        non_retry.mode as i32,
        100.0,
        &default_statistics(),
    );
    non_retry.reset(false, ClientType::Stable);
    assert_eq!(non_retry.mode, 0);
    assert_eq!(non_retry.grade_current, expected_non_retry_grade);
    assert_eq!(non_retry.grade_expected, expected_non_retry_grade);

    assert_eq!(gameplay.hit_errors, HitErrorArray::default());
    assert_eq!(gameplay.total_hit_error_squares, 0.0);
}

#[test]
fn unstable_rate_uses_all_errors_including_releases() {
    let gameplay = GameplayState {
        hit_errors: HitErrorArray {
            all: vec![0.0, 10.0],
            press: vec![0.0],
            release: vec![10.0],
            key: None,
            offsets: Vec::new(),
        },
        total_hit_errors: 10.0,
        total_hit_error_squares: 100.0,
        ..GameplayState::default()
    };

    assert_eq!(gameplay.calculate_ur(), 50.0);
}

#[test]
fn unstable_rate_scales_by_current_clock_rate() {
    let mut gameplay = GameplayState {
        hit_errors: HitErrorArray {
            all: vec![0.0, 10.0],
            press: vec![0.0, 10.0],
            release: Vec::new(),
            key: None,
            offsets: Vec::new(),
        },
        total_hit_errors: 10.0,
        total_hit_error_squares: 100.0,
        ..GameplayState::default()
    };
    let mut result = score(0, 1);
    result.mods.rate = 1.5;
    gameplay.apply_score(&result, ClientType::Stable, 0);
    assert_eq!(gameplay.unstable_rate, 50.0 / 1.5);
}

#[tokio::test]
async fn user_profile_initializes_and_retains_last_connected_value() {
    let mut bundle = StateBundle::new(ClientType::Lazer, 10, Arc::new(EchoCalculation));
    let mut user = RawUser {
        name: "Guest".into(),
        accuracy: 100.0,
        ranked_score: 1.0,
        id: 1,
        level: 1.0,
        play_count: 1,
        play_mode: 0,
        rank: 1,
        country_code: 1,
        performance_points: 1.0,
        raw_bancho_status: 0,
        background_colour: -1,
        raw_login_status: 0,
        matchmaking: None,
    };
    let initial = RawRegularSnapshotBuilder::new(
        RegularCaptureContext::new(ClientType::Lazer, 10, 0, 1),
        Ok(ReadStatus::Ready(raw_global(GameState::Menu, 0))),
    )
    .user(Ok(ReadStatus::Ready(user.clone())))
    .publish();
    let initial = bounded!(bundle.apply_regular(initial)).expect("initial guest user transition");
    assert_eq!(
        initial
            .publication
            .regular
            .user
            .profile
            .as_ref()
            .map(|u| u.name.as_str()),
        Some("Guest"),
    );

    user.name = "player".into();
    user.raw_login_status = 65_793;
    let connected = RawRegularSnapshotBuilder::new(
        RegularCaptureContext::new(ClientType::Lazer, 10, 0, 2),
        Ok(ReadStatus::Ready(raw_global(GameState::Menu, 0))),
    )
    .user(Ok(ReadStatus::Ready(user.clone())))
    .publish();
    let connected = bounded!(bundle.apply_regular(connected)).expect("connected user transition");
    assert_eq!(
        connected
            .publication
            .regular
            .user
            .profile
            .as_ref()
            .map(|u| u.name.as_str()),
        Some("player"),
    );

    user.name = "Guest".into();
    user.raw_login_status = 0;
    let reconnecting = RawRegularSnapshotBuilder::new(
        RegularCaptureContext::new(ClientType::Lazer, 10, 0, 3),
        Ok(ReadStatus::Ready(raw_global(GameState::Menu, 0))),
    )
    .user(Ok(ReadStatus::Ready(user)))
    .publish();
    let reconnecting =
        bounded!(bundle.apply_regular(reconnecting)).expect("reconnecting user transition");
    assert_eq!(
        reconnecting
            .publication
            .regular
            .user
            .profile
            .as_ref()
            .map(|u| u.name.as_str()),
        Some("player"),
    );
}

#[test]
fn expected_grade_uses_live_accuracy() {
    let mut gameplay = GameplayState::default();
    let mut raw = score(3, 1);
    raw.accuracy = 98.5;
    gameplay.apply_score(&raw, ClientType::Stable, 100);
    let mut expected_statistics = gameplay.statistics.clone();
    expected_statistics.great = 100;
    let live = calculate_grade(
        false,
        &gameplay.mods.array,
        gameplay.mode as i32,
        gameplay.accuracy,
        &expected_statistics,
    );
    let perfect = calculate_grade(
        false,
        &gameplay.mods.array,
        gameplay.mode as i32,
        100.0,
        &expected_statistics,
    );
    assert_eq!(gameplay.grade_expected, live);
    assert_ne!(gameplay.grade_expected, perfect);
}

#[test]
fn tournament_menu_debounce_retains_old_map_for_five_hundred_ms() {
    let mut state = MenuState::default();
    let start = Instant::now();
    let first = RawMenu::Full(menu("first"));
    assert!(!state.apply(&first, true, start));
    assert!(state.checksum.is_none());
    assert!(!state.apply(&first, true, start + Duration::from_millis(499)));
    assert!(state.apply(&first, true, start + Duration::from_millis(500)));
    assert_eq!(state.checksum.as_deref(), Some("first"));

    let second = RawMenu::Full(menu("second"));
    assert!(!state.apply(&second, true, start + Duration::from_millis(600)));
    assert_eq!(state.checksum.as_deref(), Some("first"));
}

#[tokio::test]
async fn regular_transition_is_source_ordered_and_rewind_resets_epoch() {
    let mut bundle = StateBundle::new(ClientType::Stable, 7, Arc::new(EchoCalculation));
    bundle.set_calculate_pp(false);
    bundle.global.status = GameState::Play.value() as i64;
    bundle.global.play_time = 500.0;
    let first = RawRegularSnapshotBuilder::new(
        RegularCaptureContext::new(ClientType::Stable, 7, 0, 1),
        Ok(ReadStatus::Ready(raw_global(GameState::Play, 500))),
    )
    .menu(Ok(ReadStatus::Ready(RawMenu::Full(menu("map")))))
    .mp3_length(Ok(ReadStatus::Ready(60_000.0)))
    .gameplay(Ok(ReadStatus::Ready(score(3, 50))))
    .leaderboard(Ok(ReadStatus::Ready((
        true,
        None,
        vec![raw_leaderboard_player()],
    ))))
    .publish();
    let committed = bounded!(bundle.apply_regular(first)).expect("regular transition");
    assert_eq!(committed.context.status, GameState::Play.value() as i64);
    assert_eq!(committed.context.mode, 3);
    assert_eq!(
        committed.publication.regular.menu.checksum.as_deref(),
        Some("map")
    );
    assert_eq!(committed.publication.regular.gameplay.player_name, "player");
    assert_eq!(
        committed
            .publication
            .regular
            .gameplay
            .leaderboard_scores
            .len(),
        1
    );
    let epoch = committed.context.reset_epoch;

    bundle.global.play_time = 100.0;
    let rewind = RawRegularSnapshotBuilder::new(
        RegularCaptureContext::new(ClientType::Stable, 7, epoch, 2),
        Ok(ReadStatus::Ready(raw_global(GameState::Play, 100))),
    )
    .menu(Ok(ReadStatus::Ready(RawMenu::Checksum(
        vosu_osu_model::memory::MenuChecksum {
            gamemode: 0,
            ranked_status: 4.0,
        },
    ))))
    .gameplay(Ok(ReadStatus::Ready(score(3, 10))))
    .publish();
    let rewound = bounded!(bundle.apply_regular(rewind)).expect("rewind transition");
    assert!(rewound.context.reset_epoch > epoch);
    assert_eq!(rewound.context.committed_hit_error_index, 0);
    assert_eq!(rewound.context.accepted_precise_sequence, 0);
}

#[tokio::test]
async fn mismatched_calculation_key_cannot_mutate_published_state() {
    let mut bundle = StateBundle::new(ClientType::Stable, 11, Arc::new(MismatchedCalculation));
    let regular = RawRegularSnapshotBuilder::new(
        RegularCaptureContext::new(ClientType::Stable, 11, 0, 1),
        Ok(ReadStatus::Ready(raw_global(GameState::Menu, 0))),
    )
    .menu(Ok(ReadStatus::Ready(RawMenu::Full(menu("keyed-map")))))
    .audio_velocity_base(Ok(ReadStatus::Ready(vec![0.0; 40])))
    .publish();
    let committed = bounded!(bundle.apply_regular(regular)).expect("calculation transition");
    assert_eq!(committed.publication.regular.beatmap.full_pp, 0.0);
    assert!(committed.publication.regular.beatmap.source_key.is_none());
    assert_eq!(committed.publication.regular.result_screen.pp, 0.0);
}

#[tokio::test]
async fn lazer_bass_is_sampled_in_main_menu_and_retained_in_song_select() {
    let mut bundle = StateBundle::new(ClientType::Lazer, 11, Arc::new(EchoCalculation));
    let mut amplitude = vec![0.0; 40];
    amplitude[0] = 0.1;
    for (sequence, state, spectrum, velocity) in [
        (1, GameState::Menu, amplitude, 0.3 * 0.95),
        (2, GameState::Menu, vec![0.0; 40], 0.3 * 0.95 * 0.95),
        (3, GameState::SelectPlay, vec![1.0; 40], 0.3 * 0.95 * 0.95),
    ] {
        let raw = RawRegularSnapshotBuilder::new(
            RegularCaptureContext::new(ClientType::Lazer, 11, 0, sequence),
            Ok(ReadStatus::Ready(raw_global(state, 0))),
        )
        .audio_velocity_base(Ok(ReadStatus::Ready(spectrum)))
        .publish();
        let applied = bounded!(bundle.apply_regular(raw)).expect("regular publication");
        let density = applied.publication.regular.bass_density.density;
        assert!(
            (density - (1.0 + velocity) * 0.5).abs() < 1e-12,
            "{state:?}"
        );
    }
}

#[tokio::test]
async fn calculation_uses_post_read_paths_and_metadata_even_when_pp_disabled() {
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let backend = Arc::new(RecordingCalculation {
        requests: requests.clone(),
    });
    let mut bundle = StateBundle::new_with_root(ClientType::Stable, 12, "/game", backend);
    let (config_tx, config_rx) = watch::channel(crate::ReaderSettings::default());
    bundle.set_config_updates(config_rx);
    let config = crate::ReaderSettings {
        calculate_pp: false,
        read_mania_scroll_speed: false,
        show_mp_commands: true,
        ..Default::default()
    };
    config_tx.send_replace(config);
    let regular = RawRegularSnapshotBuilder::new(
        RegularCaptureContext::new(ClientType::Stable, 12, 0, 1),
        Ok(ReadStatus::Ready(raw_global(GameState::Menu, 0))),
    )
    .menu(Ok(ReadStatus::Ready(RawMenu::Full(menu("fresh-map")))))
    .publish();

    let committed = bounded!(bundle.apply_regular(regular)).expect("metadata calculation");
    assert!(!committed.next_capture.read_mania_scroll_speed);
    assert!(committed.next_capture.show_mp_commands);
    let requests = requests
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert!(!request.calculate_pp);
    assert!(request.entry.regular.menu.checksum.is_none());
    assert_eq!(
        request.current.regular.menu.checksum.as_deref(),
        Some("fresh-map")
    );
    assert_eq!(request.input.game_folder, PathBuf::from("/game"));
    assert_eq!(request.input.songs_folder, PathBuf::from("/game/songs"));
    assert_eq!(
        request.input.beatmap_path,
        PathBuf::from("/game/songs/set/map.osu"),
    );
    assert_eq!(request.input.checksum, "fresh-map");
    assert_eq!(request.input.mods, request.mods);
    assert_eq!(request.input.client_scoring, ClientType::Stable);
    assert_eq!(committed.publication.regular.beatmap.mods, request.mods);
    assert_eq!(
        committed.publication.regular.beatmap.source_key.as_deref(),
        Some("parsed"),
    );
}

#[tokio::test]
async fn first_play_calculation_uses_fresh_score_mode_and_mods() {
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut bundle = StateBundle::new(
        ClientType::Lazer,
        21,
        Arc::new(RecordingCalculation {
            requests: requests.clone(),
        }),
    );
    bundle.global.status = GameState::Play.value() as i64;
    bundle.global.play_time = 500.0;
    let mut dt = default_calculated_mods();
    dt.number = 64;
    dt.name = "DT".into();
    dt.checksum = "dt".into();
    let mut fresh_score = score(3, 10);
    fresh_score.mods = dt.clone();
    let regular = RawRegularSnapshotBuilder::new(
        RegularCaptureContext::new(ClientType::Lazer, 21, 0, 1),
        Ok(ReadStatus::Ready(raw_global(GameState::Play, 500))),
    )
    .menu(Ok(ReadStatus::Ready(RawMenu::Full(menu("fresh-play")))))
    .gameplay(Ok(ReadStatus::Ready(fresh_score)))
    .publish();

    let publication = bounded!(bundle.apply_regular(regular))
        .expect("first play calculation")
        .publication;
    let requests = requests
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].key.mode, 3);
    assert_eq!(requests[0].input.mode, 3);
    assert_eq!(requests[0].input.mods, dt);
    assert_eq!(requests[0].mods, dt);
    assert_eq!(publication.regular.gameplay.mode, 3);
    assert_eq!(publication.regular.gameplay.mods, dt);
    assert_eq!(publication.regular.beatmap.mode, Some(3));
    assert_eq!(publication.regular.beatmap.mods, dt);
}

#[tokio::test]
async fn retry_calculation_reuses_entry_and_publishes_exact_current_snapshot() {
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut bundle = StateBundle::new(
        ClientType::Stable,
        37,
        Arc::new(RecordingEmptyCalculation {
            requests: Arc::clone(&requests),
        }),
    );
    let transition = |sequence, play_time, combo| {
        RawRegularSnapshotBuilder::new(
            RegularCaptureContext::new(ClientType::Stable, 37, 0, sequence),
            Ok(ReadStatus::Ready(raw_global(GameState::Play, play_time))),
        )
        .menu(Ok(ReadStatus::Ready(RawMenu::Full(menu("retry-map")))))
        .gameplay(Ok(ReadStatus::Ready(score(0, combo))))
        .publish()
    };

    let before_retry = bounded!(bundle.apply_regular(transition(1, 500, 50)))
        .expect("initial gameplay publication")
        .publication;
    let retried =
        bounded!(bundle.apply_regular(transition(2, 100, 10))).expect("retry publication");

    let requests = requests
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(requests.len(), 2);
    let retry = &requests[1];
    assert!(Arc::ptr_eq(&retry.entry.regular, &before_retry.regular));
    assert!(!Arc::ptr_eq(&retry.entry.regular, &retry.current.regular));
    assert_eq!(retry.entry.regular.global.play_time, 500.0);
    assert_eq!(retry.current.regular.global.play_time, 100.0);
    assert_eq!(retry.entry.regular.gameplay.combo, 50);
    assert_eq!(retry.current.regular.gameplay.combo, 10);
    assert!(Arc::ptr_eq(
        &retry.entry.regular.beatmap.graph,
        &retry.current.regular.beatmap.graph,
    ));
    assert!(Arc::ptr_eq(
        &retry.current.regular,
        &retried.publication.regular,
    ));
    assert!(Arc::ptr_eq(
        &retry.current.precise,
        &retried.publication.precise,
    ));
    assert_eq!(retried.publication.reset_epoch, retried.context.reset_epoch);
    assert!(retried.context.reset_epoch > before_retry.reset_epoch);
}

#[tokio::test]
async fn editor_graph_change_retries_same_time_after_transient_failure() {
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let failures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut bundle = StateBundle::new(
        ClientType::Stable,
        22,
        Arc::new(ControlledCalculation {
            requests: requests.clone(),
            failures: failures.clone(),
        }),
    );
    bundle.global.status = GameState::Edit.value() as i64;
    bundle.global.play_time = 400.0;
    let snapshot = |sequence, raw_menu| {
        RawRegularSnapshotBuilder::new(
            RegularCaptureContext::new(ClientType::Stable, 22, 0, sequence),
            Ok(ReadStatus::Ready(raw_global(GameState::Edit, 400))),
        )
        .menu(Ok(ReadStatus::Ready(raw_menu)))
        .publish()
    };
    bounded!(bundle.apply_regular(snapshot(1, RawMenu::Full(menu("old")))))
        .expect("initial editor calculation");
    failures.store(1, std::sync::atomic::Ordering::Release);
    bounded!(bundle.apply_regular(snapshot(2, RawMenu::Full(menu("new")))))
        .expect("transient editor calculation keeps the reducer running");
    assert_eq!(bundle.previous_state_key, "");
    assert_eq!(
        bundle.beatmap.checksum, None,
        "the old map's values are gone"
    );
    bounded!(bundle.apply_regular(snapshot(
        3,
        RawMenu::Checksum(vosu_osu_model::memory::MenuChecksum {
            gamemode: 0,
            ranked_status: 4.0,
        }),
    )))
    .expect("same-time editor retry succeeds");
    let requests = requests
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[1].phase, CalculationPhase::Editor);
    assert_eq!(requests[1].play_time, requests[2].play_time);
    assert_eq!(requests[1].key.checksum, "new");
    assert_eq!(requests[2].key.checksum, "new");
    assert_eq!(bundle.previous_state_key, "new:0:");
    assert_eq!(bundle.beatmap.checksum.as_deref(), Some("new"));
    assert_eq!(bundle.calculation_failures, 0);
}

#[tokio::test]
async fn retry_not_ready_preserves_a_default_gameplay_marker() {
    let mut bundle = StateBundle::new(ClientType::Stable, 23, Arc::new(EchoCalculation));
    bundle.global.status = GameState::Play.value() as i64;
    bundle.global.play_time = 100.0;
    bundle.previous_time = 200.0;
    assert!(bundle.gameplay.is_default_state);
    let snapshot = RawRegularSnapshotBuilder::new(
        RegularCaptureContext::new(ClientType::Stable, 23, 0, 1),
        Ok(ReadStatus::Ready(raw_global(GameState::Play, 100))),
    )
    .gameplay(Ok(ReadStatus::NotReady))
    .publish();

    bounded!(bundle.apply_regular(snapshot)).expect("retry with player loader not ready");
    assert!(bundle.gameplay.is_default_state);
    assert_eq!(bundle.calculation_reset_generation, 1);
}

#[tokio::test]
async fn backward_seek_after_first_object_retains_accumulated_hit_errors() {
    let mut bundle = StateBundle::new(ClientType::Lazer, 24, Arc::new(EchoCalculation));
    bundle.global.status = GameState::Play.value() as i64;
    bundle.global.play_time = 204_737.0;
    bundle.previous_time = 204_737.0;
    bundle.beatmap.first_object_time = Some(820);
    bundle.gameplay.is_default_state = false;
    bundle.gameplay.hit_errors = press_hit_errors(vec![0.0, 1.0, -1.0]);
    bundle.gameplay.previous_hit_error_index = 3;

    let snapshot = RawRegularSnapshotBuilder::new(
        RegularCaptureContext::new(ClientType::Lazer, 24, 0, 1),
        Ok(ReadStatus::Ready(raw_global(GameState::Play, 29_526))),
    )
    .gameplay(Ok(ReadStatus::NotReady))
    .publish();

    bounded!(bundle.apply_regular(snapshot))
        .expect("backward seek remains in the active play epoch");

    assert_eq!(bundle.gameplay.hit_errors.all, [0.0, 1.0, -1.0]);
    assert_eq!(bundle.gameplay.previous_hit_error_index, 3);
    assert_eq!(bundle.calculation_reset_generation, 0);
}

#[tokio::test]
async fn stable_tourney_spectator_preserves_global_rank() {
    let mut bundle = StateBundle::new(ClientType::Stable, 13, Arc::new(EchoCalculation));
    bundle.set_roles(false, true);
    let snapshot = RawRegularSnapshotBuilder::new(
        RegularCaptureContext::new(ClientType::Stable, 13, 0, 1),
        Ok(ReadStatus::Ready(raw_global(GameState::Menu, 0))),
    )
    .tourney_user(Ok(ReadStatus::Ready(TourneyUser {
        id: 1,
        name: "player".into(),
        country: "US".into(),
        accuracy: 98.5,
        playcount: 2,
        ranked_score: 3.0,
        global_rank: 4,
        pp: 5.0,
    })))
    .publish();

    let committed =
        bounded!(bundle.apply_regular(snapshot)).expect("stable tournament spectator publication");

    assert_eq!(
        committed
            .publication
            .regular
            .tourney
            .user
            .as_ref()
            .map(|user| user.global_rank),
        Some(4)
    );
}

#[tokio::test]
async fn stable_global_not_ready_and_tourney_debounce_do_not_abort_later_updates() {
    let mut bundle =
        StateBundle::new_with_root(ClientType::Stable, 13, "/game", Arc::new(EchoCalculation));
    bundle.global.memory_songs_folder = "/missing/Songs".into();
    bundle.set_roles(true, false);
    let mut settings = SettingsObject::new();
    settings.insert("groupType".into(), json!(7));
    let regular = RawRegularSnapshotBuilder::new(
        RegularCaptureContext::new(ClientType::Stable, 13, 0, 1),
        Ok(ReadStatus::NotReady),
    )
    .menu(Ok(ReadStatus::Ready(RawMenu::Full(menu("debounced")))))
    .settings(Ok(ReadStatus::Ready(settings)))
    .publish();

    let committed =
        bounded!(bundle.apply_regular(regular)).expect("stable stale global transition");
    assert!(committed.publication.regular.menu.checksum.is_none());
    assert_eq!(committed.publication.regular.global.game_folder, "/game");
    assert_eq!(
        committed.publication.regular.global.songs_folder,
        format!(
            "{separator}game{separator}missing{separator}Songs",
            separator = std::path::MAIN_SEPARATOR
        ),
    );
    assert_eq!(
        committed.publication.regular.settings.values["groupType"],
        7
    );

    let mut lazer = StateBundle::new(ClientType::Lazer, 14, Arc::new(EchoCalculation));
    let mut settings = SettingsObject::new();
    settings.insert("groupType".into(), json!(9));
    let gated = RawRegularSnapshotBuilder::new(
        RegularCaptureContext::new(ClientType::Lazer, 14, 0, 1),
        Ok(ReadStatus::NotReady),
    )
    .settings(Ok(ReadStatus::Ready(settings)))
    .publish();
    let gated = bounded!(lazer.apply_regular(gated)).expect("lazer global gate");
    assert_eq!(gated.publication.regular.settings.values["groupType"], 0);
}

#[tokio::test]
async fn precise_publication_reuses_regular_arc_and_regular_reuses_clean_precise_arc() {
    let mut bundle = StateBundle::new(ClientType::Stable, 15, Arc::new(EchoCalculation));
    bundle.global.status = GameState::Play.value() as i64;
    bundle.global.play_time = 500.0;
    let leaderboard = vec![raw_leaderboard_player(); 1_000];
    let regular = RawRegularSnapshotBuilder::new(
        RegularCaptureContext::new(ClientType::Stable, 15, 0, 1),
        Ok(ReadStatus::Ready(raw_global(GameState::Play, 500))),
    )
    .menu(Ok(ReadStatus::Ready(RawMenu::Full(menu("arc-map")))))
    .gameplay(Ok(ReadStatus::Ready(score(0, 50))))
    .leaderboard(Ok(ReadStatus::Ready((true, None, leaderboard))))
    .publish();
    let first = bounded!(bundle.apply_regular(regular))
        .expect("initial regular publication")
        .publication;
    let regular_ptr = first.regular.gameplay.leaderboard_scores.as_ptr();

    let precise = RawPreciseSnapshotBuilder::new(
        PreciseCaptureContext::new(
            ClientType::Stable,
            15,
            first.reset_epoch,
            0,
            default_calculated_mods(),
            0,
            0,
        ),
        1,
        Ok(ReadStatus::Ready(GlobalPrecise {
            status: GameState::Play.value() as i64,
            time: 510.0,
        })),
    )
    .hit_errors(Ok(ReadStatus::Ready(hit_error_suffix(1, vec![2.0]))))
    .publish();
    let precise_publication = bounded!(bundle.apply_precise(precise))
        .expect("precise publication")
        .publication;
    assert!(Arc::ptr_eq(&first.regular, &precise_publication.regular));
    assert_eq!(
        precise_publication
            .regular
            .gameplay
            .leaderboard_scores
            .as_ptr(),
        regular_ptr,
    );
    assert!(!Arc::ptr_eq(&first.precise, &precise_publication.precise));
    assert_eq!(precise_publication.precise.committed_hit_error_index, 1);

    let next = RawRegularSnapshotBuilder::new(
        RegularCaptureContext::new(ClientType::Stable, 15, 0, 2),
        Ok(ReadStatus::Ready(raw_global(GameState::Play, 510))),
    )
    .menu(Ok(ReadStatus::Ready(RawMenu::Checksum(
        vosu_osu_model::memory::MenuChecksum {
            gamemode: 0,
            ranked_status: 4.0,
        },
    ))))
    .gameplay(Ok(ReadStatus::Ready(score(0, 50))))
    .publish();
    let next = bounded!(bundle.apply_regular(next))
        .expect("next regular publication")
        .publication;
    assert!(!Arc::ptr_eq(&precise_publication.regular, &next.regular));
    assert!(Arc::ptr_eq(&precise_publication.precise, &next.precise));
}

#[test]
fn precise_publication_reuses_only_unchanged_nested_arcs() {
    let mut bundle = StateBundle::new(ClientType::Stable, 16, Arc::new(EchoCalculation));
    bundle.global.status = GameState::Play.value() as i64;
    bundle.global.play_time = 500.0;
    bundle.gameplay.keypress_mode = 3;
    bundle.gameplay.key_overlay = vec![KeyOverlayButton {
        name: Arc::from("K1"),
        is_pressed: true,
        count: 1,
    }];
    bundle.gameplay.keypresses = vec![KeypressButton {
        name: Arc::from("K1"),
        is_pressed: true,
        count: 1,
        pressed_at: Some(500.0),
        released_at: None,
    }];
    bundle.gameplay.hit_errors = HitErrorArray {
        all: vec![-4.0],
        press: vec![-4.0],
        release: Vec::new(),
        key: None,
        offsets: Vec::new(),
    };
    bundle.gameplay.total_hit_errors = -4.0;
    bundle.gameplay.previous_hit_error_index = 1;
    bundle.gameplay.unstable_rate = 2.5;

    let first = bundle.publish_precise_state();
    assert_eq!(
        (
            first.precise.status,
            first.precise.play_time,
            first.precise.mode,
            first.precise.total_hit_errors,
            first.precise.committed_hit_error_index,
            first.precise.unstable_rate,
        ),
        (GameState::Play.value() as i64, 500.0, 3, -4.0, 1, 2.5),
    );

    let unchanged = bundle.publish_precise_state();
    assert!(!Arc::ptr_eq(&first.precise, &unchanged.precise));
    assert!(Arc::ptr_eq(
        &first.precise.key_overlay,
        &unchanged.precise.key_overlay,
    ));
    assert!(Arc::ptr_eq(
        &first.precise.keypresses,
        &unchanged.precise.keypresses,
    ));
    assert!(Arc::ptr_eq(
        &first.precise.hit_errors,
        &unchanged.precise.hit_errors,
    ));

    bundle.global.play_time = 508.0;
    let time_updated = bundle.publish_precise_state();
    assert!(!Arc::ptr_eq(&unchanged.precise, &time_updated.precise));
    assert_eq!(time_updated.precise.play_time, 508.0);
    assert!(Arc::ptr_eq(
        &unchanged.precise.key_overlay,
        &time_updated.precise.key_overlay,
    ));
    assert!(Arc::ptr_eq(
        &unchanged.precise.keypresses,
        &time_updated.precise.keypresses,
    ));
    assert!(Arc::ptr_eq(
        &unchanged.precise.hit_errors,
        &time_updated.precise.hit_errors,
    ));

    bundle.gameplay.key_overlay[0].count = 2;
    let overlay_updated = bundle.publish_precise_state();
    assert!(!Arc::ptr_eq(
        &time_updated.precise.key_overlay,
        &overlay_updated.precise.key_overlay,
    ));
    assert_eq!(overlay_updated.precise.key_overlay[0].count, 2);
    assert!(Arc::ptr_eq(
        &time_updated.precise.keypresses,
        &overlay_updated.precise.keypresses,
    ));
    assert!(Arc::ptr_eq(
        &time_updated.precise.hit_errors,
        &overlay_updated.precise.hit_errors,
    ));

    bundle.gameplay.keypresses[0].pressed_at = Some(508.0);
    let keypress_updated = bundle.publish_precise_state();
    assert!(Arc::ptr_eq(
        &overlay_updated.precise.key_overlay,
        &keypress_updated.precise.key_overlay,
    ));
    assert!(!Arc::ptr_eq(
        &overlay_updated.precise.keypresses,
        &keypress_updated.precise.keypresses,
    ));
    assert_eq!(
        keypress_updated.precise.keypresses[0].pressed_at,
        Some(508.0),
    );
    assert!(Arc::ptr_eq(
        &overlay_updated.precise.hit_errors,
        &keypress_updated.precise.hit_errors,
    ));

    bundle.gameplay.hit_errors.all.push(6.0);
    bundle.gameplay.hit_errors.release.push(6.0);
    let hit_updated = bundle.publish_precise_state();
    assert!(Arc::ptr_eq(
        &keypress_updated.precise.key_overlay,
        &hit_updated.precise.key_overlay,
    ));
    assert!(Arc::ptr_eq(
        &keypress_updated.precise.keypresses,
        &hit_updated.precise.keypresses,
    ));
    assert!(!Arc::ptr_eq(
        &keypress_updated.precise.hit_errors,
        &hit_updated.precise.hit_errors,
    ));
    assert_eq!(hit_updated.precise.hit_errors.all, [-4.0, 6.0]);
    assert_eq!(hit_updated.precise.hit_errors.release, [6.0]);
}

#[tokio::test]
async fn room_state_enters_updates_and_clears_on_unavailable_reads() {
    for source in [ClientType::Lazer, ClientType::Stable] {
        let mut bundle = StateBundle::new(source, 10, Arc::new(EchoCalculation));
        for (index, id) in [Some(42), Some(43), None, Some(44), None]
            .into_iter()
            .enumerate()
        {
            let room = match id {
                Some(room_id) => Ok(ReadStatus::Ready(RawLazerRoom {
                    room_id,
                    users: Vec::new(),
                })),
                None if index == 2 => Ok(ReadStatus::NotReady),
                None => Err(vosu_plugin_api::memory::MemoryError::Corrupt {
                    context: "room fixture",
                    address: 0,
                    message: "disconnected",
                }),
            };
            let sample = RawRegularSnapshotBuilder::new(
                RegularCaptureContext::new(source, 10, 0, index as u64 + 1),
                Ok(ReadStatus::Ready(raw_global(GameState::Menu, 0))),
            )
            .room(room)
            .publish();
            let transition = bounded!(bundle.apply_regular(sample)).unwrap();
            assert_eq!(
                transition
                    .publication
                    .regular
                    .room
                    .info
                    .as_ref()
                    .map(|room| room.room_id),
                if source == ClientType::Lazer {
                    id
                } else {
                    None
                },
            );
        }
    }
}

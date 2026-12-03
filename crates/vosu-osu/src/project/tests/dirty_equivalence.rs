//! Compare the actual wire updates, with the same previously published values on
//! both paths. Only the production path is allowed to skip pointers or sections.
use super::*;
use crate::project::{
    Caches, DiffSink, LastValues, ProjectionSink, SessionFacts, o5_tests, project_default,
};
use serde_json::json;
use vosu_osu_calc::{
    beatmap::{BeatmapCache, BeatmapInput, ModSet, Ruleset, ScoringMode},
    live_beatmap::LiveBeatmapEngine,
};
use vosu_osu_model::{
    enums::ClientType,
    memory::{
        BeatmapResources, CurrentSkin, LazerRoom, LazerSpectator, LazerSpectatorEntry, Score, User,
    },
    states::{KeyOverlayButton, Mod, MultiplayerTeamType, Statistics, TourneyManagerChatItem},
};
use vosu_plugin_api::PublishBatchWriter;

fn delta(
    before: &StateBundleSnapshot,
    after: &StateBundleSnapshot,
    before_facts: &SessionFacts,
    after_facts: &SessionFacts,
    dirty: Dirty,
) -> Vec<u8> {
    let mut last = LastValues::default();
    let mut writer = PublishBatchWriter::new();
    let mut caches = Caches::default();
    writer.begin(1);
    project_default(
        before,
        before_facts,
        &mut caches,
        &mut DiffSink::new(&mut last, &mut writer),
    );
    writer.begin(1);
    project_default(
        after,
        after_facts,
        &mut caches,
        &mut DiffSink::filtered(&mut last, &mut writer, dirty),
    );
    let mut bytes = Vec::new();
    writer.finish_into(&mut bytes).unwrap();
    bytes
}

struct Case<'a> {
    before: &'a StateBundleSnapshot,
    facts: &'a SessionFacts,
}

impl Case<'_> {
    fn check(&self, field: &str, change: impl FnOnce(&mut StateBundleSnapshot)) {
        let mut after = self.before.clone();
        change(&mut after);
        self.compare(field, &after, self.facts, false);
    }

    fn compare(
        &self,
        field: &str,
        after: &StateBundleSnapshot,
        facts: &SessionFacts,
        session_dirty: bool,
    ) {
        let dirty = Dirty::between_with_session(Some(self.before), after, session_dirty, false);
        let filtered = delta(self.before, after, self.facts, facts, dirty);
        let unfiltered = delta(self.before, after, self.facts, facts, Dirty::ALL);
        assert!(
            filtered == unfiltered,
            "wire delta mismatch for {field}, client={:?}, status={}, mode={}",
            self.facts.client,
            self.before.precise.status,
            self.before.precise.mode
        );
    }
}

// Every entry starts from the same captured state. Separate nested-field
// mutations matter: replacing an entire option/Arc can hide a bad comparator.
macro_rules! fields {
    ($case:expr, |$s:ident| $target:expr; $($($path:tt).+ => $value:expr),+ $(,)?) => {
        $( $case.check(concat!(stringify!($target), ".", stringify!($($path).+)), |$s| {
            ($target).$($path).+ = $value;
        }); )+
    };
}

// The target is a fresh mutable path in each case, so each update touches only
// one field, including individual judgements, mod fields and PP components.
fn statistics(case: &Case<'_>, target: impl Fn(&mut StateBundleSnapshot) -> &mut Statistics) {
    fields!(case, |s| target(s);
        perfect => 1, great => 2, good => 3, ok => 4, meh => 5, miss => 6,
        small_tick_miss => 7, small_tick_hit => 8, large_tick_miss => 9, large_tick_hit => 10,
        small_bonus => 11, large_bonus => 12, ignore_miss => 13, ignore_hit => 14,
        combo_break => 15, slider_tail_hit => 16, legacy_combo_increase => Some(17),
        legacy_combo_bonus => Some(vosu_osu_model::states::LegacyComboBonus { geki: 2, katu: 3 }),
    );
}

fn mods(case: &Case<'_>, target: impl Fn(&mut StateBundleSnapshot) -> &mut CalculateMods) {
    fields!(case, |s| target(s);
        checksum => "DT".into(), number => 64, name => "Double Time".into(), rate => 1.5,
        array => vec![Mod { acronym: "AT".into(), settings: None }],
    );
}

fn performance(
    case: &Case<'_>,
    target: impl Fn(&mut StateBundleSnapshot) -> &mut PerformanceAttributes,
) {
    fields!(case, |s| target(s);
        pp => 10.25, accuracy => 20.5, aim => 30.75, difficulty => 40.125,
        flashlight => 50.25, speed => 60.5, reading => 70.75,
    );
}

fn regular(s: &mut StateBundleSnapshot) -> &mut RegularState {
    Arc::make_mut(&mut s.regular)
}

fn precise(s: &mut StateBundleSnapshot) -> &mut PreciseState {
    Arc::make_mut(&mut s.precise)
}

fn precise_fields(case: &Case<'_>) {
    fields!(case, |s| precise(s);
        status => 1, mode => 3, play_time => 1650.0, unstable_rate => 75.25,
        total_hit_errors => 2.0, committed_hit_error_index => 13,
        catcher => None, key_overlay => Arc::new(Vec::new()),
        keypresses => Arc::new(Vec::new()), hit_errors => Arc::new(HitErrorArray::default()),
    );
    fields!(case, |s| precise(s).catcher.as_mut().unwrap(); x => 100.0, dashing => true);
    fields!(case, |s| &mut Arc::make_mut(&mut precise(s).key_overlay)[0];
        name => Arc::from("M1"), is_pressed => true, count => 3,
    );
    fields!(case, |s| &mut Arc::make_mut(&mut precise(s).keypresses)[0];
        name => Arc::from("K2"), is_pressed => true, count => 4,
        pressed_at => Some(1000.0), released_at => Some(1200.0),
    );
    fields!(case, |s| Arc::make_mut(&mut precise(s).hit_errors);
        all => vec![-1.0, 12.0], press => vec![8.0], release => vec![9.0],
        offsets => vec![-3.0, 3.0], key => None,
    );
    fields!(case, |s| Arc::make_mut(&mut precise(s).hit_errors).key.as_mut().unwrap();
        press => vec![vec![3.0]], release => vec![vec![4.0]], press_columns => vec![Some(0)],
    );
}

fn regular_fields(case: &Case<'_>) {
    fields!(case, |s| &mut regular(s).global;
        paused => true, is_watching_replay => true, is_multi_spectating => true,
        is_replay_ui_hidden => true, show_interface => true, chat_status => 1,
        status => 7, play_time => 1700.0, game_time => 19,
        game_folder => "alternate-game".into(), songs_folder => "alternate-songs".into(),
        skin_folder => "alternate-skin".into(), memory_songs_folder => "memory-songs".into(),
        current_skin => None, render => None,
    );
    case.check("play_clock[0]", |s| regular(s).global.play_clock[0] = 100.5);
    case.check("play_clock[1]", |s| regular(s).global.play_clock[1] = 200.5);
    fields!(case, |s| regular(s).global.render.as_mut().unwrap();
        spectating => true, clock => None,
    );
    if case.facts.client == ClientType::Lazer {
        fields!(case, |s| regular(s).global.render.as_mut().unwrap().clock.as_mut().unwrap();
            rate => 1.25, running => false,
        );
    }
    fields!(case, |s| Arc::make_mut(regular(s).global.current_skin.as_mut().unwrap());
        name => "changed".into(), builtin => None, base => Some("argon".into()),
        files => [("cursor.png".into(), "hash".into())].into(),
    );
    mods(case, |s| &mut regular(s).global.menu_mods);

    fields!(case, |s| &mut regular(s).menu;
        gamemode => Some(3), map_id => Some(2), set_id => Some(3), mp3_length => Some(8540.0),
        ranked_status => Some(5.0), checksum => Some("map-a".into()),
        title => Some("title".into()), title_original => Some("title unicode".into()),
        artist => Some("artist".into()), artist_original => Some("artist unicode".into()),
        creator => Some("mapper".into()), difficulty => Some("expert".into()),
        folder => Some("batched".into()), filename => Some("test.osu".into()),
        background_filename => Some("other.png".into()), audio_filename => Some("other.ogg".into()),
        plays => Some(18), ar => Some(9.0), cs => Some(4.0), hp => Some(6.0), od => Some(7.0),
        audio_file_mimetype => Some("audio/ogg".into()), background_file_mimetype => Some("image/png".into()),
        object_count => Some(15), resource_generation => 2,
        resources => Some(Arc::new(BeatmapResources { files: Default::default(), audio_name: "song.ogg".into(), background_name: "bg.png".into() })),
    );
    fields!(case, |s| &mut regular(s).bass_density; density => 1.25, current_audio_velocity => 1.0);
    fields!(case, |s| &mut regular(s).settings;
        values => serde_json::from_value(json!({"skin": {"name": "changed"}, "leaderboardType": 2, "visual": {"hitLighting":true}})).unwrap(),
    );
    fields!(case, |s| &mut regular(s).user; profile => None);
    fields!(case, |s| regular(s).user.profile.as_mut().unwrap();
        name => "other user".into(), accuracy => 97.5, ranked_score => 1234.0, id => 42,
        level => 99.0, play_count => 1212, play_mode => 3, rank => 6, country_code => 1,
        performance_points => 456.0, raw_bancho_status => 1, background_colour => -255,
        raw_login_status => 4, matchmaking => Some(serde_json::from_value(json!({"rating":12.5,"rank":null,"plays":4,"wins":3,"isProvisional":true})).unwrap()),
    );
    fields!(case, |s| &mut regular(s).room; info => Some(LazerRoom { room_id: 17, users: Vec::new() }));
    fields!(case, |s| &mut regular(s).ranked_play;
        info => Some(serde_json::from_value(json!({"stage":2,"currentRound":3,"starRating":6.5,"damageMultiplier":1.2,"activeUserId":1,"winningUserId":2,"users":[]})).unwrap()),
    );
    fields!(case, |s| &mut regular(s).lazer_multi_spectating;
        data => None,
    );
    fields!(case, |s| regular(s).lazer_multi_spectating.data.as_mut().unwrap();
        chat => vec![TourneyManagerChatItem { time: "1".into(), name: "player".into(), content: "hello".into() }],
        spectating_clients => Vec::new(),
    );
    fields!(case, |s| &mut regular(s).lazer_multi_spectating.data.as_mut().unwrap().spectating_clients[0];
        team => MultiplayerTeamType::Blue, score => None,
    );
    // Stable aggregate has an independent dirty revision rather than these fields.
    fields!(case, |s| &mut regular(s).tourney;
        is_default_state => false, messages => vec![TourneyManagerChatItem { time: "2".into(), name: "player".into(), content: "stable chat".into() }],
        user => Some(vosu_osu_state::TourneyUserState {
            accuracy: 98.0, ranked_score: 1000.0, play_count: 2, global_rank: 500,
            pp: 100.0, name: "player".into(), country: "US".into(), id: 10,
        }),
    );
    fields!(case, |s| &mut regular(s).tourney.scoreboard;
        ipc_state => 1, left_stars => 2, right_stars => 3, best_of => 5, stars_visible => true,
        score_visible => true, first_team_name => "left".into(), second_team_name => "right".into(),
        first_team_score => 42, second_team_score => 43,
    );
}

fn beatmap_fields(case: &Case<'_>) {
    fields!(case, |s| &mut regular(s).beatmap;
        checksum => Some("alternate".into()), mode => Some(2), first_object_time => Some(500),
        full_pp => 320.5, source_key => Some("source".into()), graph_mp3_length => Some(3000.0),
        parsed => None, attributes => None,
        pp_acc => [(99, 213.5), (100, 250.0)].into(), graph => Arc::new(StrainGraph::default()),
    );
    mods(case, |s| &mut regular(s).beatmap.mods);
    fields!(case, |s| &mut regular(s).beatmap.event_status; kiai => true, break_time => true, bpm => 135.5);
    fields!(case, |s| regular(s).beatmap.attributes.as_mut().unwrap();
        stars => 5.0, pp => 32.0, max_achieved => 70.25, max_achievable => 125.0, fc_pp => 115.0,
    );
    performance(case, |s| {
        &mut regular(s).beatmap.attributes.as_mut().unwrap().current
    });
    performance(case, |s| {
        &mut regular(s).beatmap.attributes.as_mut().unwrap().fc
    });
    fields!(case, |s| Arc::make_mut(&mut regular(s).beatmap.graph);
        primary => vec![-0.0, 1.5], x_axis => vec![0.0, 1.0], series => Vec::new(),
    );
    fields!(case, |s| &mut Arc::make_mut(&mut regular(s).beatmap.graph).series[0];
        name => "stamina".into(), data => vec![2.0, 2.5],
    );
}

fn gameplay_fields(case: &Case<'_>) {
    fields!(case, |s| &mut regular(s).gameplay;
        is_default_state => false, is_key_overlay_default_state => false, failed => true,
        retries => 2, player_name => "test".into(), mode => 3, keypress_mode => 3,
        score => 1234.5, player_hp_smooth => 100.0, player_hp => 110.0, accuracy => 95.5,
        combo => 23, max_combo => 31, combo_previous => 12, hit_miss_previous => 2,
        slider_breaks => 3, unstable_rate => 50.25, grade_current => "A".into(), grade_expected => "S".into(),
        key_overlay => vec![overlay()], keypresses => vec![keypress()], keypress_identity_mode => Some(2),
        hit_errors => HitErrorArray { all: vec![1.0], ..Default::default() },
        catcher => Some(Catcher { x: 16.0, dashing: true }), total_hit_errors => 14.0,
        total_hit_error_squares => 17.0, previous_hit_error_index => 3, previous_play_time => 1234.0,
        leaderboard_visible => true, leaderboard_scores => Vec::new(),
        calculated => ProgressiveAttributes { stars: 3.5, ..Default::default() },
    );
    statistics(case, |s| &mut regular(s).gameplay.statistics);
    statistics(case, |s| &mut regular(s).gameplay.maximum_statistics);
    mods(case, |s| &mut regular(s).gameplay.mods);
    fields!(case, |s| &mut regular(s).gameplay.leaderboard_player;
        user_id => Some(13), name => "new player".into(), score => 1000.0, combo => 3,
        accuracy => 99.5, max_combo => 7, team => 2, position => 3, is_passing => true,
    );
    mods(case, |s| &mut regular(s).gameplay.leaderboard_player.mods);
    statistics(case, |s| {
        &mut regular(s).gameplay.leaderboard_player.statistics
    });
    fields!(case, |s| &mut regular(s).gameplay.leaderboard_scores[0];
        user_id => 25, name => "new opponent".into(), score => 1000.0, combo => 3,
        accuracy => 99.5, max_combo => 7, team => 2, position => 3, is_passing => true,
    );
    mods(case, |s| {
        &mut regular(s).gameplay.leaderboard_scores[0].mods
    });
    statistics(case, |s| {
        &mut regular(s).gameplay.leaderboard_scores[0].statistics
    });

    fields!(case, |s| &mut regular(s).result_screen;
        pp => 350.5, fc_pp => 430.5, grade => "A".into(), previous_beatmap => "result-map".into(),
    );
    fields!(case, |s| &mut regular(s).result_screen.raw;
        online_id => 15.0, player_name => "winner".into(), mode => 3, accuracy => 97.5,
        max_combo => 61, score => 9_876.0, date => "2020-01-01".into(),
    );
    mods(case, |s| &mut regular(s).result_screen.raw.mods);
    statistics(case, |s| &mut regular(s).result_screen.raw.statistics);
    statistics(case, |s| {
        &mut regular(s).result_screen.raw.maximum_statistics
    });
}

fn overlay() -> KeyOverlayButton {
    KeyOverlayButton {
        name: Arc::from("K1"),
        is_pressed: false,
        count: 1,
    }
}

fn keypress() -> KeypressButton {
    KeypressButton {
        name: Arc::from("K1"),
        is_pressed: false,
        count: 1,
        pressed_at: None,
        released_at: None,
    }
}

fn fixture() -> StateBundleSnapshot {
    let mut snapshot = o5_tests::sample();
    let r = regular(&mut snapshot);
    r.beatmap.parsed = Some(BeatmapCache::new(LiveBeatmapEngine).load(
        BeatmapInput::Content {
            content: "osu file format v14\n[General]\nMode:0\n[Metadata]\nSource:fixture\nTags:fixture\n[Difficulty]\nCircleSize:4\n[TimingPoints]\n0,500,4,2,1,80,1,0\n[HitObjects]\n64,192,1000,1,0,0:0:0:0:\n128,192,3000,1,0,0:0:0:0:\n",
            identity_path: None,
        }, Ruleset::Osu, &ModSet::new("nm", Vec::new(), 1.0).unwrap(), ScoringMode::Lazer,
    ).unwrap());
    r.beatmap.attributes = Some(ProgressiveAttributes {
        pp: 11.0,
        ..Default::default()
    });
    r.beatmap.graph = Arc::new(StrainGraph {
        primary: vec![1.0],
        x_axis: vec![1.0],
        series: vec![GraphSeries {
            name: "aim".into(),
            data: vec![1.0],
        }],
    });
    r.global.current_skin = Some(Arc::new(CurrentSkin {
        name: "skin".into(),
        builtin: Some("classic".into()),
        base: None,
        files: Default::default(),
    }));
    let user = User {
        name: "initial".into(),
        accuracy: 98.5,
        ranked_score: 100.0,
        id: 1,
        level: 3.0,
        play_count: 8,
        play_mode: 0,
        rank: 7,
        country_code: 0,
        performance_points: 100.0,
        raw_bancho_status: 0,
        background_colour: 0,
        raw_login_status: 0,
        matchmaking: None,
    };
    r.user.profile = Some(user.clone());
    let stats = r.gameplay.statistics.clone();
    r.lazer_multi_spectating.data = Some(LazerSpectator {
        chat: Vec::new(),
        spectating_clients: vec![LazerSpectatorEntry {
            team: MultiplayerTeamType::Red,
            user,
            result_screen: None,
            score: Some(Score {
                failed: false,
                retries: 0,
                player_name: "spectated".into(),
                mods: r.gameplay.mods.clone(),
                mode: 0,
                score: 1000.0,
                player_hp_smooth: 150.0,
                player_hp: 160.0,
                accuracy: 95.0,
                statistics: stats.clone(),
                maximum_statistics: stats,
                combo: 10,
                max_combo: 12,
                pp: None,
            }),
        }],
    });
    r.gameplay.leaderboard_scores.push(LeaderboardPlayer {
        user_id: 17,
        name: "opponent".into(),
        score: 100.0,
        combo: 2,
        accuracy: 100.0,
        max_combo: 2,
        mods: r.gameplay.mods.clone(),
        statistics: r.gameplay.statistics.clone(),
        team: 0,
        position: 1,
        is_passing: false,
    });
    let p = precise(&mut snapshot);
    p.play_time = 1300.0;
    p.catcher = Some(Catcher {
        x: 10.0,
        dashing: false,
    });
    p.key_overlay = Arc::new(vec![overlay()]);
    p.keypresses = Arc::new(vec![keypress()]);
    p.hit_errors = Arc::new(HitErrorArray {
        all: vec![2.0],
        press: vec![2.0],
        release: vec![],
        offsets: vec![2.0],
        key: Some(KeyHitErrors {
            press: vec![vec![2.0]],
            ..Default::default()
        }),
    });
    snapshot
}

#[test]
fn single_field_changes_match_unfiltered_wire_deltas() {
    let mut snapshot = fixture();
    for (client, status, mode) in [
        (ClientType::Stable, 0, 0),
        (ClientType::Stable, 2, 0),
        (ClientType::Stable, 7, 0),
        (ClientType::Lazer, 2, 2),
        (ClientType::Lazer, 11, 0),
    ] {
        snapshot.source = client;
        precise(&mut snapshot).status = status;
        precise(&mut snapshot).mode = mode;
        // Stable's fallback mod rate must be observed without overriding it with a clock.
        regular(&mut snapshot).global.render = Some(ClientRenderState {
            spectating: false,
            clock: (client == ClientType::Lazer).then_some(PlaybackClock {
                rate: 1.0,
                running: true,
            }),
        });
        let mut facts = o5_tests::facts(client);
        facts.settings.tournament_spectator = true;
        facts.settings.tournament_ipc_id = Some(7.0);
        let case = Case {
            before: &snapshot,
            facts: &facts,
        };
        fields!(case, |s| s;
            generation => 2, reset_epoch => 1,
            source => if client == ClientType::Stable { ClientType::Lazer } else { ClientType::Stable },
        );
        if client == ClientType::Stable {
            case.check("render.clock", |s| {
                regular(s).global.render.as_mut().unwrap().clock = Some(PlaybackClock {
                    rate: 1.25,
                    running: true,
                })
            });
        }
        precise_fields(&case);
        regular_fields(&case);
        beatmap_fields(&case);
        gameplay_fields(&case);
        let mut next_facts = o5_tests::facts(client);
        next_facts.settings = facts.settings.clone();
        next_facts.foreground = Some(true);
        case.compare("foreground", &snapshot, &next_facts, true);
        next_facts.foreground = None;
        next_facts.settings.tournament_spectator = false;
        case.compare("tournament_spectator", &snapshot, &next_facts, true);
        next_facts.settings.tournament_spectator = true;
        next_facts.settings.tournament_ipc_id = Some(8.0);
        case.compare("tournament_ipc_id", &snapshot, &next_facts, true);
        next_facts.settings.tournament_ipc_id = facts.settings.tournament_ipc_id;
        next_facts.settings.devserver_endpoint = Some("local.example.test".into());
        case.compare("devserver_endpoint", &snapshot, &next_facts, true);
    }
}

#[test]
fn untouched_groups_never_invoke_the_encoder() {
    let initial = o5_tests::sample();
    let mut next = initial.clone();
    Arc::make_mut(&mut next.regular).menu.title = Some("changed".into());
    let dirty = Dirty::between(Some(&initial), &next);
    assert!(dirty.contains(P::ChartTitle));
    assert!(!dirty.contains(P::OsuBeatmapStats));
    assert!(!dirty.contains(P::OsuProfile));
    assert!(!dirty.contains(P::OsuKeysAll));
    assert!(!dirty.contains(P::OsuSettingsResolution));
    let mut last = LastValues::default();
    let mut writer = PublishBatchWriter::new();
    writer.begin(10);
    let mut sink = DiffSink::filtered(&mut last, &mut writer, dirty);
    let mut called = false;
    sink.put_cbor(P::OsuBeatmapStats, &mut |_| called = true);
    assert!(!called, "unchanged groups must not encode before diffing");
    sink.put_cbor(P::ChartTitle, &mut |out| {
        called = true;
        out.push(0xf6);
    });
    assert!(called, "changed groups must reach their encoder");
}

#[test]
fn fine_grained_score_and_precise_time_isolate_unrelated_encoders() {
    let initial = o5_tests::sample();

    let mut score_next = initial.clone();
    Arc::make_mut(&mut score_next.regular).gameplay.score = 42.0;
    let dirty = Dirty::between(Some(&initial), &score_next);
    assert!(dirty.contains(P::PlayScore));
    assert!(dirty.contains(P::OsuPlayScore));
    assert!(!dirty.contains(P::OsuResult));
    assert!(!dirty.contains(P::OsuTourney));
    assert!(!dirty.contains(P::OsuPlayCombo));
    assert!(!dirty.contains(P::OsuPlayJudgements));
    assert!(!dirty.contains(P::OsuPlayStatistics));
    assert!(!dirty.contains(P::OsuLeaderboard));
    assert!(!dirty.contains(P::OsuSessionFocused));

    let mut time_next = initial.clone();
    Arc::make_mut(&mut time_next.precise).play_time = 123.5;
    let dirty = Dirty::between(Some(&initial), &time_next);
    assert!(dirty.contains(P::OsuBeatmapTimeLive));
    assert!(dirty.contains(P::PlayProgress));
    assert!(!dirty.contains(P::OsuKeysAll));
    assert!(!dirty.contains(P::OsuKeysOverlay));
    assert!(!dirty.contains(P::OsuPlayHitErrors));
    assert!(!dirty.contains(P::OsuPlayCatcher));
    assert!(!dirty.contains(P::OsuTourney));
    assert!(!dirty.contains(P::OsuSessionFocused));
}

#[test]
fn float_sign_bit_result_catcher_and_session_flags_mark_exact_targets() {
    let initial = o5_tests::sample();

    // Negative zero vs positive zero must be detected for DiffSink bitwise parity.
    let mut neg_zero = initial.clone();
    Arc::make_mut(&mut neg_zero.regular).gameplay.accuracy = -0.0;
    let mut pos_zero = initial.clone();
    Arc::make_mut(&mut pos_zero.regular).gameplay.accuracy = 0.0;
    let dirty = Dirty::between(Some(&pos_zero), &neg_zero);
    assert!(dirty.contains(P::OsuPlayAccuracyPercent));
    assert!(dirty.contains(P::PlayAccuracy));
    assert!(!dirty.contains(P::OsuPlayScore));

    // Result screen changes mark OsuResult and dependent cross-lane pointers.
    let mut res_next = initial.clone();
    Arc::make_mut(&mut res_next.regular).result_screen.pp = 512.25;
    let dirty = Dirty::between(Some(&initial), &res_next);
    assert!(dirty.contains(P::OsuResult));
    assert!(!dirty.contains(P::OsuPlayScore));

    // Catcher change marks only OsuPlayCatcher.
    let mut catcher_next = initial.clone();
    Arc::make_mut(&mut catcher_next.precise).catcher = Some(Catcher {
        x: 10.0,
        dashing: false,
    });
    let dirty = Dirty::between(Some(&initial), &catcher_next);
    assert!(dirty.contains(P::OsuPlayCatcher));
    assert!(!dirty.contains(P::OsuBeatmapTimeLive));
    assert!(!dirty.contains(P::OsuPlayHitErrors));

    // Explicit session/tournament flags mark only their respective targets.
    let dirty = Dirty::between_with_session(Some(&initial), &initial, true, false);
    assert!(dirty.contains(P::OsuSessionFocused));
    assert!(!dirty.contains(P::OsuTourney));

    let dirty = Dirty::between_with_session(Some(&initial), &initial, false, true);
    assert!(dirty.contains(P::OsuTourney));
    assert!(dirty.contains(P::OsuTourneyAvailability));
    assert!(!dirty.contains(P::OsuSessionFocused));

    // Distinct Arc instances with equal empty StrainGraphs do not trigger graph encoding.
    let mut same_graph = initial.clone();
    Arc::make_mut(&mut same_graph.regular).beatmap.graph =
        Arc::new((*initial.regular.beatmap.graph).clone());
    let dirty = Dirty::between(Some(&initial), &same_graph);
    assert!(!dirty.contains(P::OsuPerformanceGraph));

    let mut diff_graph = initial.clone();
    Arc::make_mut(&mut Arc::make_mut(&mut diff_graph.regular).beatmap.graph)
        .primary
        .push(1.0);
    let dirty = Dirty::between(Some(&initial), &diff_graph);
    assert!(dirty.contains(P::OsuPerformanceGraph));
}

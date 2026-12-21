use super::epochs::native_mania_map;
use super::*;
use md5::Digest as _;
use vosu_osu_model::memory::{StableReplayFrame, StableReplayFrameBatch};
use vosu_proptest::bounded;
#[test]
fn stale_mania_metadata_never_withholds_judgement_values_past_match_wait() {
    // A map change whose parse has not caught up yet (or never will) leaves
    // `stable_mania_metadata` Pending for as long as the mismatch persists. Judgement
    // delivery must never wait on that metadata: only the press/release/column
    // classification may, and only up to its own short match wait.
    let (checksum_a, parsed_a) = native_mania_map("A");
    let target_b = "stable-memory-checksum-stall";
    let mut bundle = StateBundle::new(ClientType::Stable, 47, Arc::new(EchoCalculation));
    bundle.global.status = GameState::Play.value() as i64;
    bundle.global.play_time = 250.0;
    bundle.menu.checksum = Some(target_b.into());
    bundle.beatmap.checksum = Some(checksum_a.clone());
    bundle.beatmap.source_key = Some(checksum_a);
    bundle.beatmap.parsed = Some(parsed_a);

    let global = || {
        Ok(ReadStatus::Ready(GlobalPrecise {
            status: GameState::Play.value() as i64,
            time: 250.0,
        }))
    };
    let first = RawPreciseSnapshotBuilder::new(
        PreciseCaptureContext::new(
            ClientType::Stable,
            47,
            0,
            3,
            default_calculated_mods(),
            0,
            0,
        ),
        1,
        global(),
    )
    .hit_errors(Ok(ReadStatus::Ready(HitErrors {
        index: 1,
        list_len: 1,
        errors: HitErrorArray {
            all: vec![-10.0],
            press: vec![-10.0],
            release: Vec::new(),
            key: None,
            offsets: Vec::new(),
        },
        release_corrections: Vec::new(),
        stable_replay_frames: Some(StableReplayFrameBatch {
            start_index: 0,
            index: 1,
            frames: Arc::new(
                vec![StableReplayFrame {
                    time: 200,
                    x: 2.0,
                    buttons: 0,
                    buttons_raw: 0,
                    y: 0.0,
                }]
                .into(),
            ),
        }),
    })))
    .publish();
    let unchanged = || {
        RawPreciseSnapshotBuilder::new(
            PreciseCaptureContext::new(
                ClientType::Stable,
                47,
                0,
                3,
                default_calculated_mods(),
                1,
                1,
            ),
            1,
            global(),
        )
        .hit_errors(Ok(ReadStatus::Ready(HitErrors {
            index: 1,
            list_len: 1,
            errors: HitErrorArray::default(),
            release_corrections: Vec::new(),
            stable_replay_frames: Some(StableReplayFrameBatch {
                start_index: 1,
                index: 1,
                frames: Default::default(),
            }),
        })))
        .publish()
    };

    let start = Instant::now();
    bundle.apply_precise_inner_at(&first, start);
    assert_eq!(bundle.gameplay.hit_errors.all, [-10.0]);
    assert!(bundle.gameplay.hit_errors.press.is_empty());

    // The mismatch never resolves (no map-change calculation ever lands), yet the value
    // must publish once its own (roughly one second) match wait elapses -- far short of
    // the whole two-second metadata deadline.
    bundle.apply_precise_inner_at(&unchanged(), start + Duration::from_millis(999));
    assert!(bundle.gameplay.hit_errors.press.is_empty());

    bundle.apply_precise_inner_at(&unchanged(), start + Duration::from_secs(1));
    assert_eq!(bundle.gameplay.hit_errors.press, [-10.0]);
    assert!(bundle.gameplay.hit_errors.release.is_empty());
}

/// Reproduces an osu!stable map load against the real `LiveStateCalculationBackend`:
/// the first regular tick sees the selected beatmap's folder as the sentinel "."
/// (`BeatmapReadiness::RetainTheme`) with nothing previously parsed to retain, so the
/// calculation settles nothing (`CalculationApplyOutcome::MatchedEmpty`); a precise tick
/// can land in that exact gap before the real folder arrives and the map actually
/// parses. `previous_state_key` must not advance on that empty match, or the next
/// precise tick's `stable_mania_metadata` fallback falsely reports `Unavailable` and
/// `observe_metadata`'s sticky guard then never reconsiders it for the rest of the
/// play, silently losing press/release/column classification even once the real parse
/// lands a tick later.
#[tokio::test]
async fn real_calculation_backend_resolves_mania_metadata_despite_a_retain_theme_tick() {
    const CHART: &str = "osu file format v14

[General]
Mode: 3

[Metadata]
Title:Retain theme
Artist:vosu
Creator:vosu
Version:4K

[Difficulty]
HPDrainRate:7
CircleSize:4
OverallDifficulty:9

[TimingPoints]
0,333.33,4,2,0,50,1,0

[HitObjects]
192,192,1000,1,0,0:0:0:0:
448,192,1333,1,0,0:0:0:0:
64,192,1666,128,0,2000:0:0:0:0:
";
    let set_folder = "1 vosu - Retain theme";
    let filename = "vosu - Retain theme (vosu) [4K].osu";
    let game = tempfile::tempdir().unwrap();
    let songs_folder = game.path().join("Songs");
    std::fs::create_dir_all(songs_folder.join(set_folder)).unwrap();
    std::fs::write(songs_folder.join(set_folder).join(filename), CHART).unwrap();
    let checksum = md5::Md5::digest(CHART)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();

    let mut bundle = StateBundle::new(
        ClientType::Stable,
        90,
        Arc::new(crate::state_backend::LiveStateCalculationBackend::new()),
    );
    bundle.global.game_folder = game.path().to_str().unwrap().into();
    bundle.global.songs_folder = songs_folder.to_str().unwrap().into();

    let empty_precise = |sequence| {
        RawPreciseSnapshotBuilder::new(
            PreciseCaptureContext::new(
                ClientType::Stable,
                90,
                0,
                3,
                default_calculated_mods(),
                0,
                0,
            ),
            sequence,
            Ok(ReadStatus::Ready(GlobalPrecise {
                status: GameState::Play.value() as i64,
                time: 250.0,
            })),
        )
        .hit_errors(Ok(ReadStatus::Ready(HitErrors {
            index: 0,
            list_len: 0,
            errors: HitErrorArray::default(),
            release_corrections: Vec::new(),
            stable_replay_frames: Some(StableReplayFrameBatch {
                start_index: 0,
                index: 0,
                frames: Default::default(),
            }),
        })))
        .publish()
    };

    // Tick 1: folder reported as "." (RetainTheme), nothing previously parsed.
    let mut dummy_menu = menu(&checksum);
    dummy_menu.gamemode = 3;
    dummy_menu.filename = filename.into();
    dummy_menu.folder = ".".into();
    let first = RawRegularSnapshotBuilder::new(
        RegularCaptureContext::new(ClientType::Stable, 90, 0, 1),
        Ok(ReadStatus::Ready(raw_global(GameState::Play, 250))),
    )
    .menu(Ok(ReadStatus::Ready(RawMenu::Full(dummy_menu))))
    .gameplay(Ok(ReadStatus::Ready(score(3, 0))))
    .publish();
    bounded!(bundle.apply_regular(first)).expect("tick 1 (RetainTheme, no previous parse)");
    assert!(
        bundle.beatmap.checksum.is_none(),
        "nothing was actually parsed on the RetainTheme tick"
    );
    assert_eq!(
        bundle.previous_state_key, "",
        "a MatchedEmpty calculation must not mark this checksum:mode:mods as settled"
    );

    // A precise tick lands in the gap before the real folder is reported.
    bundle.apply_precise_inner(&empty_precise(1));

    // Tick 2: the real folder/filename land and the map actually parses.
    let mut real_menu = menu(&checksum);
    real_menu.gamemode = 3;
    real_menu.filename = filename.into();
    real_menu.folder = set_folder.into();
    let second = RawRegularSnapshotBuilder::new(
        RegularCaptureContext::new(ClientType::Stable, 90, 0, 2),
        Ok(ReadStatus::Ready(raw_global(GameState::Play, 251))),
    )
    .menu(Ok(ReadStatus::Ready(RawMenu::Full(real_menu))))
    .gameplay(Ok(ReadStatus::Ready(score(3, 0))))
    .publish();
    bounded!(bundle.apply_regular(second)).expect("tick 2 (real folder present)");
    assert!(
        bundle.beatmap.parsed.is_some(),
        "the real beatmap must be parsed once its folder is readable"
    );

    let events = bundle
        .beatmap
        .parsed
        .as_ref()
        .unwrap()
        .mania_judgement_events(false)
        .expect("a native mania map must report judgement events");
    let first_event = events[0];
    assert_eq!(first_event.kind, ManiaJudgementKind::Press);

    // A hit 5ms early on the real first object, on its real lane.
    let error = -5.0;
    let transition_time = first_event.target + error as i64;
    let frames = vec![
        StableReplayFrame {
            time: transition_time - 100,
            x: 0.0,
            buttons: 0,
            buttons_raw: 0,
            y: 0.0,
        },
        StableReplayFrame {
            time: transition_time,
            x: (1 << first_event.lane) as f32,
            buttons: 0,
            buttons_raw: 0,
            y: 0.0,
        },
    ];
    let precise = RawPreciseSnapshotBuilder::new(
        PreciseCaptureContext::new(
            ClientType::Stable,
            90,
            0,
            3,
            default_calculated_mods(),
            0,
            0,
        ),
        2,
        Ok(ReadStatus::Ready(GlobalPrecise {
            status: GameState::Play.value() as i64,
            time: 251.0,
        })),
    )
    .hit_errors(Ok(ReadStatus::Ready(HitErrors {
        index: 1,
        list_len: 1,
        errors: HitErrorArray {
            all: vec![error],
            press: vec![error],
            release: Vec::new(),
            key: Some(Default::default()),
            offsets: Vec::new(),
        },
        release_corrections: Vec::new(),
        stable_replay_frames: Some(StableReplayFrameBatch {
            start_index: 0,
            index: 2,
            frames: Arc::new(frames.into()),
        }),
    })))
    .publish();
    bundle.apply_precise_inner(&precise);

    assert_eq!(
        bundle.gameplay.hit_errors.press,
        [error],
        "metadata must resolve to Ready, not latch Unavailable from the earlier gap tick"
    );
    assert!(bundle.gameplay.hit_errors.release.is_empty());
    let key = bundle.gameplay.hit_errors.key.as_ref().unwrap();
    assert_eq!(
        key.press_columns,
        [Some(first_event.lane as usize)],
        "a real column assignment proves genuine Ready classification, not the Unavailable fallback"
    );
}

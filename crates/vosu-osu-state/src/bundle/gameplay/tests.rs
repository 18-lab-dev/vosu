use super::*;
use vosu_osu_model::memory::StableReplayFrame;

#[test]
fn stable_mania_errors_wait_for_replay_transitions_and_partition_release_judgements() {
    let events = vec![
        ManiaJudgementEvent {
            target: 100,
            lane: 0,
            object_index: 0,
            kind: ManiaJudgementKind::Press,
        },
        ManiaJudgementEvent {
            target: 200,
            lane: 1,
            object_index: 1,
            kind: ManiaJudgementKind::Press,
        },
        ManiaJudgementEvent {
            target: 400,
            lane: 1,
            object_index: 1,
            kind: ManiaJudgementKind::Release,
        },
        ManiaJudgementEvent {
            target: 250,
            lane: 2,
            object_index: 2,
            kind: ManiaJudgementKind::Press,
        },
    ];
    let frames = vec![
        StableReplayFrame {
            time: -12_345,
            x: 256.0,
            buttons: 0,
            buttons_raw: 0,
            y: -500.0,
        },
        StableReplayFrame {
            time: 103,
            x: 1.0,
            buttons: 0,
            buttons_raw: 0,
            y: 0.0,
        },
        StableReplayFrame {
            time: 110,
            x: 0.0,
            buttons: 0,
            buttons_raw: 0,
            y: 0.0,
        },
        StableReplayFrame {
            time: 190,
            x: 2.0,
            buttons: 0,
            buttons_raw: 0,
            y: 0.0,
        },
        StableReplayFrame {
            time: 350,
            x: 0.0,
            buttons: 0,
            buttons_raw: 0,
            y: 0.0,
        },
    ];
    let mut state = StableManiaHitErrorState::default();
    let now = Instant::now();

    let first = state.partition(
        &[3.0, -10.0, -50.0],
        &StableReplayFrameBatch {
            start_index: 0,
            index: 4,
            frames: std::sync::Arc::new(frames[..4].to_vec().into()),
        },
        Some("map"),
        0,
        Some(StableManiaMetadata::Pending),
        now,
    );
    assert_eq!(first, (Vec::new(), Vec::new()));

    let second = state.partition(
        &[],
        &StableReplayFrameBatch {
            start_index: 0,
            index: 5,
            frames: std::sync::Arc::new(frames.into()),
        },
        Some("map"),
        0,
        Some(StableManiaMetadata::Ready(events)),
        now + STABLE_MANIA_METADATA_MAX_WAIT,
    );
    assert_eq!(second, (vec![3.0, -10.0], vec![-50.0]));
}

#[test]
fn pending_metadata_falls_back_after_target_local_failure_limit() {
    let mut state = StableManiaHitErrorState::default();
    let now = Instant::now();
    let batch = StableReplayFrameBatch {
        start_index: 0,
        index: 0,
        frames: Default::default(),
    };

    assert_eq!(
        state.partition(
            &[4.0],
            &batch,
            Some("map"),
            100,
            Some(StableManiaMetadata::Pending),
            now,
        ),
        (Vec::new(), Vec::new())
    );
    for failures in 101..=110 {
        assert_eq!(
            state.partition(
                &[],
                &batch,
                Some("map"),
                failures,
                Some(StableManiaMetadata::Pending),
                now,
            ),
            (Vec::new(), Vec::new())
        );
    }
    assert_eq!(
        state.partition(
            &[],
            &batch,
            Some("map"),
            111,
            Some(StableManiaMetadata::Pending),
            now,
        ),
        (vec![4.0], Vec::new())
    );
}

#[test]
fn pending_metadata_values_publish_within_match_wait_before_metadata_deadline() {
    let mut state = StableManiaHitErrorState::default();
    let now = Instant::now();
    let batch = StableReplayFrameBatch {
        start_index: 0,
        index: 0,
        frames: Default::default(),
    };

    assert_eq!(
        state.partition(
            &[5.0],
            &batch,
            Some("map"),
            0,
            Some(StableManiaMetadata::Pending),
            now,
        ),
        (Vec::new(), Vec::new())
    );
    assert_eq!(
        state.partition(
            &[],
            &batch,
            Some("map"),
            0,
            Some(StableManiaMetadata::Pending),
            now + STABLE_MANIA_MATCH_MAX_WAIT - Duration::from_millis(1),
        ),
        (Vec::new(), Vec::new())
    );
    // Delivery never waits on metadata: the value publishes unclassified once its own
    // (much shorter) match wait elapses, well before the metadata deadline, and while
    // classification is still pending.
    assert_eq!(
        state.partition(
            &[],
            &batch,
            Some("map"),
            0,
            Some(StableManiaMetadata::Pending),
            now + STABLE_MANIA_MATCH_MAX_WAIT,
        ),
        (vec![5.0], Vec::new())
    );
    // A value enqueued now is still fresh: it is not yet due, proving classification is
    // still genuinely awaited rather than permanently abandoned.
    assert_eq!(
        state.partition(
            &[7.0],
            &batch,
            Some("map"),
            0,
            None,
            now + STABLE_MANIA_MATCH_MAX_WAIT,
        ),
        (Vec::new(), Vec::new())
    );
    assert_eq!(
        state.partition(
            &[],
            &batch,
            Some("map"),
            0,
            Some(StableManiaMetadata::Pending),
            now + STABLE_MANIA_METADATA_MAX_WAIT,
        ),
        (vec![7.0], Vec::new())
    );
    // Past the metadata deadline the target is Unavailable, so a fresh value publishes
    // immediately with no per-item wait at all.
    assert_eq!(
        state.partition(
            &[6.0],
            &batch,
            Some("map"),
            0,
            None,
            now + STABLE_MANIA_METADATA_MAX_WAIT,
        ),
        (vec![6.0], Vec::new())
    );
}

#[test]
fn provisional_target_rebind_preserves_pending_errors_and_replay_stream() {
    let events = vec![
        ManiaJudgementEvent {
            target: 200,
            lane: 1,
            object_index: 0,
            kind: ManiaJudgementKind::Press,
        },
        ManiaJudgementEvent {
            target: 400,
            lane: 1,
            object_index: 0,
            kind: ManiaJudgementKind::Release,
        },
    ];
    let frames = vec![
        StableReplayFrame {
            time: 200,
            x: 2.0,
            buttons: 0,
            buttons_raw: 0,
            y: 0.0,
        },
        StableReplayFrame {
            time: 390,
            x: 0.0,
            buttons: 0,
            buttons_raw: 0,
            y: 0.0,
        },
    ];
    for provisional_target in [None, Some("old-map")] {
        let mut state = StableManiaHitErrorState::default();
        let now = Instant::now();
        assert_eq!(
            state.partition(
                &[-10.0],
                &StableReplayFrameBatch {
                    start_index: 0,
                    index: 2,
                    frames: std::sync::Arc::new(frames.clone().into()),
                },
                provisional_target,
                5,
                Some(StableManiaMetadata::Pending),
                now,
            ),
            (Vec::new(), Vec::new())
        );
        assert_eq!(
            state.partition(
                &[],
                &StableReplayFrameBatch {
                    start_index: 2,
                    index: 2,
                    frames: Default::default(),
                },
                Some("current-map"),
                0,
                Some(StableManiaMetadata::Ready(events.clone())),
                now,
            ),
            (Vec::new(), vec![-10.0])
        );
    }
}

fn hold(lane: u8, object_index: usize, start: i64, end: i64) -> [ManiaJudgementEvent; 2] {
    [
        ManiaJudgementEvent {
            target: start,
            lane,
            object_index,
            kind: ManiaJudgementKind::Press,
        },
        ManiaJudgementEvent {
            target: end,
            lane,
            object_index,
            kind: ManiaJudgementKind::Release,
        },
    ]
}

fn frames(keys: &[(i64, u32)]) -> StableReplayFrameBatch {
    StableReplayFrameBatch {
        start_index: 0,
        index: keys.len() as i64,
        frames: std::sync::Arc::new(
            keys.iter()
                .map(|&(time, keys)| StableReplayFrame {
                    time,
                    x: keys as f32,
                    buttons: 0,
                    buttons_raw: 0,
                    y: 0.0,
                })
                .collect::<Vec<_>>()
                .into(),
        ),
    }
}

/// Recorded from a live osu!stable chord of four holds released early: lanes 2 and 0
/// release in separate frames at the same millisecond, and stable appends the lane-2
/// tail (a later object) first. The previous object-order check withheld every error
/// after it for the rest of the play.
#[test]
fn stable_same_millisecond_releases_classify_in_input_order() {
    let events = [
        hold(0, 0, 22_560, 22_960),
        hold(1, 1, 22_560, 23_060),
        hold(2, 2, 22_560, 23_260),
        hold(3, 3, 22_560, 22_860),
    ]
    .concat();
    let batch = frames(&[
        (22_505, 2),
        (22_506, 3),
        (22_515, 7),
        (22_516, 15),
        (22_528, 13),
        (22_536, 9),
        (22_536, 8),
        (22_539, 0),
    ]);
    let mut state = StableManiaHitErrorState {
        key: Some(Default::default()),
        ..Default::default()
    };
    assert_eq!(
        state.partition(
            &[-55.0, -54.0, -45.0, -44.0, -532.0, -724.0, -424.0, -321.0],
            &batch,
            Some("map"),
            0,
            Some(StableManiaMetadata::Ready(events)),
            Instant::now(),
        ),
        (
            vec![-55.0, -54.0, -45.0, -44.0],
            vec![-532.0, -724.0, -424.0, -321.0]
        )
    );
    let key = state.key.unwrap();
    assert_eq!(
        key.press,
        [vec![-54.0], vec![-55.0], vec![-45.0], vec![-44.0]]
    );
    assert_eq!(
        key.release,
        [vec![-424.0], vec![-532.0], vec![-724.0], vec![-321.0]]
    );
}

#[test]
fn stable_key_errors_preserve_mirrored_displayed_lanes() {
    let mut state = StableManiaHitErrorState {
        key: Some(Default::default()),
        ..Default::default()
    };
    let events = hold(3, 0, 1_000, 1_400).to_vec();
    assert_eq!(
        state.partition(
            &[-5.0, 3.0],
            &frames(&[(995, 8), (1403, 0)]),
            Some("mirror"),
            0,
            Some(StableManiaMetadata::Ready(events)),
            Instant::now(),
        ),
        (vec![-5.0], vec![3.0])
    );
    let key = state.key.unwrap();
    assert_eq!(key.press, [vec![], vec![], vec![], vec![-5.0]]);
    assert_eq!(key.release, [vec![], vec![], vec![], vec![3.0]]);
}

#[test]
fn unexplained_stable_error_is_published_as_press_without_withholding_later_errors() {
    let events = hold(0, 0, 1_000, 1_400).to_vec();
    let now = Instant::now();
    let mut state = StableManiaHitErrorState::default();
    // 77 matches no transition; -5 is the hold's press at 995.
    assert_eq!(
        state.partition(
            &[77.0, -5.0],
            &frames(&[(995, 1)]),
            Some("map"),
            0,
            Some(StableManiaMetadata::Ready(events.clone())),
            now,
        ),
        (Vec::new(), Vec::new())
    );
    // The replay stream passing the grace window settles the unexplained error.
    let mut advanced = frames(&[(995, 1), (1_244, 1), (1_245, 1)]);
    advanced.start_index = 0;
    assert_eq!(
        state.partition(&[], &advanced, Some("map"), 0, None, now),
        (vec![77.0, -5.0], Vec::new())
    );

    // Without replay progress (for example while paused), wall time settles it instead.
    let mut paused = StableManiaHitErrorState::default();
    let batch = frames(&[(995, 1)]);
    assert_eq!(
        paused.partition(
            &[77.0, -5.0],
            &batch,
            Some("map"),
            0,
            Some(StableManiaMetadata::Ready(events)),
            now,
        ),
        (Vec::new(), Vec::new())
    );
    let unchanged = StableReplayFrameBatch {
        start_index: 1,
        index: 1,
        frames: Default::default(),
    };
    assert_eq!(
        paused.partition(
            &[],
            &unchanged,
            Some("map"),
            0,
            None,
            now + STABLE_MANIA_MATCH_MAX_WAIT - Duration::from_millis(1),
        ),
        (Vec::new(), Vec::new())
    );
    assert_eq!(
        paused.partition(
            &[],
            &unchanged,
            Some("map"),
            0,
            None,
            now + STABLE_MANIA_MATCH_MAX_WAIT,
        ),
        (vec![77.0, -5.0], Vec::new())
    );
}

#[test]
fn errors_before_a_frame_gap_cannot_claim_later_value_equal_transitions() {
    let mut events = hold(0, 0, 1_000, 1_400).to_vec();
    events.extend(hold(1, 1, 5_000, 5_400));
    let window = |keys: &[(i64, u32)]| {
        let mut batch = frames(keys);
        batch.start_index = 50;
        batch.index = 50 + keys.len() as i64;
        batch
    };
    let now = Instant::now();
    let mut state = StableManiaHitErrorState::default();
    let mut key = vosu_osu_model::states::KeyHitErrors::default();
    let mut press = Vec::new();
    let mut release = Vec::new();
    // Attached after frames 0..50 (hold 0) were evicted. The list already holds that
    // hold's release error, +5 ms, which equals hold 1's later release error.
    for (first, list_len, keys, values, at) in [
        (0, 1, &[(4_000, 0), (4_500, 0)][..], &[5.0][..], now),
        (
            1,
            3,
            &[(4_000, 0), (4_500, 0), (4_998, 2), (5_405, 0)][..],
            &[-2.0, 5.0][..],
            now,
        ),
        (
            3,
            3,
            &[(4_000, 0), (4_500, 0), (4_998, 2), (5_405, 0)][..],
            &[][..],
            now + STABLE_MANIA_MATCH_MAX_WAIT,
        ),
    ] {
        state.observe_list(first, list_len);
        state.key = Some(Default::default());
        let (p, r) = state.partition(
            values,
            &window(keys),
            Some("map"),
            0,
            Some(StableManiaMetadata::Ready(events.clone())),
            at,
        );
        press.extend(p);
        release.extend(r);
        key.extend(&state.key.take().unwrap());
    }
    // The historical error is a column-less press; hold 1 keeps its own press and release.
    assert_eq!((press, release), (vec![5.0, -2.0], vec![5.0]));
    assert_eq!(key.press_columns, [None, Some(1)]);
    assert_eq!(key.press, [vec![], vec![-2.0]]);
    assert_eq!(key.release, [vec![], vec![5.0]]);
}

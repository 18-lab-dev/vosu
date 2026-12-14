use super::epochs::native_mania_map;
use super::*;
use vosu_osu_model::memory::{StableReplayFrame, StableReplayFrameBatch};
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

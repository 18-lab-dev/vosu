use super::*;
use vosu_osu_model::memory::{BeatmapResources, CurrentSkin};
use vosu_proptest::bounded;
use vosu_proptest::wait::JoinBounded;

fn selection(checksum: &str) -> MenuFull {
    let mut full = menu(checksum);
    full.resources = Some(Arc::new(BeatmapResources {
        files: [
            ("map.osu", "chart-hash"),
            ("audio.mp3", "audio-hash"),
            ("bg.jpg", "image-hash"),
        ]
        .into_iter()
        .map(|(name, hash)| (name.into(), hash.into()))
        .collect(),
        audio_name: "audio.mp3".into(),
        background_name: "bg.jpg".into(),
    }));
    full
}

#[test]
fn cold_facts_share_indexes_and_checksum_ticks_preserve_generation() {
    let mut bundle = StateBundle::new(ClientType::Lazer, 312, Arc::new(EchoCalculation));
    let full = selection("map-a");
    bundle
        .menu
        .apply(&RawMenu::Full(full.clone()), false, Instant::now());
    let captured = bundle.materialize_current().cold_resource_facts();
    assert!(Arc::ptr_eq(
        captured.set.as_ref().unwrap(),
        full.resources.as_ref().unwrap()
    ));
    assert_eq!(captured.set.as_ref().unwrap().files.len(), 3);
    assert_eq!(captured.set.as_ref().unwrap().files["bg.jpg"], "image-hash");
    bundle.menu.apply(
        &RawMenu::Checksum(vosu_osu_model::memory::MenuChecksum {
            gamemode: 2,
            ranked_status: 4.0,
        }),
        false,
        Instant::now(),
    );
    let current = bundle.materialize_current();
    assert!(captured.is_current(&current));
    assert!(Arc::ptr_eq(
        captured.set.as_ref().unwrap(),
        current.regular.menu.resources.as_ref().unwrap()
    ));
    let wire = serde_json::to_value(&full).unwrap();
    assert!(wire.get("resources").is_none());
    assert!(!wire.to_string().contains("chart-hash"));
}

#[tokio::test]
async fn empty_lazer_selection_drops_old_map_and_does_not_schedule_a_parse() {
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut bundle = StateBundle::new(
        ClientType::Lazer,
        37,
        Arc::new(RecordingCalculation {
            requests: Arc::clone(&requests),
        }),
    );
    let publish = |sequence, selection| {
        let builder = RawRegularSnapshotBuilder::new(
            RegularCaptureContext::new(ClientType::Lazer, 37, 0, sequence),
            Ok(ReadStatus::Ready(raw_global(GameState::Menu, 0))),
        );
        let builder = if sequence == 1 {
            builder.mp3_length(Ok(ReadStatus::Ready(12_000.0)))
        } else {
            builder
        };
        builder
            .menu(Ok(ReadStatus::Ready(RawMenu::Full(selection))))
            .publish()
    };
    let selected = bounded!(bundle.apply_regular(publish(1, menu("map"))))
        .expect("selected map")
        .publication;
    assert_eq!(selected.regular.beatmap.full_pp, 1.0);

    for sequence in [2, 3] {
        let empty = bounded!(bundle.apply_regular(publish(
            sequence,
            MenuFull {
                gamemode: 3,
                ..MenuFull::default()
            },
        )))
        .expect("no map is a publishable selection")
        .publication;
        assert_eq!(empty.regular.menu.gamemode, Some(3));
        assert_eq!(empty.regular.menu.checksum, None);
        assert_eq!(empty.regular.menu.filename, None);
        assert_eq!(empty.regular.menu.title, None);
        assert_eq!(empty.regular.menu.mp3_length, None);
        assert_eq!(empty.regular.beatmap.checksum, None);
        assert_eq!(empty.regular.beatmap.full_pp, 0.0);
    }
    assert_eq!(requests.lock().unwrap().len(), 1);
    assert!(bundle.capture_plan().previous_checksum.is_empty());

    let reselected = bounded!(bundle.apply_regular(publish(4, menu("map"))))
        .expect("reselected map")
        .publication;
    assert_eq!(reselected.regular.beatmap.full_pp, 1.0);
    assert_eq!(requests.lock().unwrap().len(), 2);
}

#[test]
fn late_map_a_worker_cannot_replace_b_or_a_new_selection_of_a() {
    let mut bundle = StateBundle::new(ClientType::Lazer, 313, Arc::new(EchoCalculation));
    bundle
        .menu
        .apply(&RawMenu::Full(selection("map-a")), false, Instant::now());
    let facts = bundle.materialize_current().cold_resource_facts();
    let (release, wait) = std::sync::mpsc::sync_channel(1);
    let (completed, result) = std::sync::mpsc::sync_channel(1);
    let worker = std::thread::spawn(move || {
        wait.recv_timeout(Duration::from_secs(10)).unwrap();
        completed.send(facts).unwrap();
    });
    bundle
        .menu
        .apply(&RawMenu::Full(selection("map-b")), false, Instant::now());
    release.send(()).unwrap();
    let old = result.recv_timeout(Duration::from_secs(10)).unwrap();
    worker.join_bounded().unwrap();
    assert!(!old.is_current(&bundle.materialize_current()));
    bundle
        .menu
        .apply(&RawMenu::Full(selection("map-a")), false, Instant::now());
    assert!(!old.is_current(&bundle.materialize_current()));
    let current = bundle.materialize_current().cold_resource_facts();
    assert!(current.is_current(&bundle.materialize_current()));
}

#[test]
fn cold_results_are_invalidated_by_root_skin_reset_and_instance_changes() {
    let mut bundle = StateBundle::new(ClientType::Stable, 314, Arc::new(EchoCalculation));
    bundle
        .menu
        .apply(&RawMenu::Full(menu("stable-map")), false, Instant::now());
    bundle.global.game_folder = "/client/install".into();
    bundle.global.songs_folder = "/client/Songs".into();
    bundle.global.memory_songs_folder = "Z:\\custom-songs".into();
    bundle.global.skin_folder = "chosen-skin".into();
    let facts = bundle.materialize_current().cold_resource_facts();
    assert_eq!(facts.memory_songs_folder, "Z:\\custom-songs");
    assert!(facts.set.is_none());
    for field in 0..4 {
        let mut snapshot = (*bundle.materialize_current()).clone();
        let global = &mut Arc::make_mut(&mut snapshot.regular).global;
        match field {
            0 => global.game_folder.push_str("-new"),
            1 => global.songs_folder.push_str("-new"),
            2 => global.memory_songs_folder.push_str("-new"),
            _ => global.skin_folder.push_str("-new"),
        }
        assert!(!facts.is_current(&snapshot));
    }
    for field in 0..5 {
        let mut snapshot = (*bundle.materialize_current()).clone();
        let menu = &mut Arc::make_mut(&mut snapshot.regular).menu;
        match field {
            0 => menu.checksum = Some("new-checksum".into()),
            1 => menu.folder = Some("new-set".into()),
            2 => menu.filename = Some("new-chart.osu".into()),
            3 => menu.audio_filename = Some("new-audio.mp3".into()),
            _ => menu.background_filename = Some("parsed-background.jpg".into()),
        }
        assert!(!facts.is_current(&snapshot));
    }
    bundle.global.current_skin = Some(Arc::new(CurrentSkin {
        name: "imported".into(),
        builtin: None,
        base: None,
        files: [("cursor.png".into(), "skin-hash".into())]
            .into_iter()
            .collect(),
    }));
    let snapshot = bundle.materialize_current();
    assert!(!facts.is_current(&snapshot));
    let skin_facts = snapshot.cold_resource_facts();
    assert!(Arc::ptr_eq(
        skin_facts.skin.as_ref().unwrap(),
        snapshot.regular.global.current_skin.as_ref().unwrap()
    ));
    let mut reset = (*snapshot).clone();
    reset.reset_epoch += 1;
    assert!(!skin_facts.is_current(&reset));
    let mut replacement = (*snapshot).clone();
    replacement.generation += 1;
    assert!(!skin_facts.is_current(&replacement));
}

/// A native lazer process's instance root is its working directory (often
/// the home folder); its game folder is the data folder holding
/// `client.realm`, the parent of the `files` store it reports.
#[tokio::test]
async fn lazer_game_folder_is_the_reported_data_folder_not_the_instance_root() {
    let mut bundle = StateBundle::new_with_root(
        ClientType::Lazer,
        31,
        "/home/user",
        Arc::new(EchoCalculation),
    );
    let gated = RawRegularSnapshotBuilder::new(
        RegularCaptureContext::new(ClientType::Lazer, 31, 0, 1),
        Ok(ReadStatus::NotReady),
    )
    .publish();
    bounded!(bundle.apply_regular(gated)).expect("lazer global gate");
    assert_eq!(bundle.global.game_folder, "");

    let data = Path::new("/data").join("osu");
    let mut global = raw_global(GameState::SelectPlay, 0);
    global.memory_songs_folder = data.join("files").to_string_lossy().into_owned();
    let regular = RawRegularSnapshotBuilder::new(
        RegularCaptureContext::new(ClientType::Lazer, 31, 0, 2),
        Ok(ReadStatus::Ready(global)),
    )
    .publish();
    let committed = bounded!(bundle.apply_regular(regular)).expect("lazer global");
    let published = &committed.publication.regular.global;
    assert_eq!(Path::new(&published.game_folder), data);
    assert_eq!(Path::new(&published.songs_folder), data.join("files"));
}

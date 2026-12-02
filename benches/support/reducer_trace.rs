use std::{
    fmt::Write as _,
    io::Write as _,
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::opt_corpus::Corpus;
use vosu_osu_model::{
    default_calculated_mods, empty_statistics,
    enums::{ClientType, GameState},
    memory::{
        Global, GlobalPrecise, HitErrors, Menu, MenuFull, ResultScreen, Score, StableReplayFrame,
        StableReplayFrameBatch,
    },
    states::{CalculateMods, HitErrorArray, KeyOverlayButton, Mod},
};
use vosu_osu_reader::memory::snapshot::{
    InstanceEpoch, PreciseCaptureContext, RawPreciseSnapshot, RawPreciseSnapshotBuilder,
    RawRegularSnapshot, RawRegularSnapshotBuilder, RegularCaptureContext,
};
use vosu_osu_state::{
    CalculationInput, CalculationPhase, ReadContext, StateBundle, StateBundleSnapshot,
    StateCalculationKey, StateCalculationRequest, StateCalculationResult,
    state_backend::LiveStateCalculationBackend,
};
use vosu_plugin_api::memory::{MemoryRead, ReadStatus};

pub const GENERATION: u64 = 19;
const GAMEPLAY_START: i64 = 1_200;
const MAP_OBJECTS: usize = 96;
pub const SOURCES: [ClientType; 2] = [ClientType::Stable, ClientType::Lazer];

#[derive(Debug, Clone, Copy)]
pub enum Case {
    Regular,
    Precise,
    MapSwitch,
}

pub const CASES: [(&str, Case); 3] = [
    ("regular_gameplay", Case::Regular),
    ("precise_gameplay", Case::Precise),
    ("menu_result_map_switch", Case::MapSwitch),
];

impl Case {
    pub const fn index(self) -> usize {
        match self {
            Self::Regular => 0,
            Self::Precise => 1,
            Self::MapSwitch => 2,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Seed {
    pub offset: i64,
    pub ticks: i64,
    interval: i64,
    errors_per_tick: i64,
    pub backend_source: ClientType,
}

impl Seed {
    pub fn new(corpus: Corpus) -> Self {
        match corpus {
            Corpus::Primary => Self {
                offset: 41,
                ticks: 24,
                interval: 120,
                errors_per_tick: 1,
                backend_source: ClientType::Stable,
            },
            Corpus::Secondary => Self {
                offset: 719,
                ticks: 31,
                interval: 120,
                errors_per_tick: 3,
                backend_source: ClientType::Lazer,
            },
        }
    }
}

fn mods(hidden: bool) -> CalculateMods {
    if hidden {
        CalculateMods {
            checksum: "HD".into(),
            number: 8,
            name: "HD".into(),
            array: vec![Mod {
                acronym: "HD".into(),
                settings: None,
            }],
            rate: 1.0,
        }
    } else {
        default_calculated_mods()
    }
}

fn score(seed: Seed, hit: i64, hidden: bool) -> Score {
    let mut statistics = empty_statistics();
    statistics.great = hit;
    let mut maximum_statistics = empty_statistics();
    maximum_statistics.great = MAP_OBJECTS as i64;
    Score {
        failed: false,
        retries: 1,
        player_name: "Trace player".into(),
        mods: mods(hidden),
        mode: 0,
        score: (seed.offset + hit * 1_131) as f64,
        player_hp_smooth: 0.875,
        player_hp: 0.90625,
        accuracy: 100.0,
        statistics,
        maximum_statistics,
        combo: hit,
        max_combo: hit,
        pp: None,
    }
}

fn result(score: Score) -> ResultScreen {
    ResultScreen {
        online_id: 0.0,
        player_name: score.player_name,
        mods: score.mods,
        mode: score.mode,
        accuracy: score.accuracy,
        max_combo: score.max_combo,
        score: score.score,
        statistics: score.statistics,
        maximum_statistics: score.maximum_statistics,
        date: "2026-01-20T10:20:30Z".into(),
    }
}

fn ready<T>(value: T) -> MemoryRead<T> {
    Ok(ReadStatus::Ready(value))
}

fn regular(
    source: ClientType,
    sequence: u64,
    epoch: u64,
    status: GameState,
    time: i64,
    hidden: bool,
    songs: &Path,
) -> RawRegularSnapshotBuilder {
    RawRegularSnapshotBuilder::new(
        RegularCaptureContext::new(source, GENERATION, epoch, sequence),
        ready(Global {
            status: status.value() as i64,
            play_time: time as f64,
            game_time: time + 25_000,
            menu_mods: mods(hidden),
            memory_songs_folder: songs.to_string_lossy().into_owned(),
            render: None,
            is_watching_replay: false,
            is_replay_ui_hidden: false,
            is_multi_spectating: false,
            show_interface: true,
            chat_status: 0,
            paused: (source == ClientType::Lazer).then_some(false),
            skin_folder: "trace-skin".into(),
            current_skin: None,
        }),
    )
}

fn map(seed: Seed, map: usize) -> Menu {
    Menu::Full(MenuFull {
        gamemode: 0,
        checksum: format!("{:032x}", seed.offset as usize + map),
        filename: format!("song-{map}.osu"),
        plays: 2,
        artist: "Trace artist".into(),
        artist_original: "Trace artist".into(),
        title: format!("Trace map {map}"),
        title_original: format!("Trace map {map}"),
        ar: 9.0,
        cs: 4.0,
        hp: 5.0,
        od: 8.0,
        audio_filename: "audio.mp3".into(),
        audio_file_mimetype: "audio/mpeg".into(),
        background_filename: "bg.jpg".into(),
        background_file_mimetype: "image/jpeg".into(),
        folder: "trace-set".into(),
        creator: "Trace mapper".into(),
        difficulty: "Insane".into(),
        map_id: map as i64 + 100,
        set_id: 200,
        ranked_status: 4.0,
        object_count: MAP_OBJECTS as i64,
        resources: None,
    })
}

pub fn chart(seed: Seed, index: usize) -> String {
    let mut out = String::from(
        "osu file format v14\n\n[General]\nMode:0\n\n[Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:1\n\n[TimingPoints]\n0,500,4,2,1,80,1,0\n\n[HitObjects]\n",
    );
    for i in 0..MAP_OBJECTS {
        let x = 48 + (i * 167 + seed.offset as usize + index * 53) % 416;
        let y = 48 + (i * 91 + index * 17) % 288;
        let time = GAMEPLAY_START + i as i64 * seed.interval;
        writeln!(out, "{x},{y},{time},1,0,0:0:0:0:").unwrap();
    }
    out
}

pub struct Maps(tempfile::TempDir);

impl Maps {
    pub fn new(seed: Seed) -> Self {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("trace-set")).unwrap();
        for index in 0..2 {
            std::fs::File::options()
                .write(true)
                .create_new(true)
                .open(root.path().join(format!("trace-set/song-{index}.osu")))
                .unwrap()
                .write_all(chart(seed, index).as_bytes())
                .unwrap();
        }
        Self(root)
    }

    pub fn root(&self) -> &Path {
        self.0.path()
    }
}

pub enum Tick {
    Regular(Arc<RawRegularSnapshot>),
    Precise(Arc<RawPreciseSnapshot>),
}

impl Tick {
    pub fn describe(&self, out: &mut String) {
        match self {
            Self::Regular(raw) => writeln!(out, "{raw:?}").unwrap(),
            Self::Precise(raw) => writeln!(out, "{raw:?}").unwrap(),
        }
    }
}

pub struct Trace {
    pub source: ClientType,
    pub start: Option<Arc<RawRegularSnapshot>>,
    pub ticks: Vec<Tick>,
}

pub fn trace(case: Case, source: ClientType, seed: Seed, songs: &Path) -> Trace {
    let regular_tick = |sequence: i64, epoch, status, time, hidden, songs: &Path| {
        regular(source, sequence as u64, epoch, status, time, hidden, songs)
    };
    let (start, ticks) = match case {
        Case::Regular => (
            None,
            (1..=seed.ticks)
                .map(|i| {
                    let change_mods = i > seed.ticks / 2;
                    Tick::Regular(
                        regular_tick(
                            i,
                            0,
                            GameState::Play,
                            GAMEPLAY_START + i * seed.interval,
                            change_mods,
                            Path::new(""),
                        )
                        .gameplay(ready(score(seed, i, change_mods)))
                        .publish(),
                    )
                })
                .collect(),
        ),
        Case::Precise => {
            let start = regular_tick(1, 0, GameState::Play, GAMEPLAY_START, true, Path::new(""))
                .gameplay(ready(score(seed, 1, true)))
                .publish();
            let ticks = (1..=seed.ticks)
                .map(|i| {
                    let time = GAMEPLAY_START + i * seed.interval;
                    let old = (i - 1) * seed.errors_per_tick;
                    let index = i * seed.errors_per_tick;
                    let values: Vec<_> = (old..index)
                        .map(|j| ((j + seed.offset) % 31 - 15) as f64 * 0.75)
                        .collect();
                    let frames = (source == ClientType::Stable).then(|| StableReplayFrameBatch {
                        start_index: i - 1,
                        index: i,
                        frames: Arc::new(
                            vec![StableReplayFrame {
                                time,
                                x: (100 + i) as f32,
                                y: 174.0,
                                buttons: if i % 2 == 0 { 5 } else { 0 },
                                buttons_raw: 0,
                            }]
                            .into(),
                        ),
                    });
                    let keys = ["K1", "K2", "M1", "M2"]
                        .into_iter()
                        .enumerate()
                        .map(|(key, name)| KeyOverlayButton {
                            name: Arc::from(name),
                            is_pressed: (i + key as i64) % 2 == 0,
                            count: i + key as i64,
                        })
                        .collect();
                    Tick::Precise(
                        RawPreciseSnapshotBuilder::new(
                            PreciseCaptureContext::new(
                                source,
                                GENERATION,
                                0,
                                0,
                                mods(true),
                                old,
                                (i - 1) as u64,
                            ),
                            i as u64,
                            ready(GlobalPrecise {
                                status: GameState::Play.value() as i64,
                                time: time as f64,
                            }),
                        )
                        .key_overlay(ready(keys))
                        .hit_errors(ready(HitErrors {
                            index,
                            list_len: index,
                            errors: HitErrorArray {
                                all: values.clone(),
                                press: values,
                                ..Default::default()
                            },
                            release_corrections: Vec::new(),
                            stable_replay_frames: frames,
                        }))
                        .publish(),
                    )
                })
                .collect();
            (Some(start), ticks)
        }
        Case::MapSwitch => {
            let start = regular_tick(1, 0, GameState::SelectPlay, 0, false, songs)
                .menu(ready(map(seed, 0)))
                .publish();
            let play = |sequence, epoch, time, hits, hidden| {
                regular_tick(sequence, epoch, GameState::Play, time, hidden, songs)
                    .gameplay(ready(score(seed, hits, hidden)))
                    .publish()
            };
            let ticks = vec![
                Tick::Regular(play(2, 0, 1_331, 2, false)),
                Tick::Regular(play(3, 0, 1_690, 5, false)),
                Tick::Regular(play(4, 0, 300, 0, false)), // retry/rewind starts a new epoch
                Tick::Regular(play(5, 1, 1_572, 4, false)),
                Tick::Regular(
                    regular_tick(6, 1, GameState::ResultScreen, 1_572, false, songs)
                        .result_screen(ready(result(score(seed, 4, false))))
                        .publish(),
                ),
                Tick::Regular(
                    regular_tick(7, 1, GameState::SelectPlay, 0, true, songs)
                        .menu(ready(map(seed, 1)))
                        .publish(),
                ),
                Tick::Regular(play(8, 2, 1_690, 5, true)),
            ];
            (Some(start), ticks)
        }
    };
    Trace {
        source,
        start,
        ticks,
    }
}

pub fn accepts(raw: &RawPreciseSnapshot, context: &ReadContext) -> bool {
    raw.can_accept(
        context.source,
        InstanceEpoch::new(context.instance_generation, context.reset_epoch),
        context.mode,
        &context.mods,
        context.committed_hit_error_index,
        context.accepted_precise_sequence,
    )
}

pub struct Prepared {
    pub backend: Arc<LiveStateCalculationBackend>,
    warm: StateCalculationRequest,
    frames: Vec<Arc<StateBundleSnapshot>>,
    scores: Vec<Score>,
}

impl Prepared {
    pub fn new(seed: Seed, root: &Path) -> Self {
        let source = seed.backend_source;
        let backend = Arc::new(LiveStateCalculationBackend::new());
        let initial = StateBundle::new(source, GENERATION, backend.clone()).snapshot();
        let mods = mods(false);
        let checksum = format!("{:032x}", seed.offset);
        let mut warm = StateCalculationRequest {
            input: CalculationInput {
                game_folder: root.to_owned(),
                songs_folder: root.to_owned(),
                menu_folder: Some("trace-set".into()),
                filename: Some("song-0.osu".into()),
                beatmap_path: root.join("trace-set/song-0.osu"),
                checksum: checksum.clone(),
                mode: 0,
                mods: mods.clone(),
                client_scoring: source,
            },
            key: StateCalculationKey {
                instance_generation: GENERATION,
                reset_epoch: 0,
                checksum,
                mode: 0,
                mods_checksum: mods.checksum.clone(),
            },
            phase: CalculationPhase::Menu,
            entry: initial.clone(),
            current: initial.clone(),
            mods,
            calculate_pp: true,
            play_time: 200.0,
            calculation_reset_generation: 0,
            gameplay: None,
            result: None,
        };
        let update = backend
            .calculate_for_bench(warm.clone())
            .unwrap()
            .beatmap
            .unwrap();
        let mut regular = (*initial.regular).clone();
        regular.beatmap.checksum = Some(warm.input.checksum.clone());
        regular.beatmap.graph = update.graph;
        regular.beatmap.parsed = update.parsed;
        regular.beatmap.source_key = update.source_key;
        regular.beatmap.graph_mp3_length = update.graph_mp3_length;
        regular.global.status = GameState::Play.value() as i64;
        let frames = (0..seed.ticks + 2)
            .map(|i| {
                let mut regular = regular.clone();
                // Prefix zero is before the first object; later ticks pass exactly one object.
                regular.global.play_time = if i == 0 {
                    200.0
                } else {
                    (GAMEPLAY_START + (i - 1) * seed.interval + 9) as f64
                };
                regular.gameplay.combo = i;
                Arc::new(StateBundleSnapshot {
                    regular: Arc::new(regular),
                    ..(*initial).clone()
                })
            })
            .collect();
        let scores = (0..seed.ticks + 2).map(|i| score(seed, i, false)).collect();
        warm.phase = CalculationPhase::Gameplay;
        Self {
            backend,
            warm,
            frames,
            scores,
        }
    }

    pub fn inputs(&self) -> Vec<StateCalculationRequest> {
        (1..self.frames.len())
            .map(|i| self.request(i - 1, i))
            .collect()
    }

    fn request(&self, previous: usize, next: usize) -> StateCalculationRequest {
        StateCalculationRequest {
            entry: self.frames[previous].clone(),
            current: self.frames[next].clone(),
            play_time: self.frames[next].regular.global.play_time,
            gameplay: Some(self.scores[next].clone()),
            ..self.warm.clone()
        }
    }

    pub fn rewind_request(&self) -> StateCalculationRequest {
        self.request(self.frames.len() - 1, 0)
    }

    pub fn change_identity_request(&self) -> StateCalculationRequest {
        let mut request = self.request(0, 1);
        request.key.checksum.push('1');
        request.input.checksum.clone_from(&request.key.checksum);
        request.input.filename = Some("song-1.osu".into());
        request.input.beatmap_path =
            PathBuf::from(&self.warm.input.songs_folder).join("trace-set/song-1.osu");
        request
    }

    pub fn reuse(&self, result: &StateCalculationResult) -> bool {
        let warm = &self.frames[0].regular.beatmap;
        result.beatmap.as_ref().is_some_and(|map| {
            Arc::ptr_eq(&map.graph, &warm.graph)
                && map
                    .parsed
                    .as_ref()
                    .zip(warm.parsed.as_ref())
                    .is_some_and(|(a, b)| Arc::ptr_eq(a, b))
        })
    }
}

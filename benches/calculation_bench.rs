#![expect(clippy::disallowed_methods, reason = "temporary chart fixture file")]

#[path = "support/calculation_corpus.rs"]
mod corpus;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use std::{fmt::Debug, fs, hint::black_box, sync::Arc};
use vosu_osu_calc::{
    beatmap::{
        AppliedMod, BeatmapCache, BeatmapInput, ModSet, ParsedBeatmap, Ruleset, ScoringMode,
        StrainGraph,
    },
    engine::{LiveLazerEngine, Ruleset as FacadeMode},
    live_beatmap::LiveBeatmapEngine,
};

struct Workload {
    corpus: corpus::Corpus,
    nomod: ModSet,
    fast: ModSet,
}
impl Workload {
    fn new() -> Self {
        Self {
            corpus: corpus::Corpus::load(),
            nomod: ModSet::new("nomod", Vec::new(), 1.0).unwrap(),
            fast: ModSet::new(
                "dt-speed-1.25",
                vec![AppliedMod {
                    acronym: "DT".into(),
                    settings_json: Some(r#"{"speed_change":1.25}"#.into()),
                }],
                1.25,
            )
            .unwrap(),
        }
    }

    fn content(&self, map: &corpus::Map, mode: Ruleset, mods: &ModSet) -> Arc<ParsedBeatmap> {
        load(
            &mut cold(),
            BeatmapInput::Content {
                content: &map.content,
                identity_path: None,
            },
            mode,
            mods,
        )
    }
}

fn cold() -> BeatmapCache<LiveBeatmapEngine> {
    BeatmapCache::new(LiveBeatmapEngine)
}

fn load(
    cache: &mut BeatmapCache<LiveBeatmapEngine>,
    input: BeatmapInput<'_>,
    mode: Ruleset,
    mods: &ModSet,
) -> Arc<ParsedBeatmap> {
    cache.load(input, mode, mods, ScoringMode::Lazer).unwrap()
}

fn debug_sha(value: impl Debug) -> String {
    corpus::sha(format!("{value:?}").as_bytes())
}

// Only public output; encoding excludes the engine handle's internal caches
// and file paths. The pinned compiler's Debug representation retains exact
// f64 round-trip values, optional components, and names and axes of all series.
fn full_sha(map: &ParsedBeatmap, graph: &StrainGraph) -> String {
    let engine = &map.engine;
    debug_sha((
        (
            map.original_mode,
            map.effective_mode,
            map.clock_rate(),
            map.object_counts,
            map.times,
            map.bpm,
        ),
        (
            &engine.original_difficulty,
            &engine.converted_difficulty,
            &engine.difficulty,
            &engine.hit_windows,
            &engine.catch_spatial_window,
            &engine.performance,
            &engine.maximum_score,
            &engine.pp_by_accuracy,
            &engine.strains,
        ),
        graph,
    ))
}

fn golden(name: &str, actual: String, expected: &str) {
    assert_eq!(actual, expected, "{name}");
}

fn graph(map: &ParsedBeatmap) -> StrainGraph {
    map.build_graph(Some(map.times.full + 3_400.0), map.clock_rate())
}

macro_rules! prefixes {
    ($gradual:expr, $sizes:expr) => {{
        let gradual = &mut $gradual;
        $sizes.map(|count| {
            let advanced = gradual.skip(count);
            let position = gradual.processed_objects();
            let attr = gradual.create_difficulty_attrs().unwrap();
            let score = gradual.create_progressive_score(0.975).unwrap();
            let pp = gradual.performance_from_score(score).unwrap();
            (advanced, position, attr, score, pp)
        })
    }};
}

fn bench(c: &mut Criterion) {
    let work = Workload::new();
    let mut full = c.benchmark_group("calculation/full_output");
    for map in &work.corpus.maps {
        full.bench_function(format!("{}_2048", map.name), |b| {
            let chart = work.content(map, map.mode, &work.nomod);
            let reference = graph(&chart);
            assert_eq!(chart.original_mode, map.mode);
            assert_eq!(chart.effective_mode, map.mode);
            assert_eq!(chart.engine.pp_by_accuracy.len(), 11);
            assert!(!reference.series.is_empty() && !reference.x_axis.is_empty());
            let digest = full_sha(&chart, &reference);
            golden(map.name, digest.clone(), &map.full_sha256);
            let mut dropped = reference;
            assert!(dropped.series.pop().is_some());
            assert_ne!(
                full_sha(&chart, &dropped),
                digest,
                "missing strain graph series"
            );
            let mut dropped = Arc::unwrap_or_clone(chart);
            dropped.engine.pp_by_accuracy.remove(&97).unwrap();
            assert_ne!(
                full_sha(&dropped, &graph(&dropped)),
                digest,
                "missing accuracy sample"
            );
            b.iter_batched_ref(
                cold,
                |cache| {
                    let chart = load(
                        cache,
                        BeatmapInput::Content {
                            content: black_box(&map.content),
                            identity_path: None,
                        },
                        map.mode,
                        &work.nomod,
                    );
                    let graph = graph(&chart);
                    black_box((chart, graph))
                },
                BatchSize::PerIteration,
            );
        });
    }
    full.finish();

    let osu = &work.corpus.maps[0];
    c.benchmark_group("calculation/parse")
        .bench_function("osu_2048", |b| {
            let parsed = LiveLazerEngine.parse(osu.content.as_bytes()).unwrap();
            assert_eq!(parsed.mode(), FacadeMode::Osu);
            assert_eq!(parsed.object_count(), corpus::OBJECTS as u32);
            let short = osu.content.trim_end().rsplit_once('\n').unwrap().0;
            assert_ne!(
                LiveLazerEngine
                    .parse(short.as_bytes())
                    .unwrap()
                    .object_count(),
                corpus::OBJECTS as u32
            );
            b.iter(|| {
                black_box(
                    LiveLazerEngine
                        .parse(black_box(osu.content.as_bytes()))
                        .unwrap(),
                )
            });
        });

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("osu_2048.osu");
    fs::write(&path, &osu.content).unwrap();
    let input = || BeatmapInput::PathWithIdentity {
        path: &path,
        memory_identity: &osu.sha256,
    };
    c.benchmark_group("calculation/cache_cold")
        .bench_function("osu_2048", |b| {
            let mut cache = cold();
            let chart = load(&mut cache, input(), Ruleset::Osu, &work.nomod);
            assert_eq!(cache.parse_count(), 1);
            assert_eq!(
                chart.cache_key().memory_identity.as_deref(),
                Some(osu.sha256.as_str())
            );
            golden(
                "cache_cold",
                full_sha(&chart, &graph(&chart)),
                &osu.full_sha256,
            );
            b.iter_batched_ref(
                cold,
                |cache| black_box(load(cache, input(), Ruleset::Osu, &work.nomod)),
                BatchSize::PerIteration,
            );
        });
    c.benchmark_group("calculation/cache_hit")
        .bench_function("osu_2048", |b| {
            let mut cache = cold();
            let chart = load(&mut cache, input(), Ruleset::Osu, &work.nomod);
            let moved = dir.path().join("not-at-original-path.osu");
            fs::rename(&path, &moved).unwrap();
            let hit = load(&mut cache, input(), Ruleset::Osu, &work.nomod);
            assert!(Arc::ptr_eq(&hit, &chart));
            assert_eq!(cache.parse_count(), 1);
            fs::rename(moved, &path).unwrap();
            b.iter(|| black_box(load(&mut cache, input(), Ruleset::Osu, &work.nomod)));
            assert_eq!(cache.parse_count(), 1, "cache hit must not reparse");
        });

    let mut prefix = c.benchmark_group("calculation/gradual_prefix");
    for (index, map) in [osu, &work.corpus.maps[3]].into_iter().enumerate() {
        prefix.bench_function(format!("{}_2048", map.name), |b| {
            let chart = work.content(map, map.mode, &work.nomod);
            let prepared = chart.engine.live_prepared.as_ref().unwrap();
            let fresh = || {
                LiveLazerEngine
                    .gradual_difficulty(prepared.map(), prepared.config())
                    .unwrap()
            };
            let counts = [64, 128, 256, 192, 256, 384, 384, 384];
            let expected = prefixes!(fresh(), counts);
            assert_eq!(expected.last().unwrap().1, corpus::OBJECTS);
            assert!(
                expected
                    .iter()
                    .zip(counts)
                    .all(|(output, count)| output.0 == count as usize)
            );
            let digest = debug_sha(&expected);
            golden(
                &format!("prefix_{}", map.name),
                digest.clone(),
                &work.corpus.prefix_sha256[index],
            );
            assert_ne!(
                debug_sha(expected.as_slice()),
                debug_sha(&expected[..expected.len() - 1])
            );
            b.iter_batched_ref(
                fresh,
                |gradual| black_box(prefixes!(*gradual, counts)),
                BatchSize::PerIteration,
            );
        });
    }
    prefix.finish();

    c.benchmark_group("calculation/gradual_rewind")
        .bench_function("osu_2048", |b| {
            let chart = work.content(osu, Ruleset::Osu, &work.nomod);
            let prepared = chart.engine.live_prepared.as_ref().unwrap();
            let fresh = || {
                LiveLazerEngine
                    .gradual_difficulty(prepared.map(), prepared.config())
                    .unwrap()
            };
            let advanced = || {
                let mut gradual = fresh();
                assert_eq!(gradual.skip(1792), 1792);
                gradual
            };
            let mut prepared_rewind = advanced();
            let rewound = prefixes!(prepared_rewind, [-1280, 256, 256]);
            assert_eq!(rewound.each_ref().map(|output| output.1), [512, 768, 1024]);
            let control = prefixes!(fresh(), [512, 256, 256]);
            for (from_rewind, forward) in rewound.iter().zip(&control) {
                assert_eq!(from_rewind.2, forward.2);
                assert_eq!(from_rewind.3, forward.3);
                assert_eq!(from_rewind.4, forward.4);
            }
            golden("rewind", debug_sha(rewound), &work.corpus.rewind_sha256);
            b.iter_batched_ref(
                advanced,
                |gradual| black_box(prefixes!(*gradual, [-1280, 256, 256])),
                BatchSize::PerIteration,
            );
        });

    c.benchmark_group("calculation/mod_switch")
        .bench_function("osu_2048", |b| {
            let setup = || {
                let mut cache = cold();
                load(&mut cache, input(), Ruleset::Osu, &work.nomod);
                cache
            };
            let mut cache = setup();
            let normal = cache.current().unwrap().clone();
            let fast = load(&mut cache, input(), Ruleset::Osu, &work.fast);
            assert!(!Arc::ptr_eq(&normal, &fast));
            assert_eq!(cache.parse_count(), 2);
            assert_eq!(fast.clock_rate(), 1.25);
            assert_ne!(normal.engine.hit_windows, fast.engine.hit_windows);
            let same_mods_new_rate =
                ModSet::new(work.fast.checksum.clone(), work.fast.mods.to_vec(), 1.35).unwrap();
            let new_rate = load(&mut cache, input(), Ruleset::Osu, &same_mods_new_rate);
            assert_eq!(new_rate.clock_rate(), 1.35);
            assert_eq!(cache.parse_count(), 3);
            assert_ne!(fast.engine.hit_windows, new_rate.engine.hit_windows);
            let convert = load(&mut cache, input(), Ruleset::Taiko, &work.fast);
            assert_eq!(convert.original_mode, Ruleset::Osu);
            assert_eq!(convert.effective_mode, Ruleset::Taiko);
            assert_eq!(cache.parse_count(), 4);
            let switch = (
                full_sha(&fast, &graph(&fast)),
                full_sha(&convert, &graph(&convert)),
            );
            golden("switch", debug_sha(switch), &work.corpus.switch_sha256);
            b.iter_batched_ref(
                setup,
                |cache| black_box(load(cache, input(), Ruleset::Osu, &work.fast)),
                BatchSize::PerIteration,
            );
        });
}

criterion_group!(benches, bench);
criterion_main!(benches);

#[path = "support/opt_corpus.rs"]
mod opt_corpus;
#[path = "support/reducer_trace.rs"]
mod reducer_trace;

use std::{
    fmt::Write as _,
    hint::black_box,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use opt_corpus::Corpus;
use reducer_trace::{CASES, Case, Maps, Prepared, SOURCES, Seed, Tick, Trace};
use tokio::runtime::Runtime;
use vosu_osu_state::{
    PreciseTransition, ReadContext, RegularTransition, SnapshotTransition, StateBundle,
    StateBundleSnapshot, state_backend::LiveStateCalculationBackend,
};

// Each digest commits to the ordered, complete transition/publication trace
// (including boot and both clients), or to every prepared-tick result.
const EXPECTED: [[&str; 4]; 2] = [
    [
        "6a22863073aa2b6fc815ff0bb3c4dbba5df3b7ffdcde203916967f228394bb47",
        "0e426f6ca741e5c8e1210f24268aa5953659ea72d2790f098ec8e1430c34781a",
        "c061c604318c887edf9512a4ef63fd7df38b2e278d537e456a7d10022a50d0fd",
        "6698b03fb436e35e5dc68637c729e0a45dcd6fb22330b7f7dbd0fde1b0248072",
    ],
    [
        "15d2809aa49649e0512f7bc0810cf4adc8877947fe6bebb10b99a7a440282bb0",
        "be3c80e0d9d3b7d3d8a33e7d324edb233be0d06a450913452a3de028a9785dad",
        "3c5cea7e2d78d881e7330c112a015b3409f791a9ee154a37305da1762613e395",
        "b7c2a326a3af49e81a7862723a75b7c37857209339e1dbb0bb4ecd3965a0aed9",
    ],
];

fn frozen_trace(corpus: Corpus, index: usize, rows: &[String], root: &Path) {
    // Canonicalize only the scratch directory, not the calculated map identity
    // or relative path. Both occur in the published calculation metadata.
    let quoted = format!("{root:?}");
    let absolute = quoted.strip_prefix('"').unwrap().strip_suffix('"').unwrap();
    let hash = |rows: &[String]| {
        let joined = rows.join("\n");
        if absolute.is_empty() {
            return opt_corpus::digest(joined.as_bytes());
        }
        // A lazer client's game folder is the parent of its files store, here the parent of
        // the scratch directory.
        let parent = |folder: &Path| format!("game_folder: {folder:?}");
        let joined = joined
            .replace(
                &parent(root.parent().unwrap()),
                &parent(Path::new("<fixture-parent>")),
            )
            .replace(absolute, "<fixture-root>");
        opt_corpus::digest(joined.as_bytes())
    };
    let actual = hash(rows);
    eprintln!(
        "OUTPUT reducer_bench/{corpus:?}/{index} rows={} sha256={actual}",
        rows.len()
    );
    let expected = EXPECTED[usize::from(corpus == Corpus::Secondary)][index];
    assert_eq!(
        actual, expected,
        "every state transition and publication must match"
    );
    let mut missing = rows.to_vec();
    missing.remove(missing.len() / 2);
    assert_ne!(
        hash(&missing),
        expected,
        "skipping a transition cannot satisfy the trace oracle"
    );
}

fn runtime() -> Runtime {
    // One async scheduler thread and at most one worker for the real backend's
    // menu/result file load. Prepared hits below need no Tokio runtime.
    tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap()
}

struct Reducer {
    bundle: StateBundle,
    context: Option<ReadContext>,
}

impl Reducer {
    async fn setup(
        trace: &Trace,
        root: &Path,
    ) -> (Self, Option<RegularTransition<Arc<StateBundleSnapshot>>>) {
        let backend = Arc::new(LiveStateCalculationBackend::new());
        let mut bundle =
            StateBundle::new_with_root(trace.source, reducer_trace::GENERATION, root, backend);
        let boot = if let Some(start) = &trace.start {
            Some(bundle.apply_regular(start.clone()).await.unwrap())
        } else {
            None
        };
        let context = boot.as_ref().map(|reg| reg.context.clone());
        (Self { bundle, context }, boot)
    }

    async fn run(
        &mut self,
        trace: &Trace,
        mut regular: impl FnMut(RegularTransition<Arc<StateBundleSnapshot>>),
        mut precise: impl FnMut(PreciseTransition<Arc<StateBundleSnapshot>>),
    ) {
        for tick in &trace.ticks {
            match tick {
                Tick::Regular(raw) => {
                    regular(self.bundle.apply_regular(raw.clone()).await.unwrap());
                }
                Tick::Precise(raw) => {
                    // Same admission predicate as the worker before applying its precise slot.
                    if reducer_trace::accepts(raw, self.context.as_ref().unwrap()) {
                        let transition = self.bundle.apply_precise(raw.clone()).await.unwrap();
                        self.context.clone_from(&transition.context);
                        precise(transition);
                    }
                }
            }
        }
    }
}

fn row(reg: &RegularTransition<Arc<StateBundleSnapshot>>) -> String {
    format!(
        "{:?} {:?} {:?}",
        reg.context, reg.next_capture, reg.publication
    )
}

fn validate_trace(runtime: &Runtime, case: Case, traces: &[Trace; 2], root: &Path, corpus: Corpus) {
    let mut rows = Vec::new();
    for trace in traces {
        let (mut reducer, boot) = runtime.block_on(Reducer::setup(trace, root));
        let start = rows.len();
        let mut regular = Vec::new();
        let mut precise = Vec::new();
        if let Some(boot) = boot {
            if let Some(Tick::Precise(first)) = trace.ticks.first() {
                assert!(reducer_trace::accepts(first, &boot.context));
                let stale = ReadContext {
                    reset_epoch: boot.context.reset_epoch + 1,
                    ..boot.context.clone()
                };
                assert!(
                    !reducer_trace::accepts(first, &stale),
                    "a capture from before rewind must not publish"
                );
            }
            regular.push(boot);
        }
        let boot_rows = regular.len();
        runtime.block_on(reducer.run(trace, |reg| regular.push(reg), |p| precise.push(p)));
        if matches!(case, Case::MapSwitch) {
            assert!(regular[0].publication.regular.beatmap.full_pp > 0.0);
            assert!(regular[2].context.play_time > regular[3].context.play_time);
            assert_eq!(
                regular[3].context.reset_epoch,
                regular[2].context.reset_epoch + 1,
                "retry must advance the epoch"
            );
            assert_ne!(
                regular[0].publication.regular.beatmap.checksum,
                regular[6].publication.regular.beatmap.checksum,
                "a new map must actually load"
            );
        }
        if matches!(case, Case::Precise) {
            let first = &precise.first().unwrap().publication.precise;
            let last = &precise.last().unwrap().publication.precise;
            assert!(last.committed_hit_error_index > first.committed_hit_error_index);
            assert_ne!(first.keypresses, last.keypresses);
        }
        rows.extend(regular.iter().map(row));
        rows.extend(
            precise
                .into_iter()
                .map(|p| format!("{:?} {:?}", p.context, p.publication)),
        );
        assert_eq!(
            rows.len() - start,
            boot_rows + trace.ticks.len(),
            "one publication per accepted input"
        );
    }
    frozen_trace(corpus, case.index(), &rows, root);
}

fn validate_prepared(prepared: &Prepared, corpus: Corpus, root: &Path) {
    let inputs = prepared.inputs();
    assert_eq!(prepared.backend.preparation_counts_for_bench(), (1, 1));
    let rows: Vec<_> = inputs
        .iter()
        .map(|request| {
            let output = prepared
                .backend
                .calculate_for_bench(request.clone())
                .unwrap();
            assert!(prepared.reuse(&output));
            assert_eq!(output.key, request.key);
            assert!(
                output.gameplay.as_ref().unwrap().pp > 0.0,
                "a prepared hit still computes gameplay PP"
            );
            format!(
                "{:?} {:?} {:?}",
                output.key, output.gameplay, output.beatmap
            )
        })
        .collect();
    frozen_trace(corpus, 3, &rows, root);
    let rewind = prepared
        .backend
        .calculate_for_bench(prepared.rewind_request())
        .unwrap();
    assert!(prepared.reuse(&rewind));
    let repeated = prepared
        .backend
        .calculate_for_bench(inputs[0].clone())
        .unwrap();
    assert!(prepared.reuse(&repeated));
    assert_eq!(
        format!(
            "{:?} {:?} {:?}",
            repeated.key, repeated.gameplay, repeated.beatmap
        ),
        rows[0],
        "rewind reconstructs the first prefix, not the last"
    );
    assert_eq!(prepared.backend.preparation_counts_for_bench(), (1, 1));
}

fn corpus_bytes() -> Vec<u8> {
    let mut bytes = String::new();
    for corpus in Corpus::BOTH {
        let seed = Seed::new(corpus);
        writeln!(bytes, "{corpus:?}:{seed:?}").unwrap();
        for index in 0..2 {
            writeln!(bytes, "{}", reducer_trace::chart(seed, index)).unwrap();
        }
        for (id, case) in CASES {
            writeln!(bytes, "{id}").unwrap();
            for source in SOURCES {
                let trace = reducer_trace::trace(case, source, seed, Path::new(""));
                if let Some(start) = trace.start {
                    writeln!(bytes, "{start:?}").unwrap();
                }
                for tick in trace.ticks {
                    tick.describe(&mut bytes);
                }
            }
        }
    }
    bytes.into_bytes()
}

fn bench(c: &mut Criterion) {
    let corpus = opt_corpus::select(
        "reducer_bench",
        &corpus_bytes(),
        "b22862039171885bde2e3e98719940281fc38b2014fce6c7924c9cfacb4724dd",
    );
    let seed = Seed::new(corpus);
    let mut group = c.benchmark_group("reducer");
    for (id, case) in CASES {
        group.bench_function(id, |b| {
            let maps = matches!(case, Case::MapSwitch).then(|| Maps::new(seed));
            let root = maps.as_ref().map_or_else(|| Path::new(""), Maps::root);
            let traces = SOURCES.map(|source| reducer_trace::trace(case, source, seed, root));
            let runtime = runtime();
            validate_trace(&runtime, case, &traces, root, corpus);
            b.iter_batched_ref(
                || {
                    traces
                        .each_ref()
                        .map(|trace| runtime.block_on(Reducer::setup(trace, root)).0)
                },
                |reducers| {
                    runtime.block_on(async {
                        for (reducer, trace) in reducers.iter_mut().zip(&traces) {
                            reducer
                                .run(
                                    black_box(trace),
                                    |reg| {
                                        black_box(reg);
                                    },
                                    |precise| {
                                        black_box(precise);
                                    },
                                )
                                .await;
                        }
                    })
                },
                BatchSize::PerIteration,
            );
        });
    }
    group.finish();
    let mut group = c.benchmark_group("state_backend");
    group.bench_function("prepared_hit_tick", |b| {
        let maps = Maps::new(seed);
        let guard = Prepared::new(seed, maps.root());
        validate_prepared(&guard, corpus, maps.root());
        let wrong = guard
            .backend
            .calculate_for_bench(guard.change_identity_request())
            .unwrap();
        assert!(
            !guard.reuse(&wrong),
            "a different map identity must not be a prepared hit"
        );
        assert_eq!(guard.backend.preparation_counts_for_bench(), (1, 2));
        let prepared = Prepared::new(seed, maps.root());
        let inputs = prepared.inputs();
        let mut tick = 0;
        b.iter_custom(|iters| {
            let mut elapsed = Duration::ZERO;
            for _ in 0..iters {
                if tick == inputs.len() {
                    prepared
                        .backend
                        .calculate_for_bench(prepared.rewind_request())
                        .unwrap();
                    tick = 0;
                }
                let input = inputs[tick].clone();
                let start = Instant::now();
                let output = prepared
                    .backend
                    .calculate_for_bench(black_box(input))
                    .unwrap();
                elapsed += start.elapsed();
                black_box(output);
                tick += 1;
            }
            elapsed
        });
        assert_eq!(prepared.backend.preparation_counts_for_bench(), (1, 1));
    });
    group.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);

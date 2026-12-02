#[path = "support/opt_corpus.rs"]
mod opt_corpus;

use std::{
    hint::black_box,
    sync::{Arc, RwLock},
};

use ciborium::Value as Cbor;
use criterion::{Criterion, criterion_group, criterion_main};
use opt_corpus::Corpus;
use vosu_core::state::{
    ClientFacts, CommitError, CommitOutcome, InternalGrant, Pointer, PublisherGrant,
    SchemaRegistry, SessionKey, SessionState, StateStore, StateValue, SubscriberId,
    SubscriptionRegistry,
};
use vosu_plugin_api::{
    PublishFieldRef, PublishValueRef, StateEntry,
    manifest::{PackageManifest, schema::SchemaProvenance},
};

const NS: &str = "bench.state-scale";
const KEY: SessionKey = SessionKey(704);
const MANIFEST: &str = r#"
kind = "plugin"
manifest_version = 1
id = "bench.state-scale"
name = "State-scale fixture"
version = "1.0.0"
host = ">=2.0.0-alpha.1, <3.0.0"
abi_version = 1
runtime = "process"

[[provides]]
id = "field:bench.state-scale"
version = "1.0.0"
schema = "scale.schema.json"
"#;
const BYTE_LIMIT: usize = 4 * 1024 * 1024;
const CASES: [(&str, usize, usize, Case); 4] = [
    ("commit_64_fields_32_subscribers", 64, 32, Case::Changed),
    ("commit_256_fields_1_subscriber", 256, 1, Case::Changed),
    ("unchanged_64_fields", 64, 32, Case::Unchanged),
    ("encode_cbor_64_fields", 64, 0, Case::Cbor),
];

#[derive(Clone, Copy)]
enum Case {
    Changed,
    Unchanged,
    Cbor,
}

struct Shape {
    paths: [Vec<String>; 2],
    pointers: [Vec<Pointer>; 2],
    selectors: Vec<Vec<(usize, usize)>>,
    salt: u64,
    schema: String,
}

impl Shape {
    fn new(corpus: Corpus, width: usize, subscribers: usize) -> Self {
        let (salt, groups, stride) = match corpus {
            Corpus::Primary => (17, 1, 1),
            Corpus::Secondary => (907, 8, 11),
        };
        let paths = ["north", "south"].map(|bank| {
            (0..width)
                .map(|i| {
                    let n = (i * stride) % width;
                    if groups == 1 {
                        format!("/{bank}/f{n:03}")
                    } else {
                        format!("/{bank}/g{}/{:03}", n % groups, n / groups)
                    }
                })
                .collect::<Vec<_>>()
        });
        let schema = {
            let mut properties = serde_json::json!({"pad":{"type":"string"}});
            for path in paths.iter().flatten() {
                let tokens = path[1..].split('/').collect::<Vec<_>>();
                let mut node = &mut properties;
                for name in &tokens[..tokens.len() - 1] {
                    if node[*name].is_null() {
                        node[*name] = serde_json::json!({"type":"object","properties":{}});
                    }
                    node = &mut node[*name]["properties"];
                }
                node[tokens[tokens.len() - 1]] = serde_json::json!({
                    "type": "integer",
                    "x-sampling-lane": {"lane": "regular", "activity": "always"},
                });
            }
            serde_json::json!({
                "$schema":"https://json-schema.org/draft/2020-12/schema",
                "title":NS, "version":"1.0.0", "type":"object", "properties":properties,
            })
            .to_string()
        };
        let selectors = (0..subscribers)
            .map(|who| {
                (0..2)
                    .flat_map(|bank| {
                        // The wide case selects 128 leaves from each bank, at the per-client limit.
                        (0..width)
                            .filter(move |&i| {
                                if subscribers == 1 {
                                    i % 2 == 0
                                } else {
                                    i % subscribers == who
                                }
                            })
                            .map(move |i| (bank, i))
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        let pointers = paths
            .each_ref()
            .map(|bank| bank.iter().map(|p| Pointer::parse(p).unwrap()).collect());
        Self {
            paths,
            pointers,
            selectors,
            salt,
            schema,
        }
    }

    fn value(&self, turn: usize, i: usize) -> u64 {
        self.salt + (turn * 1024 + i) as u64
    }

    fn batch(&self, turn: usize) -> Vec<PublishFieldRef<'_>> {
        self.paths[turn % 2]
            .iter()
            .enumerate()
            .map(|(i, path)| field(path, PublishValueRef::U64(self.value(turn, i))))
            .collect()
    }
}

fn field<'a>(pointer: &'a str, value: PublishValueRef<'a>) -> PublishFieldRef<'a> {
    PublishFieldRef {
        handle: KEY.0,
        ns: NS,
        pointer,
        value,
    }
}

struct Rig {
    schemas: Arc<RwLock<SchemaRegistry>>,
    store: StateStore,
    grant: PublisherGrant,
    subscribers: SubscriptionRegistry,
}

type Updates = Vec<(SubscriberId, Vec<StateEntry>)>;

impl Rig {
    fn new(shape: &Shape) -> Self {
        let grant = PublisherGrant::from_manifest(
            &PackageManifest::parse(MANIFEST)
                .and_then(PackageManifest::into_plugin)
                .unwrap(),
        )
        .unwrap();
        let mut schemas = SchemaRegistry::with_core().unwrap();
        schemas
            .register_versioned(
                NS,
                NS,
                &semver::Version::new(1, 0, 0),
                SchemaProvenance::TrustedOfficial,
                &shape.schema,
            )
            .unwrap();
        let mut subscribers = SubscriptionRegistry::default();
        for (who, plan) in shape.selectors.iter().enumerate() {
            subscribers
                .replace(
                    &schemas,
                    SubscriberId::Plugin(who as u64 + 1),
                    KEY,
                    plan.iter()
                        .map(|&(bank, i)| (Arc::from(NS), shape.pointers[bank][i].clone()))
                        .collect(),
                    InternalGrant::none(),
                )
                .unwrap();
        }
        let schemas = Arc::new(RwLock::new(schemas));
        let store = StateStore::new(schemas.clone());
        store.open_session(
            KEY,
            &grant,
            ClientFacts {
                game: "osu".into(),
                variant: "fixture".into(),
                name: "State-scale fixture".into(),
                version: "1".into(),
                pid: 704,
                session: "width".into(),
                plugin_id: NS.into(),
                plugin_version: "1.0.0".into(),
            },
            true,
        );
        let rig = Self {
            schemas,
            store,
            grant,
            subscribers,
        };
        for turn in 0..2 {
            rig.commit(&shape.batch(turn)).unwrap();
        }
        rig
    }

    fn commit(&self, batch: &[PublishFieldRef<'_>]) -> Result<CommitOutcome, CommitError> {
        self.store.commit(&self.grant, KEY, batch.iter().copied())
    }

    fn update(&self, batch: &[PublishFieldRef<'_>]) -> (CommitOutcome, Updates) {
        let outcome = self.commit(batch).unwrap();
        let updates = self
            .subscribers
            .changes(&self.schemas.read().unwrap(), &outcome);
        (outcome, updates)
    }
}

fn expected_updates(shape: &Shape, turn: usize) -> Updates {
    shape
        .selectors
        .iter()
        .enumerate()
        .map(|(who, plan)| {
            let entries = plan
                .iter()
                .filter(|&&(bank, _)| bank == turn % 2)
                .map(|&(bank, i)| StateEntry {
                    ns: NS.into(),
                    pointer: shape.paths[bank][i].clone(),
                    value: Some(Cbor::Integer(shape.value(turn, i).into())),
                    error: None,
                })
                .collect();
            (SubscriberId::Plugin(who as u64 + 1), entries)
        })
        .collect()
}

fn matches_snapshot(state: &SessionState, shape: &Shape, turns: [usize; 2]) -> bool {
    shape.pointers.iter().enumerate().all(|(bank, paths)| {
        paths.iter().enumerate().all(|(i, ptr)| {
            state.get(NS, ptr) == Some(&StateValue::U64(shape.value(turns[bank], i)))
        })
    })
}

fn validate_changes(rig: &Rig, shape: &Shape) {
    let mut fast = rig.store.revisions(KEY).unwrap();
    let mut slow = rig.store.revisions(KEY).unwrap();
    let original = rig.store.current(KEY).unwrap();
    let mut turns = [0, 1];
    for (step, turn) in [2, 3, 4, 5].into_iter().enumerate() {
        let (outcome, mut updates) = rig.update(&shape.batch(turn));
        let revision = original.revision + step as u64 + 1;
        assert_eq!(outcome.previous.revision + 1, revision);
        assert_eq!(outcome.current.revision, revision);
        assert_eq!(outcome.current.namespace_revision(NS), Some(revision));
        assert_eq!(outcome.touched.len(), shape.paths[0].len());
        assert!(matches_snapshot(&outcome.previous, shape, turns));
        turns[turn % 2] = turn;
        assert!(matches_snapshot(&outcome.current, shape, turns));
        let expected = expected_updates(shape, turn);
        assert_eq!(updates, expected, "exact ordered subscriber notifications");
        updates[0].1.pop();
        assert_ne!(
            updates, expected,
            "dropping one selected value must fail the oracle"
        );
        assert!(fast.has_changed().unwrap());
        assert_eq!(*fast.borrow_and_update(), revision);
        assert!(!fast.has_changed().unwrap());
    }
    assert!(slow.has_changed().unwrap());
    assert_eq!(*slow.borrow_and_update(), original.revision + 4);
    assert!(
        !slow.has_changed().unwrap(),
        "slow readers receive only the latest revision"
    );
    let latest = rig.store.current(KEY).unwrap();
    assert_eq!(latest.revision, *slow.borrow());
    let selected = rig.subscribers.baseline(
        &rig.schemas.read().unwrap(),
        SubscriberId::Plugin(1),
        &latest,
    );
    let latest_values: Vec<_> = [4, 5]
        .into_iter()
        .flat_map(|turn| expected_updates(shape, turn).remove(0).1)
        .collect();
    assert_eq!(
        selected, latest_values,
        "the coalesced revision must carry the latest selected values"
    );
    assert!(matches_snapshot(&original, shape, [0, 1]));
    assert!(
        !matches_snapshot(&original, shape, [2, 1]),
        "skipping the changed bank must fail the snapshot oracle"
    );
}

fn validate_unchanged(rig: &Rig, shape: &Shape) {
    let (outcome, updates) = rig.update(&shape.batch(0));
    // Identical publishes advance the commit revision but must not notify selected-value subscribers.
    assert_eq!(outcome.previous.revision + 1, outcome.current.revision);
    assert!(matches_snapshot(&outcome.current, shape, [0, 1]));
    assert!(updates.is_empty());
    let (_, changed) = rig.update(&shape.batch(2));
    assert_eq!(
        changed,
        expected_updates(shape, 2),
        "same paths with new values must notify"
    );
}

fn validate_budget(rig: &Rig, shape: &Shape) {
    let original = rig.store.current(KEY).unwrap();
    let mut encoded = Vec::new();
    original.namespace(NS).unwrap().write_json(&mut encoded);
    let pad = "x".repeat(BYTE_LIMIT - encoded.len() - ",\"pad\":\"\"".len());
    let boundary = rig
        .commit(&[field("/pad", PublishValueRef::String(&pad))])
        .unwrap()
        .current;
    encoded.clear();
    boundary.namespace(NS).unwrap().write_json(&mut encoded);
    assert_eq!(encoded.len(), BYTE_LIMIT);
    let path = &shape.paths[0][0];
    let longer = shape.value(0, 0) * 10;
    assert!(matches!(
        rig.commit(&[field(path, PublishValueRef::U64(longer))]),
        Err(CommitError::DocumentBudget)
    ));
    assert!(
        Arc::ptr_eq(&boundary, &rig.store.current(KEY).unwrap()),
        "budget failure is atomic"
    );
    assert!(original.get(NS, &Pointer::parse("/pad").unwrap()).is_none());
}

fn validate_cbor(value: &StateValue, shape: &Shape) {
    fn check(value: &StateValue, expected: &serde_json::Value) -> bool {
        let mut bytes = Vec::new();
        value.write_cbor(&mut bytes);
        ciborium::from_reader::<serde_json::Value, _>(bytes.as_slice()).unwrap() == *expected
    }
    let mut expected = serde_json::json!({});
    for (i, path) in shape.paths[0].iter().enumerate() {
        let tokens = path[1..].split('/').skip(1).collect::<Vec<_>>();
        let mut node = &mut expected;
        for &name in &tokens[..tokens.len() - 1] {
            if node[name].is_null() {
                node[name] = serde_json::json!({});
            }
            node = &mut node[name];
        }
        node[tokens[tokens.len() - 1]] = shape.value(0, i).into();
    }
    assert!(check(value, &expected));
    let key = expected.as_object().unwrap().keys().next().unwrap().clone();
    expected.as_object_mut().unwrap().remove(&key);
    assert!(
        !check(value, &expected),
        "a missing CBOR field must fail the semantic oracle"
    );
}

fn corpus_bytes() -> Vec<u8> {
    let mut fixture = MANIFEST.as_bytes().to_vec();
    for corpus in Corpus::BOTH {
        for (id, width, subscribers, _) in CASES {
            let shape = Shape::new(corpus, width, subscribers);
            fixture.extend_from_slice(
                format!(
                    "\n{corpus:?}:{id}:{}:{:?}:{:?}:{}",
                    shape.salt, shape.paths, shape.selectors, shape.schema
                )
                .as_bytes(),
            );
            for turn in 0..6 {
                fixture.extend_from_slice(format!("\n{:?}", shape.batch(turn)).as_bytes());
            }
        }
    }
    fixture
}

fn bench(c: &mut Criterion) {
    opt_corpus::check(
        "state_scale_bench",
        &corpus_bytes(),
        "231d000971f220639b70722dd1877d0bc9c62c6fbe0c8cc94907b31ee8b0cb7d",
    );
    let corpus = Corpus::selected();
    let mut group = c.benchmark_group("state_scale");
    for (id, width, subscribers, case) in CASES {
        group.bench_function(id, |b| {
            let shape = Shape::new(corpus, width, subscribers);
            let rig = Rig::new(&shape);
            match case {
                Case::Changed => {
                    validate_changes(&rig, &shape);
                    let budget_rig = Rig::new(&shape);
                    validate_budget(&budget_rig, &shape);
                    let batches = [2, 3, 0, 1].map(|turn| shape.batch(turn));
                    let mut turn = 0;
                    b.iter(|| {
                        let output = rig.update(black_box(&batches[turn]));
                        turn = (turn + 1) % batches.len();
                        black_box(output);
                    });
                }
                Case::Unchanged => {
                    validate_unchanged(&rig, &shape);
                    let batch = shape.batch(1);
                    b.iter(|| {
                        black_box(rig.update(black_box(&batch)));
                    });
                }
                Case::Cbor => {
                    let image = rig.store.current(KEY).unwrap();
                    let value = image.get(NS, &Pointer::parse("/north").unwrap()).unwrap();
                    validate_cbor(value, &shape);
                    let mut scratch = Vec::new();
                    value.write_cbor(&mut scratch);
                    b.iter(|| {
                        scratch.clear();
                        black_box(value).write_cbor(&mut scratch);
                        black_box(scratch.as_slice());
                    });
                }
            }
        });
    }
    group.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);

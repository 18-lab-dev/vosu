#[path = "../tests/adapter_fixture/mod.rs"]
mod adapter_fixture;
#[path = "support/opt_adapter_input.rs"]
mod opt_adapter_input;
#[cfg(feature = "bench-allocation-counts")]
#[path = "support/opt_allocations.rs"]
mod opt_allocations;
#[path = "support/opt_digest.rs"]
mod opt_digest;

use std::{hint::black_box, sync::Arc};

use bytes::Bytes;
use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use vosu_core::plugin::PluginInstanceId;
use vosu_osu_model::{enums::ClientType, launch::InstanceSettings};
use vosu_osu_state::Delivery;
use vosu_surface::{
    filter::Filter,
    projection::Projection,
    state::{CapturedSelection, SessionTarget},
};

const OFFSET: i64 = 7;
const SCORE: i64 = 18_726;
const HISTORIES: [(&str, usize); 2] = [("empty", 0), ("history_7500", 7_500)];

struct Wire {
    name: &'static str,
    requester: u64,
    history_path: &'static str,
    score_path: Option<&'static str>,
    bytes: [(usize, &'static str); 2],
}

// Baseline wire fingerprints cover key order, float spelling, and omitted/redacted fields.
const WIRES: [Wire; 4] = [
    Wire {
        name: "v1",
        requester: 3,
        history_path: "/gameplay/hits/hitErrorArray",
        score_path: Some("/gameplay/score"),
        bytes: [
            (
                1857,
                "9a0276dbb94d88f1d62c552c815cd6d3fff70be4f090224f2cb131a7d60ab1fe",
            ),
            (
                42094,
                "9498d113b27fa86efb4bbf30b2e845dcc158c1806c6dc57c1939084fe8da3661",
            ),
        ],
    },
    Wire {
        name: "v2",
        requester: 2,
        history_path: "/play/hitErrorArray",
        score_path: Some("/play/score"),
        bytes: [
            (
                3732,
                "6209ccc26e0cc2f7fda4e6d5b80a0f579dde65faef90b86a1a21c1c1aa83d21b",
            ),
            (
                43969,
                "81a6afecd866e6d83efad2d10d57de623e45a1effdaa2152dc274fb5cdb0fff2",
            ),
        ],
    },
    Wire {
        name: "v2_precise",
        requester: 2,
        history_path: "/hitErrors",
        score_path: None,
        bytes: [
            (
                179,
                "a2c0d98305239b61da51a10bb24aa391526f723fa870f8347dcd18d376755632",
            ),
            (
                40416,
                "060fe9219fe8bcf2c719b451a8ba230559dde1a557a04a426255d388c85d5d55",
            ),
        ],
    },
    Wire {
        name: "stream_companion",
        requester: 4,
        history_path: "/hitErrors",
        score_path: Some("/score"),
        bytes: [
            (
                2272,
                "6606d5a66ca40861c236d82c59516cd7760476385b9c53b8ee9d875635be8584",
            ),
            (
                42509,
                "8e8ff18f3b1f3191b1aa23951cf8f7822f48a4f7aa43b333ea35a2e2f5706458",
            ),
        ],
    },
];

fn encode(projection: &dyn Projection<Filter, Bytes>, capture: &CapturedSelection) -> Bytes {
    // A fresh decoded view each time: its own bytes/response cache starts cold.
    projection
        .decode(capture.clone())
        .unwrap()
        .encode(&[])
        .unwrap()
}

fn validate(wire: &Wire, variant: usize, len: usize, bytes: &Bytes) {
    let (expected_len, expected_sha) = wire.bytes[variant];
    let digest = opt_digest::digest(bytes);
    eprintln!(
        "OUTPUT adapter_cold/{}/{} bytes={} sha256={digest}",
        wire.name,
        HISTORIES[variant].0,
        bytes.len()
    );
    assert_eq!(bytes.len(), expected_len);
    assert_eq!(digest, expected_sha);
    let parsed: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    let history: Vec<_> = (0..len)
        .map(|i| opt_adapter_input::delta(i, OFFSET))
        .collect();
    assert!(matches_history(&parsed, wire.history_path, &history));
    if let Some(path) = wire.score_path {
        assert_eq!(
            parsed.pointer(path).and_then(serde_json::Value::as_f64),
            Some(SCORE as f64)
        );
    }
    if wire.score_path.is_none() {
        assert!(
            memchr::memmem::find(bytes, b"private-game-dir").is_none(),
            "precise adapter must not expose the game's internal paths"
        );
    }
    let mut missing = parsed;
    *missing.pointer_mut(wire.history_path).unwrap() = serde_json::Value::Null;
    assert!(
        !matches_history(&missing, wire.history_path, &history),
        "dropping the history field must fail even in the empty case"
    );
}

fn matches_history(payload: &serde_json::Value, path: &str, expected: &[f64]) -> bool {
    payload
        .pointer(path)
        .and_then(serde_json::Value::as_array)
        .is_some_and(|values| {
            values.len() == expected.len()
                && values
                    .iter()
                    .zip(expected)
                    .all(|(v, e)| v.as_f64() == Some(*e))
        })
}

fn bench(c: &mut Criterion) {
    #[cfg(feature = "bench-allocation-counts")]
    assert!(
        std::env::args().any(|arg| arg == "--test"),
        "allocation census builds require --test; use the default build for Criterion timings"
    );
    let mut group = c.benchmark_group("adapter_cold");
    for (index, wire) in WIRES.iter().enumerate() {
        for (variant, (shape, len)) in HISTORIES.into_iter().enumerate() {
            group.bench_function(BenchmarkId::new(wire.name, shape), |b| {
                let mut fixture = adapter_fixture::Fixture::new(ClientType::Stable);
                let publisher = fixture.attach(InstanceSettings {
                    tournament_spectator: false, tournament_ipc_id: None, devserver_endpoint: None,
                }, false, true);
                publisher.publish(opt_adapter_input::snapshot(SCORE, OFFSET, len), Delivery::All).unwrap();
                let projection: Arc<dyn Projection<Filter, Bytes>> = match index {
                    0 => Arc::new(vosu_adapter_gosumemory::provider::Provider),
                    1 => Arc::new(vosu_adapter_upstream::provider::Regular),
                    2 => Arc::new(vosu_adapter_upstream::provider::Precise),
                    3 => fixture.chart.clone(),
                    _ => unreachable!(),
                };
                let capture = fixture.h.host.surface_requester(PluginInstanceId::new(wire.requester)).unwrap().capture(SessionTarget::Focused, &projection.selectors()).unwrap();
                let state = fixture.h.host.state();
                let public = (1..=256).find_map(|i| state.store.current(vosu_core::state::SessionKey(i))).unwrap();
                let path = vosu_core::state::Pointer::parse("/internal/paths/stable/game").unwrap();
                assert_eq!(public.get("vosu.osu", &path), Some(&vosu_core::state::StateValue::String("/not-for-wire/private-game-dir".into())));
                let public_json = public.api_json(&state.registry.read().unwrap());
                assert!(memchr::memmem::find(public_json, b"private-game-dir").is_none(), "the public state audience must not see the authorized adapter's legacy path echo");
                let op = || encode(black_box(projection.as_ref()), black_box(&capture));
                validate(wire, variant, len, &op());
                #[cfg(feature = "bench-allocation-counts")]
                {
                    let (bytes, allocations) = opt_allocations::measure(op);
                    eprintln!("ALLOC adapter_cold/{}/{} bytes={} allocations={allocations}", wire.name, shape, bytes.len());
                }
                b.iter(op);
            });
        }
    }
    group.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);

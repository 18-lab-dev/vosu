#[path = "../tests/adapter_fixture/mod.rs"]
mod adapter_fixture;
#[path = "support/opt_adapter_input.rs"]
mod opt_adapter_input;
#[path = "support/opt_corpus.rs"]
mod opt_corpus;

use std::{
    hint::black_box,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use bytes::Bytes;
use criterion::{Criterion, criterion_group, criterion_main};
use opt_corpus::Corpus;
use tokio::{runtime::Runtime, sync::watch};
use vosu_core::{
    plugin::PluginInstanceId,
    server::websocket::{
        Connection, Outbound, OutboundReceiver, Schema, StateProvider, StateSnapshot, WebSocketHub,
    },
};
use vosu_osu_model::{enums::ClientType, launch::InstanceSettings};
use vosu_osu_state::Delivery;
use vosu_surface::{
    filter::Filter,
    projection::{Projection, ProjectionView},
    state::{CapturedSelection, SessionTarget},
};

const CLIENTS: usize = 100;
const CADENCE: Duration = Duration::from_millis(1);
const CASES: [(&str, Case); 3] = [
    ("plain_100", Case::Plain),
    ("mixed_100", Case::Mixed),
    ("slow_consumer_100", Case::Slow),
];

#[derive(Clone, Copy)]
enum Case {
    Plain,
    Mixed,
    Slow,
}

#[derive(Debug)]
struct Shape {
    scores: [i64; 3],
    offsets: [i64; 3],
    history: usize,
    plans: Vec<Option<usize>>,
    slow: usize,
}

impl Shape {
    fn new(corpus: Corpus, case: Case) -> Self {
        let (scores, offsets, history, shared, stride, slow) = match corpus {
            Corpus::Primary => ([18_726, 29_431, 54_279], [7, 17, 31], 100, 0, 1, 1),
            Corpus::Secondary => ([38_307, 62_219, 75_535], [13, 27, 43], 173, 5, 6, 10),
        };
        let plans = (0..CLIENTS)
            .map(|i| match case {
                Case::Mixed if i >= 75 => Some(shared + (i - 74) * stride),
                Case::Mixed if i >= 50 => Some(shared),
                _ => None,
            })
            .collect();
        Self {
            scores,
            offsets,
            history,
            plans,
            slow: if matches!(case, Case::Slow) { slow } else { 0 },
        }
    }
}

fn tracks(index: usize) -> Vec<Filter> {
    fn nested(field: &str, children: Vec<Filter>) -> Filter {
        Filter::Nested {
            field: field.into(),
            keys: children,
        }
    }
    vec![nested(
        "play",
        vec![
            Filter::Field("score".into()),
            nested("hitErrorArray", vec![Filter::Field(index.to_string())]),
        ],
    )]
}

fn filtered_reference(shape: &Shape, generation: u64, index: usize) -> Bytes {
    let i = generation as usize % shape.scores.len();
    let score = shape.scores[i];
    let value = opt_adapter_input::delta(index, shape.offsets[i]);
    Bytes::from(format!(
        "{{\"play\":{{\"score\":{score},\"hitErrorArray\":{{\"{index}\":{value}}}}}}}"
    ))
}

struct Frame {
    generation: u64,
    capture: CapturedSelection,
    view: OnceLock<Result<Arc<dyn ProjectionView<Filter, Bytes>>, String>>,
}

impl Frame {
    fn new(generation: u64, captures: &[CapturedSelection; 3]) -> Arc<Self> {
        Arc::new(Self {
            generation,
            capture: captures[generation as usize % captures.len()].clone(),
            view: OnceLock::new(),
        })
    }
}

impl StateSnapshot for Frame {
    fn generation(&self) -> u64 {
        self.generation
    }
    fn encode_unfiltered(&self) -> Result<Bytes, String> {
        self.encode_filtered(&[])
    }
    fn encode_filtered(&self, filters: &[Filter]) -> Result<Bytes, String> {
        self.view
            .get_or_init(|| {
                vosu_adapter_upstream::provider::Regular
                    .decode(self.capture.clone())
                    .map_err(|e| e.to_string())
            })
            .as_ref()
            .map_err(Clone::clone)?
            .encode(filters)
    }
}

struct Provider {
    latest: Mutex<Arc<Frame>>,
    event: watch::Sender<u64>,
}
impl Provider {
    fn publish(&self, frame: Arc<Frame>) -> u64 {
        let generation = frame.generation;
        *self.latest.lock().unwrap() = frame;
        self.event.send_replace(generation);
        generation
    }
}
impl StateProvider for Provider {
    fn poll_rate(&self, _: Schema) -> Duration {
        CADENCE
    }
    fn subscribe(&self, _: Schema) -> watch::Receiver<u64> {
        self.event.subscribe()
    }
    fn capture(&self, _: Schema) -> Option<Arc<dyn StateSnapshot>> {
        Some(self.latest.lock().unwrap().clone())
    }
}

fn captures(shape: &Shape) -> [CapturedSelection; 3] {
    let mut fixture = adapter_fixture::Fixture::new(ClientType::Stable);
    let publisher = fixture.attach(
        InstanceSettings {
            tournament_spectator: false,
            tournament_ipc_id: None,
            devserver_endpoint: None,
        },
        false,
        true,
    );
    let requester = fixture
        .h
        .host
        .surface_requester(PluginInstanceId::new(2))
        .unwrap();
    let selectors = vosu_adapter_upstream::provider::Regular.selectors();
    std::array::from_fn(|i| {
        publisher
            .publish(
                opt_adapter_input::snapshot(shape.scores[i], shape.offsets[i], shape.history),
                Delivery::All,
            )
            .unwrap();
        // A resource refresh can own the mailbox, so publish can return
        // before this generation commits. Settle outside the timed dispatch.
        let deadline = Instant::now() + adapter_fixture::host::WAIT;
        while !publisher.settled() {
            assert!(
                Instant::now() < deadline,
                "fixture publication {i} did not settle"
            );
            std::thread::yield_now();
        }
        requester
            .capture(SessionTarget::Focused, &selectors)
            .unwrap()
    })
}

async fn recv(receiver: &mut OutboundReceiver) -> Bytes {
    match tokio::time::timeout(Duration::from_secs(1), receiver.recv())
        .await
        .expect("no frame from the hub before the paused-clock deadline")
    {
        Some(Outbound::Text(bytes)) => bytes,
        other => panic!("expected one state frame, got {other:?}"),
    }
}

type Expected = [Vec<Bytes>; 3];

fn expected(shape: &Shape, captures: &[CapturedSelection; 3], corpus: Corpus) -> Expected {
    const SHA: [[&str; 3]; 2] = [
        [
            "1ae18326db4ffc6f328fb0e4bf326af0f718b40d9f0ac496186cb6dff492e0b5",
            "62cc9d266cf78b94b1d99b04c136e86102bb3fcad34cfc95bd8a49011b9af118",
            "b29a1ef8c26260cca5bba64da12be58e93c53551dfe3e43a065cf526b1f4234c",
        ],
        [
            "5d521e7c47c55c131a1ab9f4b0e374646614505ed794657c70c03ac58e4b5198",
            "08402b0b56c5a0b298e53d5d867502bb4e26bbf8d2aece6d5f505c3db5dcb62c",
            "ffcd283eb09e36fa9990731940f389fe47c6ebb0832cb1f019eda5a901c059c4",
        ],
    ];
    let plain = std::array::from_fn::<_, 3, _>(|i| {
        let bytes = Frame::new(i as u64, captures).encode_unfiltered().unwrap();
        let sha = opt_corpus::digest(&bytes);
        eprintln!(
            "OUTPUT websocket_cpu/{corpus:?}/{i} bytes={} sha256={sha}",
            bytes.len()
        );
        let expected_sha = SHA[usize::from(corpus == Corpus::Secondary)][i];
        assert_eq!(sha, expected_sha, "full regular-v2 wire bytes");
        bytes
    });
    std::array::from_fn(|i| {
        shape
            .plans
            .iter()
            .map(|index| match index {
                Some(index) => filtered_reference(shape, i as u64, *index),
                None => plain[i].clone(),
            })
            .collect()
    })
}

struct Clients {
    connections: Vec<Connection>,
    receivers: Vec<OutboundReceiver>,
    slow: usize,
}

impl Clients {
    async fn drain(
        &mut self,
        start: usize,
        end: usize,
        generation: u64,
        expected: Option<&Expected>,
    ) {
        for i in start..end {
            let bytes = recv(&mut self.receivers[i]).await;
            if let Some(all) = expected {
                assert_eq!(
                    bytes,
                    all[generation as usize % all.len()][i],
                    "client {i}, generation {generation}"
                );
            }
            black_box(bytes);
        }
    }

    fn ack(&self, start: usize, end: usize) {
        for conn in &self.connections[start..end] {
            conn.write_completed();
        }
    }

    async fn dispatch(
        &mut self,
        provider: &Provider,
        frames: impl IntoIterator<Item = Arc<Frame>>,
        expected: Option<&Expected>,
    ) {
        let mut last = None;
        for (step, frame) in frames.into_iter().enumerate() {
            let generation = provider.publish(frame);
            tokio::time::advance(CADENCE).await;
            self.drain(
                if step == 0 { 0 } else { self.slow },
                CLIENTS,
                generation,
                expected,
            )
            .await;
            self.ack(self.slow, CLIENTS);
            last = Some(generation);
        }
        if self.slow != 0 {
            if expected.is_some() {
                assert!(
                    self.receivers[..self.slow]
                        .iter_mut()
                        .all(|rx| rx.try_recv().is_none()),
                    "a pending write cannot queue another state frame"
                );
            }
            self.ack(0, self.slow);
            self.drain(0, self.slow, last.unwrap(), expected).await;
            self.ack(0, self.slow);
        }
    }
}

fn runtime() -> Runtime {
    // One scheduler thread, no Tokio worker pool and no real clock/socket wait.
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .unwrap()
}

fn corpus_bytes() -> Vec<u8> {
    let mut bytes = format!("clients={CLIENTS};cadence_ns={}", CADENCE.as_nanos()).into_bytes();
    for corpus in Corpus::BOTH {
        for (id, case) in CASES {
            let shape = Shape::new(corpus, case);
            bytes.extend_from_slice(format!("\n{corpus:?}:{id}:{shape:?}").as_bytes());
            for offset in shape.offsets {
                for i in 0..shape.history {
                    bytes.extend_from_slice(
                        &opt_adapter_input::delta(i, offset).to_bits().to_le_bytes(),
                    );
                }
            }
        }
    }
    bytes
}

fn bench(c: &mut Criterion) {
    let corpus = opt_corpus::select(
        "websocket_fanout_bench",
        &corpus_bytes(),
        "f09b76b7ac5da2174b47cfa28c10e33a33ec8c30be2967fa14773c9a03053515",
    );
    let mut group = c.benchmark_group("websocket_cpu");
    for (id, case) in CASES {
        group.bench_function(id, |b| {
            let shape = Shape::new(corpus, case);
            let captures = captures(&shape);
            let expected = expected(&shape, &captures, corpus);
            assert_ne!(
                expected[0][0], expected[1][0],
                "a stale generation must not satisfy the wire oracle"
            );
            let provider = Arc::new(Provider {
                latest: Mutex::new(Frame::new(0, &captures)),
                event: watch::channel(0).0,
            });
            let hub = WebSocketHub::new(Schema::V2, provider.clone());
            let (connections, receivers) = shape
                .plans
                .iter()
                .map(|plan| {
                    let (conn, rx) = hub.connect();
                    if let Some(index) = plan {
                        conn.set_filters(tracks(*index));
                    }
                    (conn, rx)
                })
                .unzip();
            let mut clients = Clients {
                connections,
                receivers,
                slow: shape.slow,
            };
            assert_eq!(hub.client_count(), CLIENTS);
            let runtime = runtime();
            let runner = runtime.spawn({
                let hub = hub.clone();
                async move { hub.run().await }
            });
            let steps = if shape.slow == 0 { 1 } else { 3 };
            let mut generation = 0;
            let mut make_frames = || {
                let start = generation + 1;
                generation += steps;
                // Fixture frame construction and the captured bus selection are not timed.
                (start..=generation)
                    .map(|g| Frame::new(g, &captures))
                    .collect::<Vec<_>>()
            };
            runtime.block_on(async {
                clients.drain(0, CLIENTS, 0, Some(&expected)).await;
                clients.ack(0, CLIENTS);
                for _ in 0..3 {
                    clients
                        .dispatch(&provider, make_frames(), Some(&expected))
                        .await;
                }
            });
            b.iter_custom(|iters| {
                let mut elapsed = Duration::ZERO;
                for _ in 0..iters {
                    let frames = make_frames();
                    let start = Instant::now();
                    runtime.block_on(clients.dispatch(&provider, frames, None));
                    elapsed += start.elapsed();
                }
                elapsed
            });
            hub.shutdown();
            runtime.block_on(runner).unwrap();
            assert_eq!(hub.client_count(), 0);
        });
    }
    group.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);

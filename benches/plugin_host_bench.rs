//! A pre-encoded 64-field publication through the real plugin ABI host and
//! state store, delivered to one public API subscriber.

use std::hint::black_box;
use std::sync::mpsc::Receiver;
use std::time::Instant;

use criterion::{Criterion, criterion_group, criterion_main};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use vosu_core::api::{ApiPlan, ApiSubscription, SessionTarget};
use vosu_core::state::{SessionKey, StateValue};
use vosu_plugin_api::{
    HostServices, PublishBatchWriter, PublishValueRef, vosu_opcode, vosu_status,
};
use vosu_plugin_testkit::publisher::{self, LiveHost, PublisherEvent};

#[path = "../tests/api_v1/support.rs"]
#[expect(dead_code, reason = "Only the real API test host is needed here")]
mod harness;

// The real host reserves the plugin-only `/internal` audience for this
// official namespace. Only this temporary host sees the synthetic schema.
const ID: &str = "vosu.osu";
const FIELD_COUNT: usize = 64;
const HIDDEN: usize = FIELD_COUNT - 1;
const START: [u64; 2] = [1000, 2000];
// Compact UTF-8 JSON objects in ascending field order, generated from the
// expected field names/integers independently of the plugin and host.
const PUBLIC: [&str; 2] = [
    "c7bd909ff4a47074f8f664559458504df349d9c9ac1c2a6151a5086f7d9e4334",
    "1a0e8171d3f2aa8a194088b188d682d58aa42d191a6fe9067959eb787d80c03a",
];
const FULL: [&str; 2] = [
    "9b95000fd1946c7e9568194455ef489b12ac473508ab173d554397ba7f5e0051",
    "f27b33b44f7b249c1053e5084b094827c73ee01d8c4471fb94956650c8884458",
];

fn field(i: usize) -> String {
    format!("field_{i:02}")
}

fn schema() -> String {
    let mut properties: Map<String, Value> = (0..HIDDEN)
        .map(|i| {
            (
                field(i),
                json!({
                    "type": "integer",
                    "x-sampling-lane": {"lane": "regular", "activity": "always"}
                }),
            )
        })
        .collect();
    properties.insert(
        "internal".into(),
        json!({
            "type": "object",
            "x-visibility": "plugins",
            "additionalProperties": false,
            "properties": {"sentinel": {"type": "integer"}}
        }),
    );
    json!({
        "title": ID, "version": "1.0.0", "type": "object",
        "additionalProperties": false, "properties": properties,
    })
    .to_string()
}

fn payload(handle: u64, start: u64, omit: Option<usize>) -> Vec<u8> {
    let mut writer = PublishBatchWriter::new();
    writer.begin(handle);
    for i in 0..FIELD_COUNT {
        if omit != Some(i) {
            let path = if i == HIDDEN {
                "/internal/sentinel".into()
            } else {
                format!("/{}", field(i))
            };
            writer.push(ID, &path, PublishValueRef::U64(start + i as u64));
        }
    }
    let mut bytes = Vec::new();
    writer.finish_into(&mut bytes).unwrap();
    bytes
}

fn hash(value: &StateValue) -> String {
    let mut bytes = Vec::new();
    value.write_json(&mut bytes);
    Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

struct Fixture {
    subscription: ApiSubscription,
    plugin: LiveHost,
    frames: [Vec<u8>; 2],
    current: usize,
    session: String,
    key: SessionKey,
    _events: Receiver<PublisherEvent>,
    harness: harness::Harness,
}

impl Fixture {
    fn new() -> Self {
        let mut harness = harness::Harness::new();
        let manifest = format!(
            "{}\nconcurrent_dispatch=true\n[match]\nprocess_names=['{ID}']\n\
             [[provides]]\nid='game:fixture'\nversion='*'\n\
             [[provides]]\nid='field:{ID}'\nversion='1.0.0'\nschema='state.json'\n",
            harness::manifest(ID)
        );
        publisher::register_manifest(ID, &manifest);
        let events = publisher::register(ID);
        harness.load(&manifest, &[&schema()], &[], publisher::vosu_plugin_vtable);
        harness.host.process_appeared(harness::record(991_064, ID));
        let deadline = Instant::now() + harness::WAIT;
        let handle = loop {
            if let PublisherEvent::Attached { handle } = events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("fixture session must attach")
            {
                break handle;
            }
        };
        let plan = ApiPlan::new(&[format!("/{ID}")]).unwrap();
        let subscription = harness
            .host
            .api_state_source()
            .subscribe(SessionTarget::Active, plan)
            .unwrap();
        let session = harness.id();
        let mut fixture = Self {
            subscription,
            plugin: publisher::host_services(ID),
            frames: START.map(|start| payload(handle, start, None)),
            current: 1,
            session,
            key: SessionKey(handle),
            _events: events,
            harness,
        };
        fixture.assert_sensitive(handle);
        fixture
    }

    fn send(&self, payload: &[u8]) {
        assert_eq!(
            self.plugin
                .send_flat(vosu_opcode::VOSU_OP_PUBLISH_BATCH, 0, 0, payload),
            vosu_status::VOSU_OK
        );
    }

    fn consume(&mut self) {
        assert!(
            self.subscription.updates.has_changed().unwrap(),
            "commit must deliver a new notification"
        );
        drop(black_box(self.subscription.updates.borrow_and_update()));
    }

    fn step(&mut self) {
        self.current ^= 1;
        self.send(black_box(&self.frames[self.current]));
        self.consume();
    }

    fn revisions(&self) -> (u64, u64) {
        (
            self.harness
                .host
                .state()
                .store
                .current(self.key)
                .unwrap()
                .revision,
            self.subscription.current().revision,
        )
    }

    fn public_hash(&self) -> String {
        let update = self.subscription.current();
        assert_eq!(update.session.as_deref(), Some(self.session.as_str()));
        assert!(!update.ended && update.error.is_none());
        let [Some(public)] = update.values.as_slice() else {
            panic!("expected one published namespace");
        };
        assert!(public.get(&["internal"]).is_none(), "hidden field leaked");
        hash(public)
    }

    fn assert_output(&self) {
        assert_eq!(self.public_hash(), PUBLIC[self.current]);
        let state = self.harness.host.state().store.current(self.key).unwrap();
        assert_eq!(hash(state.namespace(ID).unwrap()), FULL[self.current]);
    }

    fn assert_sensitive(&mut self, handle: u64) {
        self.step();
        self.assert_output();
        let before = self.revisions();
        self.step();
        self.assert_output();
        assert_eq!(self.revisions(), (before.0 + 1, before.1 + 1));

        // Real host delivery of an incomplete batch retains the previous
        // value of that field. The same payload checker must reject it.
        self.send(&payload(handle, START[0], Some(HIDDEN - 1)));
        self.consume();
        assert_ne!(
            self.public_hash(),
            PUBLIC[0],
            "dropping a changed field must fail the oracle"
        );
        self.step();
        self.assert_output();

        self.send(&self.frames[self.current]);
        assert!(
            !self.subscription.updates.has_changed().unwrap(),
            "a repeated payload must not satisfy the notification check"
        );
        // The store may count the repeated commit without delivering it;
        // align the two independent revision baselines before timing.
        self.step();
        self.assert_output();
    }
}

fn bench(c: &mut Criterion) {
    let mut fixture = None;
    c.benchmark_group("plugin_host")
        .bench_function("state_commit_64_fields", |b| {
            let fixture = fixture.get_or_insert_with(Fixture::new);
            b.iter_custom(|iterations| {
                let before = fixture.revisions();
                let start = Instant::now();
                for _ in 0..iterations {
                    fixture.step();
                }
                let elapsed = start.elapsed();
                assert_eq!(
                    fixture.revisions(),
                    (before.0 + iterations, before.1 + iterations)
                );
                fixture.assert_output();
                elapsed
            });
        });
}
criterion_group!(benches, bench);
criterion_main!(benches);

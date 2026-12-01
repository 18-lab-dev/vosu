use super::tests::{
    OFFICIAL, Plaintext, Server, catalog, plan, plugin, prerequisites, record, sha, zip,
};
use super::*;
use crate::catalog::plans::{CatalogJob, PlanRegistry};
use crate::migration::{
    IntentStatus, load_journal, save_journal, tests_intents::seed_legacy_runtime,
};
use crate::runtime::catalog_migration::MigrationRuntime;
use serde_json::{Value, json};
use std::fs;

const PREVIEW_INTENT: &str = "tool:18-lab-dev/vosu-tools:map-preview";
const PREVIEW_AF2: &str = "af2:map-preview:map-preview-v2";
const LIBRARY_AF2: &str = "af2:lazer-library:vosu.tools.lazer-library";
const LIBRARY: &str = "vosu.tools.lazer-library";

struct Probe {
    data: std::path::PathBuf,
    loaded_with: Mutex<Vec<Vec<u8>>>,
}

struct Handoff {
    probe: Arc<Probe>,
    migration: MigrationRuntime,
}

impl RuntimeHandoff for Handoff {
    fn migration(&self) -> Option<&dyn MigrationHandoff> {
        Some(&self.migration)
    }

    fn load_plugin(self: Arc<Self>, request: LoadRequest) -> HandoffFuture<'static, LoadStatus> {
        assert_eq!(request.record.id, LIBRARY);
        let bytes = fs::read(
            self.probe
                .data
                .join("plugins")
                .join(LIBRARY)
                .join("library.db"),
        )
        .expect("AF.2 data must be visible before the first plugin start");
        self.probe.loaded_with.lock().unwrap().push(bytes);
        Box::pin(async { LoadStatus::Loaded })
    }

    fn rescan_web(&self) -> HandoffFuture<'_, ()> {
        Box::pin(async {})
    }
}

struct Fixture {
    root: tempfile::TempDir,
    layout: InstallLayout,
    server: Server,
    probe: Arc<Probe>,
}

impl Fixture {
    async fn new(legacy: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let base = root.path();
        let layout = InstallLayout::new(
            base.join("catalog"),
            base.join("catalog/plugins"),
            base.join("tools"),
            base.join("overlays"),
            base.join("downloads"),
        )
        .unwrap();
        seed_legacy_runtime(&base.join("config"), base, &[legacy]);
        let probe = Arc::new(Probe {
            data: base.to_path_buf(),
            loaded_with: Mutex::new(Vec::new()),
        });
        Self {
            root,
            layout,
            server: Server::start().await,
            probe,
        }
    }

    fn config(&self) -> std::path::PathBuf {
        self.root.path().join("config")
    }

    fn executor(&self) -> InstallExecutor {
        InstallExecutor::new(
            Arc::new(InstalledStore::open(self.layout.clone()).unwrap()),
            Arc::new(Plaintext(PublicPackageTransport::new(self.server.client()))),
            Arc::new(Handoff {
                probe: self.probe.clone(),
                migration: MigrationRuntime::open(&self.config(), None),
            }),
            Arc::new(|| Some((SourceGeneration(1), vec![record(OFFICIAL, true)]))),
            tokio::runtime::Handle::current(),
        )
    }

    fn status(&self, id: &str) -> IntentStatus {
        load_journal(&self.config())
            .unwrap()
            .unwrap()
            .pending_intents
            .into_iter()
            .find(|intent| intent.intent_id == id)
            .unwrap()
            .status
    }

    fn prefs(&self) -> Value {
        serde_json::from_slice(&fs::read(self.config().join("tools/state.json")).unwrap()).unwrap()
    }
}

async fn install(executor: &InstallExecutor, plan: PinnedPlan) -> CatalogJob {
    let registry = PlanRegistry::new();
    let view = registry.insert(plan).unwrap();
    let response = registry
        .confirm(&view.plan_id, &[], prerequisites, executor)
        .unwrap();
    executor.wait_idle().await;
    registry.job(&response.job_id).unwrap()
}

#[tokio::test]
async fn migration_web_plan_authorizes_only_its_legacy_dir_and_recovers_the_committed_move() {
    let fixture = Fixture::new("map-preview").await;
    let old = fixture.layout.tools.join("map-preview");
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join("tool.toml"), b"1.x package").unwrap();
    fs::write(
        fixture.config().join("tools/settings/map-preview.json"),
        br#"{"show_bar":false,"unlisted":"keep only in legacy file"}"#,
    )
    .unwrap();
    let mut journal = load_journal(&fixture.config()).unwrap().unwrap();
    for intent in &mut journal.pending_intents {
        if intent.intent_id == PREVIEW_INTENT {
            intent.resolved_target_id = Some("map-preview-v2".into());
        }
    }
    save_journal(&fixture.config(), &mut journal).unwrap();
    let tool = json!({
        "id": "map-preview-v2", "name": "Map preview", "host": "^2", "version": "1.0.0",
        "replaces": ["map-preview"],
    });
    let mut manifest = tool.clone();
    manifest["manifest_version"] = json!(1);
    manifest["kind"] = json!("tool");
    manifest["ui"] = json!({"root": "web"});
    let package = zip(&[
        (
            "manifest.toml",
            toml::to_string(&manifest).unwrap().as_bytes(),
        ),
        ("web/index.html", b"<!doctype html>"),
    ]);
    let mut tool = tool;
    tool["packages"] = json!({"any": {"url":fixture.server.url("/tool.zip"), "sha256":sha(&package), "size":package.len()}});
    fixture.server.serve("/tool.zip", package);
    let catalog = catalog(&[], &[tool]);
    let plan = || {
        plan(
            &catalog,
            &record(OFFICIAL, true),
            PackageKind::Tool,
            "map-preview-v2",
        )
    };
    let executor = fixture.executor();
    let plain = install(&executor, plan()).await;
    assert!(
        plain
            .error
            .unwrap()
            .contains("map-preview is installed and named in replaces")
    );
    assert!(!fixture.layout.tools.join("map-preview-v2").exists());
    assert_eq!(fixture.prefs()["map-preview"]["enabled"], false);

    executor.inject(Faults {
        crash: Some(commit::FaultPoint::RecordsPublished),
        fail: None,
    });
    let interrupted = install(&executor, plan().for_migration(PREVIEW_INTENT.into())).await;
    assert_eq!(interrupted.error.as_deref(), Some("simulated crash"));
    assert_eq!(
        fixture.status(PREVIEW_INTENT),
        IntentStatus::Installing { generation: 1 }
    );
    assert!(fixture.prefs().get("map-preview-v2").is_none());
    drop(executor);

    let reopened = fixture.executor();
    let reports = reopened.load_committed().await;
    assert_eq!(reports[0].status, LoadStatus::WebRescanned);
    assert_eq!(fixture.status(PREVIEW_INTENT), IntentStatus::Completed);
    assert_eq!(fixture.status(PREVIEW_AF2), IntentStatus::Completed);
    let prefs = fixture.prefs();
    assert!(prefs.get("map-preview").is_none());
    assert_eq!(prefs["map-preview-v2"]["enabled"], false);
    assert_eq!(prefs["map-preview-v2"]["trusted"], true);
    assert_eq!(prefs["map-preview-v2"]["autostart"], true);
    assert_eq!(fs::read(old.join("tool.toml")).unwrap(), b"1.x package");
    let settings: Value = serde_json::from_slice(
        &fs::read(fixture.config().join("tools/settings/map-preview-v2.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(settings, json!({"show_bar": false}));
    assert!(
        fixture
            .config()
            .join("tools/settings/map-preview.json")
            .is_file()
    );
}

#[tokio::test]
async fn af2_copies_once_before_start_and_resumes_a_committed_install_after_a_crash() {
    for crash in [false, true] {
        let fixture = Fixture::new("lazer-library").await;
        let src = fixture.root.path().join("tool-data/lazer-library");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("library.db"), b"legacy library").unwrap();
        let mut library = plugin(LIBRARY, "1.0.0", "in-process", json!([]));
        library.publish(&fixture.server, "/library.zip");
        let catalog = catalog(&[&library], &[]);
        let executor = fixture.executor();
        if crash {
            executor.inject(Faults {
                crash: Some(commit::FaultPoint::RecordsPublished),
                fail: None,
            });
        }
        let job = install(
            &executor,
            plan(
                &catalog,
                &record(OFFICIAL, true),
                PackageKind::Plugin,
                LIBRARY,
            ),
        )
        .await;
        if crash {
            assert_eq!(job.error.as_deref(), Some("simulated crash"));
            assert!(fixture.probe.loaded_with.lock().unwrap().is_empty());
            assert_eq!(fixture.status(LIBRARY_AF2), IntentStatus::Pending);
            assert_eq!(
                fixture.executor().load_committed().await[0].status,
                LoadStatus::Loaded
            );
        } else {
            assert_eq!(job.status, "completed", "{:?}", job.error);
        }
        assert_eq!(
            &*fixture.probe.loaded_with.lock().unwrap(),
            &[b"legacy library".to_vec()]
        );
        assert_eq!(fixture.status(LIBRARY_AF2), IntentStatus::Completed);
        assert!(fixture.prefs().get("lazer-library").is_none());
        assert_eq!(fs::read(src.join("library.db")).unwrap(), b"legacy library");
        fs::write(src.join("library.db"), b"edited legacy library").unwrap();
        let generation = load_journal(&fixture.config()).unwrap().unwrap().generation;
        assert_eq!(
            fixture.executor().load_committed().await[0].status,
            LoadStatus::Loaded
        );
        assert_eq!(
            &*fixture.probe.loaded_with.lock().unwrap(),
            &[b"legacy library".to_vec(), b"legacy library".to_vec()]
        );
        assert_eq!(
            load_journal(&fixture.config()).unwrap().unwrap().generation,
            generation
        );
    }
}

#[tokio::test]
async fn af2_collision_keeps_both_sides_and_still_hands_off_the_plugin() {
    let fixture = Fixture::new("lazer-library").await;
    let src = fixture.root.path().join("tool-data/lazer-library");
    let dst = fixture.root.path().join("plugins").join(LIBRARY);
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();
    fs::write(src.join("library.db"), b"1.x library").unwrap();
    fs::write(dst.join("library.db"), b"2.0 library").unwrap();
    let mut library = plugin(LIBRARY, "1.0.0", "in-process", json!([]));
    library.publish(&fixture.server, "/library.zip");
    let executor = fixture.executor();
    let job = install(
        &executor,
        plan(
            &catalog(&[&library], &[]),
            &record(OFFICIAL, true),
            PackageKind::Plugin,
            LIBRARY,
        ),
    )
    .await;
    assert_eq!(job.status, "completed", "{:?}", job.error);
    assert_eq!(executor.load_reports()[0].status, LoadStatus::Loaded);
    assert_eq!(
        &*fixture.probe.loaded_with.lock().unwrap(),
        &[b"2.0 library".to_vec()]
    );
    assert_eq!(fs::read(src.join("library.db")).unwrap(), b"1.x library");
    assert_eq!(fixture.prefs()["lazer-library"]["official"], true);
    assert_eq!(
        fixture.status(LIBRARY_AF2),
        IntentStatus::Collision {
            path_hint: format!("plugins/{LIBRARY}")
        }
    );
    let summary = crate::migration::load_migration_summary(&fixture.config()).unwrap();
    assert_eq!(summary.intents[0].status["state"], "collision");
    assert!(summary.intents[0].target_id.is_none());
}

use super::tests::{
    OFFICIAL, Plaintext, Server, TARGET, catalog, plan, plugin, prerequisites, record, sha, zip,
};
use super::*;
use crate::catalog::plans::{CatalogJob, PlanRegistry};
use crate::migration::{
    IntentStatus, load_journal, save_journal, tests_intents::seed_legacy_runtime,
};
use crate::plugin::settings::{PluginSettingsStore, SettingsStorage};
use crate::runtime::catalog_migration::MigrationRuntime;
use crate::tools::backend_owner::{BackendOwner, BackendOwnerStore};
use serde_json::{Value, json};
use std::fs;
use vosu_plugin_api::catalog::Catalog;

const PREVIEW_INTENT: &str = "tool:18-lab-dev/vosu-tools:map-preview";
const PREVIEW_AF2: &str = "af2:map-preview:map-preview-v2";
const LIBRARY_AF2: &str = "af2:lazer-library:vosu.tools.lazer-library";
const LIBRARY: &str = "vosu.tools.lazer-library";
const UNRELATED: &str = "acme.unrelated";

struct Probe {
    data: std::path::PathBuf,
    loaded_with: Mutex<Vec<Vec<u8>>>,
    resumed: Mutex<Vec<String>>,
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
        if request.record.id == UNRELATED {
            return Box::pin(async { LoadStatus::Loaded });
        }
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

    fn stop_process(&self, id: &str) -> Result<bool, String> {
        assert_eq!(id, UNRELATED);
        // Fail journal recovery only after the previous process has stopped.
        let config = self.probe.data.join("config");
        fs::write(crate::migration::journal_path(&config), b"{").unwrap();
        Ok(true)
    }

    fn resume_process(&self, id: &str) {
        self.probe.resumed.lock().unwrap().push(id.to_owned());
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
            resumed: Mutex::new(Vec::new()),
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

fn preview_plan(fixture: &Fixture) -> impl Fn() -> PinnedPlan {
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
    move || {
        plan(
            &catalog,
            &record(OFFICIAL, true),
            PackageKind::Tool,
            "map-preview-v2",
        )
    }
}

#[tokio::test]
async fn migration_web_plan_authorizes_only_its_legacy_dir_and_recovers_the_committed_move() {
    let fixture = Fixture::new("map-preview").await;
    let plan = preview_plan(&fixture);
    let old = fixture.layout.tools.join("map-preview");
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

    let document = reopened.shared.store.snapshot();
    commit_removal(
        &fixture.layout,
        &document,
        &[(InstalledKind::Tool, "map-preview-v2".into())],
        Faults::default(),
    )
    .unwrap();
    assert!(!fixture.layout.tools.join("map-preview-v2").exists());
    let legacy = fixture.config().join("tools/settings/map-preview.json");
    let settings = fixture.config().join("tools/settings/map-preview-v2.json");
    fs::write(legacy, br#"{"show_bar":true}"#).unwrap();
    fs::write(&settings, br#"{"show_bar":false,"note_speed":3}"#).unwrap();
    let generation = load_journal(&fixture.config()).unwrap().unwrap().generation;
    let reinstalled = install(&fixture.executor(), plan()).await;
    assert_eq!(reinstalled.status, "completed", "{:?}", reinstalled.error);
    assert_eq!(
        fs::read(settings).unwrap(),
        br#"{"show_bar":false,"note_speed":3}"#
    );
    assert_eq!(
        load_journal(&fixture.config()).unwrap().unwrap().generation,
        generation
    );
}

#[tokio::test]
async fn migration_recovery_uses_the_successor_after_unrelated_approval_publications() {
    for (fault, cause_collision) in [
        (commit::FaultPoint::RecordsPublished, false),
        (commit::FaultPoint::JournalPublished, false),
        (commit::FaultPoint::RecordsPublished, true),
    ] {
        let fixture = Fixture::new("map-preview").await;
        let executor = fixture.executor();
        let mut other = plugin(UNRELATED, "1.0.0", "process", json!([]));
        other.publish(&fixture.server, "/other.zip");
        let other_plan = plan(
            &catalog(&[&other], &[]),
            &record(OFFICIAL, true),
            PackageKind::Plugin,
            UNRELATED,
        );
        let job = install(&executor, other_plan).await;
        assert_eq!(job.status, "completed", "{:?}", job.error);

        executor.inject(Faults {
            crash: Some(fault),
            fail: None,
        });
        let interrupted = preview_plan(&fixture)().for_migration(PREVIEW_INTENT.into());
        let job = install(&executor, interrupted).await;
        assert_eq!(job.error.as_deref(), Some("simulated crash"));
        assert_eq!(
            fixture.status(PREVIEW_INTENT),
            IntentStatus::Installing { generation: 2 }
        );
        drop(executor);

        let store = InstalledStore::open(fixture.layout.clone()).unwrap();
        let digests = store.plugin(UNRELATED).unwrap().process_digests.unwrap();
        store.approve_process(UNRELATED, digests).unwrap();
        store.clear_approvals(&[UNRELATED]).unwrap();
        assert!(store.generation() > 2);
        if cause_collision {
            let mut prefs = fixture.prefs();
            prefs["map-preview-v2"] = json!({"enabled": true, "trusted": false});
            fs::write(fixture.config().join("tools/state.json"), prefs.to_string()).unwrap();
        }
        let reports = fixture.executor().load_committed().await;
        assert!(
            reports
                .iter()
                .any(|report| report.id == UNRELATED && report.status == LoadStatus::Loaded)
        );
        let successor = reports.iter().find(|report| report.id == "map-preview-v2");
        match (fault, cause_collision) {
            (_, true) => {
                assert!(matches!(successor.unwrap().status, LoadStatus::Failed(_)));
                assert_eq!(
                    fixture.status(PREVIEW_INTENT),
                    IntentStatus::Installing { generation: 2 }
                );
                assert_eq!(fixture.prefs()["map-preview-v2"]["enabled"], true);
            }
            (commit::FaultPoint::RecordsPublished, false) => {
                assert_eq!(successor.unwrap().status, LoadStatus::WebRescanned);
                assert_eq!(fixture.status(PREVIEW_INTENT), IntentStatus::Completed);
                assert_eq!(fixture.prefs()["map-preview-v2"]["enabled"], false);
            }
            _ => {
                assert!(successor.is_none());
                assert_eq!(fixture.status(PREVIEW_INTENT), IntentStatus::Pending);
                assert_eq!(fixture.prefs()["map-preview"]["enabled"], false);
            }
        }
    }
}

#[tokio::test]
async fn rollback_resumes_the_stopped_process_even_if_migration_recovery_fails() {
    let fixture = Fixture::new("map-preview").await;
    let executor = fixture.executor();
    let build_plan = |version: &str| {
        let mut package = plugin(UNRELATED, version, "process", json!([]));
        package.publish(&fixture.server, "/other.zip");
        plan(
            &catalog(&[&package], &[]),
            &record(OFFICIAL, true),
            PackageKind::Plugin,
            UNRELATED,
        )
    };
    let job = install(&executor, build_plan("1.0.0")).await;
    assert_eq!(job.status, "completed", "{:?}", job.error);
    executor.inject(Faults {
        crash: None,
        fail: Some(commit::FaultPoint::DirectoryMoved(0)),
    });
    let job = install(&executor, build_plan("1.1.0")).await;
    assert_eq!(
        job.error.as_deref(),
        Some("filesystem operation failed: injected fault")
    );
    assert_eq!(&*fixture.probe.resumed.lock().unwrap(), &[UNRELATED]);
    let reopened = InstalledStore::open(fixture.layout.clone()).unwrap();
    assert_eq!(reopened.plugin(UNRELATED).unwrap().version, "1.0.0");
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

const PRACTICE_INTENT: &str = "tool:18-lab-dev/vosu-tools:practice";
const PRACTICE_AF2: &str = "af2:practice:practice-v2";

/// The one-package 2.0 practice tool, or an earlier one that is only a page.
fn practice(fixture: &Fixture, version: &str, backend: bool) -> PinnedPlan {
    let mut manifest = format!(
        "kind = \"tool\"\nmanifest_version = 1\nid = \"practice-v2\"\nname = \"Practice\"\n\
         version = \"{version}\"\nhost = \"^2\"\nreplaces = [\"practice\"]\n[ui]\nroot = \"web\"\n"
    );
    let mut files = vec![("web/index.html", &b"<!doctype html>"[..])];
    let mut entry = json!({"id":"practice-v2","name":"Practice","version":version,"host":"^2",
        "replaces":["practice"]});
    let mut package = json!({"url":fixture.server.url("/practice.zip")});
    if backend {
        manifest += &format!(
            "[backend]\nroot = \"backend\"\nabi_version = 1\n\
             settings_schema = \"settings.schema.json\"\n\
             [backend.targets.{TARGET}]\nlibrary = \"lib/practice.so\"\n"
        );
        files.push(("backend/lib/practice.so", b"native"));
        files.push((
            "backend/settings.schema.json",
            br#"[{"uniqueID":"lead_in_ms","type":"number","title":"Lead-in","value":1000}]"#,
        ));
        let root = tempfile::tempdir().unwrap();
        for (name, bytes) in &files {
            let path = root.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        let PackageManifest::Tool(tool) = PackageManifest::parse(&manifest).unwrap() else {
            unreachable!()
        };
        let digest = tool.backend.unwrap();
        let digest = digest.digest(root.path(), "practice-v2", TARGET).unwrap();
        package["backend_sha256"] = json!(installed::hex(&digest.backend_sha256));
        entry["backend"] = json!({"actions":[]});
    }
    files.insert(0, ("manifest.toml", manifest.as_bytes()));
    let archive = zip(&files);
    package["sha256"] = json!(sha(&archive));
    package["size"] = json!(archive.len());
    fixture.server.serve("/practice.zip", archive);
    entry["packages"] = json!({if backend { TARGET } else { "any" }: package});
    let catalog = json!({"catalog_version":2,"name":"S7","published":"now","tools":[entry]});
    plan(
        &Catalog::parse(&catalog.to_string()).unwrap(),
        &record(OFFICIAL, true),
        PackageKind::Tool,
        "practice-v2",
    )
}

/// 1.x practice with one copy and one changed setting.
async fn legacy_practice() -> Fixture {
    let fixture = Fixture::new("practice").await;
    let data = fixture.root.path().join("tool-data/practice");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("index.json"), b"1.x index").unwrap();
    fs::write(
        fixture.config().join("tools/settings/practice.json"),
        br#"{"lead_in_ms":2500}"#,
    )
    .unwrap();
    let mut journal = load_journal(&fixture.config()).unwrap().unwrap();
    for intent in &mut journal.pending_intents {
        intent.resolved_target_id = Some("practice-v2".into());
    }
    save_journal(&fixture.config(), &mut journal).unwrap();
    fixture
}

impl Fixture {
    fn waits(&self, origin: &BackendOwner) -> bool {
        MigrationRuntime::open(&self.config(), None)
            .pending_transfer("practice-v2", origin)
            .is_some()
    }

    /// The backend's index, its settings and their owner.
    fn practice_state(&self) -> (Option<Vec<u8>>, Value, Option<BackendOwner>) {
        let config = self.config();
        let stored = PluginSettingsStore::open(&config);
        (
            fs::read(self.root.path().join("tool-data/practice-v2/index.json")).ok(),
            Value::Object(stored.load("tool.practice-v2").unwrap()),
            BackendOwnerStore::open(&config.join("tools"))
                .owner("practice-v2")
                .unwrap(),
        )
    }
}

fn from_catalog(source: &str) -> BackendOwner {
    BackendOwner::Catalog {
        source: record(source, true).identity,
    }
}

#[tokio::test]
async fn a_backend_waits_until_its_1x_data_settings_and_owner_are_in_place() {
    for crash in [false, true] {
        let fixture = legacy_practice().await;
        assert!(fixture.waits(&from_catalog(OFFICIAL)));
        // Neither of these ever gets the 1.x data, so neither may wait for it.
        assert!(!fixture.waits(&BackendOwner::Local {}));
        assert!(!fixture.waits(&from_catalog("acme/tools")));

        let executor = fixture.executor();
        if crash {
            executor.inject(Faults {
                crash: Some(commit::FaultPoint::RecordsPublished),
                fail: None,
            });
        }
        let plan = practice(&fixture, "1.0.0", true).for_migration(PRACTICE_INTENT.into());
        let job = install(&executor, plan).await;
        if crash {
            assert_eq!(job.error.as_deref(), Some("simulated crash"));
            assert!(fixture.waits(&from_catalog(OFFICIAL)));
            assert_eq!(fixture.practice_state(), (None, json!({}), None));
            fixture.executor().load_committed().await;
        } else {
            assert_eq!(job.status, "completed", "{:?}", job.error);
        }
        let moved = (
            Some(b"1.x index".to_vec()),
            json!({"lead_in_ms": 2500}),
            Some(from_catalog(OFFICIAL)),
        );
        assert_eq!(fixture.practice_state(), moved);
        assert!(!fixture.waits(&from_catalog(OFFICIAL)));
        assert_eq!(fixture.status(PRACTICE_INTENT), IntentStatus::Completed);
        assert_eq!(fixture.status(PRACTICE_AF2), IntentStatus::Completed);
        let prefs = fixture.prefs();
        assert!(prefs.get("practice").is_none());
        assert_eq!(prefs["practice-v2"]["trusted"], true);
        let old = fixture.root.path().join("tool-data/practice/index.json");
        assert_eq!(fs::read(old).unwrap(), b"1.x index");
        assert!(!fixture.root.path().join("plugins").exists());
    }
}

#[tokio::test]
async fn the_1x_data_waits_for_the_official_package_that_has_the_backend() {
    let fixture = legacy_practice().await;
    let nothing = (None, json!({}), None);
    let plan = practice(&fixture, "1.0.0", false).for_migration(PRACTICE_INTENT.into());
    let job = install(&fixture.executor(), plan).await;
    assert_eq!(job.status, "completed", "{:?}", job.error);
    assert_eq!(fixture.practice_state(), nothing);
    assert_eq!(fixture.status(PRACTICE_AF2), IntentStatus::Pending);
    assert!(fixture.waits(&from_catalog(OFFICIAL)));

    // The update that brings the backend, replaced by a local build before the
    // next start: the catalog's record stays, but the files are not its own.
    let executor = fixture.executor();
    executor.inject(Faults {
        crash: Some(commit::FaultPoint::RecordsPublished),
        fail: None,
    });
    let job = install(&executor, practice(&fixture, "1.1.0", true)).await;
    assert_eq!(job.error.as_deref(), Some("simulated crash"));
    let store = InstalledStore::open(fixture.layout.clone()).unwrap();
    store.set_local_build("practice-v2", true).unwrap();
    fixture.executor().load_committed().await;
    assert_eq!(fixture.practice_state(), nothing);

    let store = InstalledStore::open(fixture.layout.clone()).unwrap();
    store.set_local_build("practice-v2", false).unwrap();
    fixture.executor().load_committed().await;
    assert_eq!(fixture.practice_state().0.unwrap(), b"1.x index");
    assert_eq!(fixture.status(PRACTICE_AF2), IntentStatus::Completed);
}

#[tokio::test]
async fn an_unreadable_journal_keeps_only_the_official_backends_waiting() {
    let fixture = legacy_practice().await;
    fs::write(crate::migration::journal_path(&fixture.config()), b"{").unwrap();
    let migration = MigrationRuntime::open(&fixture.config(), None);
    let official = from_catalog(OFFICIAL);
    assert!(
        migration
            .pending_transfer("practice-v2", &official)
            .is_some()
    );
    assert_eq!(
        migration.pending_transfer("practice-v2", &BackendOwner::Local {}),
        None
    );
    assert_eq!(
        migration.pending_transfer("meter", &from_catalog(OFFICIAL)),
        None
    );
}

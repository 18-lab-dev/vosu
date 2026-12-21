//! K0 composition: fail-closed startup, recovery before load, durable
//! revocation and the daemon-lifetime pending-restart marker. Real dlopen
//! loads are covered by the root `catalog_runtime` integration test.
use super::*;
use crate::{
    catalog::{
        approvals::Artifact,
        install::{
            DownloadFuture, HandoffFuture, InstalledDocument, InstalledFor, InstalledKind,
            InstalledRecord, LoadRequest, LoadStatus, RECORDS_FILE,
        },
        sources::OFFICIAL_SOURCES,
        trust::PolicyError,
    },
    logging::{ConsoleSink, Logger, LoggerOptions},
    plugin::{
        BundledPlugin, DiscoveryObserver, PluginInstanceId, ValidationSnapshot, load_bundled,
        settings::{PluginSettingsService, SettingsError, SettingsStorage},
    },
};
use serde_json::{Map, Value};
use std::{path::Path, sync::Mutex, time::Duration};
use vosu_plugin_api::manifest::Runtime;

mod backends;
mod revocation;

const USER: &str = "alice/plugins";

struct NoSettings;
impl SettingsStorage for NoSettings {
    fn load(&self, _: &str) -> Result<Map<String, Value>, SettingsError> {
        Ok(Map::new())
    }
    fn store(&self, _: &str, _: &Map<String, Value>) -> Result<(), SettingsError> {
        Ok(())
    }
}
struct Silent;
impl ConsoleSink for Silent {
    fn is_tty(&self) -> bool {
        false
    }
    fn write_log(&self, _: &str) -> std::io::Result<()> {
        Ok(())
    }
    fn clear_progress(&self, _: usize) -> std::io::Result<()> {
        Ok(())
    }
    fn write_progress(&self, _: &str) -> std::io::Result<()> {
        Ok(())
    }
}

struct NoTransport;
impl PackageTransport for NoTransport {
    fn download<'a>(
        &'a self,
        _: &'a str,
        _: u64,
        _: &'a Path,
        _: &'a CancellationToken,
    ) -> DownloadFuture<'a> {
        Box::pin(async { Err(vosu_net::NetworkError::Status(404)) })
    }
}

#[derive(Default)]
struct Recorder(
    Mutex<Vec<String>>,
    std::sync::OnceLock<crate::runtime::catalog_migration::MigrationRuntime>,
    /// Host identities `stop_process` was asked to stop.
    Mutex<Vec<String>>,
);
impl RuntimeHandoff for Recorder {
    fn migration(&self) -> Option<&dyn MigrationHandoff> {
        self.1
            .get()
            .map(|migration| migration as &dyn MigrationHandoff)
    }
    fn load_plugin(self: Arc<Self>, request: LoadRequest) -> HandoffFuture<'static, LoadStatus> {
        self.0.lock().unwrap().push(request.record.id.clone());
        Box::pin(async { LoadStatus::Loaded })
    }
    fn stop_process(&self, id: &str) -> Result<bool, String> {
        self.2.lock().unwrap().push(id.into());
        Ok(true)
    }
    fn rescan_web(&self) -> HandoffFuture<'_, ()> {
        Box::pin(async {})
    }
}

struct Fixture {
    root: tempfile::TempDir,
    host: Arc<PluginHost>,
    handoff: Arc<Recorder>,
}
impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let logger = Logger::new(
            root.path().join("logs"),
            LoggerOptions {
                version: "0.1.0".into(),
                debug_log: false,
                queue_capacity: 64,
            },
            Arc::new(Silent),
        )
        .unwrap();
        let host = PluginHost::new(
            logger,
            Arc::new(PluginSettingsService::new(Arc::new(NoSettings))),
            tokio::runtime::Handle::current(),
        );
        Self {
            root,
            host,
            handoff: Arc::default(),
        }
    }
    fn config(&self) -> std::path::PathBuf {
        self.root.path().join("config")
    }
    fn layout(&self) -> InstallLayout {
        let base = self.root.path();
        InstallLayout::new(
            base.join("state"),
            base.join("plugins"),
            base.join("tools"),
            base.join("overlays"),
            base.join("downloads"),
        )
        .unwrap()
    }
    async fn open(&self) -> CatalogRuntime {
        self.open_with_version(semver::Version::parse("2.0.0-alpha.1").unwrap())
            .await
    }
    async fn open_with_version(&self, application: semver::Version) -> CatalogRuntime {
        let host = Arc::clone(&self.host);
        let config = self.config();
        let layout = self.layout();
        let handoff = self.handoff.clone();
        tokio::task::spawn_blocking(move || {
            if application.pre.is_empty() {
                let _ = handoff
                    .1
                    .set(crate::runtime::catalog_migration::MigrationRuntime::open(
                        &config, None,
                    ));
            }
            CatalogRuntime::open(
                host,
                CatalogHost {
                    application,
                    target: "x86_64-unknown-linux-gnu".into(),
                },
                &config,
                Ok(layout),
                Arc::new(NoTransport),
                handoff,
                tokio::runtime::Handle::current(),
            )
        })
        .await
        .unwrap()
    }
    /// A live (running) in-process instance with `id`, as a loaded plugin is.
    fn run(&self, id: &str, instance: u64) {
        let manifest = format!(
            "kind='plugin'\nmanifest_version=1\nid='{id}'\nname='{id}'\nversion='1.0.0'\nhost='>=2.0.0-alpha.1, <3.0.0'\nabi_version=1\nruntime='in-process'\n"
        );
        let loaded = load_bundled(
            &semver::Version::parse("2.0.0-alpha.1").unwrap(),
            &ValidationSnapshot::default(),
            &[BundledPlugin {
                manifest: &manifest,
                settings_schema: None,
                namespace_schemas: &[],
                action_schemas: &[],
                vtable: vosu_plugin_testkit::echo::vosu_plugin_vtable,
            }],
        )
        .unwrap();
        self.host
            .create_instance(
                PluginInstanceId::new(instance),
                &loaded[0],
                self.root.path().join("data"),
                None,
            )
            .unwrap();
    }
}

#[tokio::test]
async fn migration_refresh_rejects_conflicting_claims_then_recovers_on_the_next_publication() {
    use crate::catalog::sources::{FetchedCatalog, SourceFailure};
    use crate::migration::{IntentStatus, load_journal, tests_intents::seed_legacy_runtime};
    use serde_json::json;

    let fixture = Fixture::new();
    let config = fixture.config();
    seed_legacy_runtime(
        &config,
        fixture.root.path(),
        &["map-preview", "unported", "vosulay"],
    );
    let runtime = fixture
        .open_with_version(semver::Version::new(2, 0, 0))
        .await;
    let store = runtime.fetch().unwrap().sources();
    let publish = |tools: Vec<Value>| {
        let catalog = json!({
            "catalog_version": 2, "name": "official", "published": "2026-11-24T00:00:00Z",
            "tools": tools,
        });
        store
            .complete_fetch(
                store.begin_fetch().unwrap(),
                vec![
                    FetchedCatalog {
                        source: SourceIdentity::parse("18-lab-dev/vosu-tools")
                            .unwrap()
                            .identity,
                        result: Ok(serde_json::to_vec(&catalog).unwrap()),
                    },
                    FetchedCatalog {
                        source: SourceIdentity::parse("18-lab-dev/vosulay")
                            .unwrap()
                            .identity,
                        result: Err(SourceFailure::NetworkUnavailable),
                    },
                ],
                &[],
                &[],
                &runtime.host_facts().application,
                &runtime.host_facts().target,
            )
            .unwrap()
    };
    let tool = |id: &str| {
        json!({
            "id": id, "version": "1.0.0", "name": id, "host": ">=2.0.0, <3.0.0",
            "replaces": ["map-preview"],
            "packages": {"any": {"url": "https://example.invalid/tool.zip", "size": 1, "sha256": "ab".repeat(32)}}
        })
    };
    let status = |id: &str| {
        load_journal(&config)
            .unwrap()
            .unwrap()
            .pending_intents
            .into_iter()
            .find(|intent| intent.intent_id == id)
            .unwrap()
            .status
    };
    let map = "tool:18-lab-dev/vosu-tools:map-preview";
    let unported = "tool:18-lab-dev/vosu-tools:unported";
    let vosulay = "tool:18-lab-dev/vosulay:vosulay";
    let conflict = publish(vec![tool("map-preview-v2"), tool("map-preview-alt")]);
    assert_eq!(conflict.candidates().count(), 0);
    runtime
        .resolve_migration(conflict, runtime.plans().begin_operation().unwrap())
        .await
        .unwrap();
    assert_eq!(status(map), IntentStatus::Conflict { candidates: vec![] });
    assert!(runtime.migration_request(map).is_err());
    assert_eq!(
        status(unported),
        IntentStatus::RetryableError {
            message: "invalid catalog".into()
        }
    );

    let fixed = publish(vec![tool("map-preview-v2")]);
    assert_eq!(fixed.candidates().count(), 1);
    runtime
        .resolve_migration(fixed, runtime.plans().begin_operation().unwrap())
        .await
        .unwrap();
    assert_eq!(status(map), IntentStatus::Pending);
    assert_eq!(
        runtime.migration_request(map).unwrap().target,
        "map-preview-v2"
    );
    assert_eq!(status(unported), IntentStatus::Unmanaged);
    assert_eq!(
        status(vosulay),
        IntentStatus::RetryableError {
            message: "offline or host unreachable".into(),
        }
    );
    assert!(runtime.migration_request(vosulay).is_err());
    runtime.shutdown().await;
}

fn artifact(id: &str, runtime: Runtime, hash: u8) -> Artifact {
    Artifact {
        id: id.into(),
        source: SourceIdentity::parse(USER).unwrap().identity,
        version: "1.0.0".into(),
        sha256: [hash; 32],
        runtime,
        linux_user_namespaces: false,
    }
}
fn record(artifact: Artifact, approved: bool) -> InstalledRecord {
    let digests = Digests {
        manifest_sha256: crate::plugin::approval::Sha256Digest([1; 32]),
        library_sha256: crate::plugin::approval::Sha256Digest([2; 32]),
    };
    let mut record = InstalledRecord {
        kind: InstalledKind::Plugin,
        id: artifact.id.clone(),
        version: artifact.version.clone(),
        source: artifact.source.clone(),
        fixture: false,
        target: "x86_64-unknown-linux-gnu".into(),
        sha256: artifact.sha256.iter().map(|b| format!("{b:02x}")).collect(),
        approval: None,
        backend: None,
        process_digests: (artifact.runtime == Runtime::Process).then_some(digests),
        artifact: Some(artifact),
        local_build: false,
        installed_for: InstalledFor::Requested,
    };
    if approved {
        record.approval = Some(digests.record(&record.id, record.provenance().unwrap()));
    }
    record
}

#[test]
fn legacy_archive_only_approval_is_not_authority_for_installed_bytes() {
    let record = record(artifact("acme.proc", Runtime::Process, 3), false);
    let mut old = serde_json::to_value(&record).unwrap();
    old.as_object_mut().unwrap().remove("process_digests");
    old["approval"] = serde_json::json!({"artifact": record.artifact});
    let reopened: InstalledRecord = serde_json::from_value(old).unwrap();
    assert_eq!(reopened.id, record.id);
    assert!(reopened.approval.is_none());
    assert!(reopened.process_digests.is_none());
}

fn write_records(layout: &InstallLayout, records: Vec<InstalledRecord>) {
    std::fs::create_dir_all(&layout.state).unwrap();
    std::fs::write(
        layout.state.join(RECORDS_FILE),
        serde_json::to_vec(&InstalledDocument {
            format: 1,
            generation: 1,
            records,
        })
        .unwrap(),
    )
    .unwrap();
}
fn sources_with_user() -> Vec<SourceInput> {
    OFFICIAL_SOURCES
        .iter()
        .chain([&USER])
        .map(|source| SourceInput {
            source: (*source).into(),
            enabled: true,
        })
        .collect()
}
fn user() -> SourceIdentity {
    SourceIdentity::parse(USER).unwrap().identity
}
fn status(reports: &[LoadReport], id: &str) -> LoadStatus {
    reports
        .iter()
        .find(|report| report.id == id)
        .unwrap()
        .status
        .clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn corrupt_stores_disable_features_without_rewriting_them() {
    let fixture = Fixture::new();
    let layout = fixture.layout();
    std::fs::create_dir_all(fixture.config()).unwrap();
    std::fs::create_dir_all(&layout.state).unwrap();
    let sources = fixture.config().join("catalog-source-settings.json");
    let records = layout.state.join(RECORDS_FILE);
    std::fs::write(&sources, b"{corrupt").unwrap();
    std::fs::write(&records, b"[corrupt").unwrap();
    let generation = fixture.host.discovery_generation();
    let runtime = fixture.open().await;
    assert_eq!(
        runtime.status(),
        &CatalogStatus {
            sources: Some(SourceStoreError::Invalid),
            installed: Some(InstallError::RecordsInvalid),
        }
    );
    assert!(runtime.fetch().is_none() && runtime.executor().is_none());
    assert!(runtime.load_installed().await.is_empty());
    assert_eq!(
        runtime.set_trust(user(), false).await,
        Err(CatalogError::Disabled)
    );
    // No observer was registered for a disabled source feature.
    assert_eq!(fixture.host.discovery_generation(), generation);
    assert_eq!(std::fs::read(&sources).unwrap(), b"{corrupt");
    assert_eq!(std::fs::read(&records).unwrap(), b"[corrupt");
    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn startup_rolls_back_a_half_committed_install_before_any_load() {
    let fixture = Fixture::new();
    let layout = fixture.layout();
    // Journal written, new tree renamed into place, records never published.
    let destination = layout.plugins.join("acme.half");
    std::fs::create_dir_all(&destination).unwrap();
    std::fs::write(destination.join("manifest.toml"), b"half").unwrap();
    std::fs::create_dir_all(&layout.state).unwrap();
    let journal = layout.state.join(crate::catalog::install::JOURNAL_FILE);
    std::fs::write(
        &journal,
        serde_json::to_vec(&serde_json::json!({"format":1,"previous_generation":0,
            "next_generation":1,"operations":[{"staging":layout.plugins.join(".stage-half"),
            "destination":destination,"backup":null}]}))
        .unwrap(),
    )
    .unwrap();
    let runtime = fixture.open().await;
    assert_eq!(runtime.status(), &CatalogStatus::default());
    assert!(!journal.exists() && !destination.exists());
    assert!(runtime.load_installed().await.is_empty());
    assert!(fixture.handoff.0.lock().unwrap().is_empty());
    assert_eq!(runtime.installed_generation(), 0);
    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn untrust_clears_approvals_durably_and_pins_running_code_until_restart() {
    let fixture = Fixture::new();
    let layout = fixture.layout();
    write_records(
        &layout,
        vec![
            record(artifact("acme.live", Runtime::InProcess, 1), false),
            record(artifact("acme.idle", Runtime::InProcess, 2), false),
            record(artifact("acme.proc", Runtime::Process, 3), true),
        ],
    );
    fixture.run("acme.live", 7001);
    let runtime = fixture.open().await;
    // The fresh source store does not know the user source yet: User tier.
    let reports = runtime.load_installed().await;
    assert_eq!(
        status(&reports, "acme.idle"),
        LoadStatus::Refused(PolicyError::InProcessDenied)
    );
    assert_eq!(status(&reports, "acme.proc"), LoadStatus::Loaded);
    let observed = runtime.offers().generation();
    runtime.replace_sources(sources_with_user()).await.unwrap();
    assert!(
        runtime.offers().generation() > observed,
        "source change refreshes G0"
    );
    let granted = runtime.set_trust(user(), true).await.unwrap();
    assert_eq!(granted.pending_restart, Vec::<String>::new());

    let observed = runtime.offers().generation();
    let revoked = runtime.set_trust(user(), false).await.unwrap();
    assert_eq!(revoked.pending_restart, ["acme.live"]);
    assert_eq!(revoked.approvals_cleared, ["acme.proc"]);
    assert_eq!(revoked.stop_process, ["acme.proc"]);
    assert!(runtime.offers().generation() > observed);
    // Durable before the source change: a restart reads no approval.
    assert_eq!(runtime.installed_generation(), 2);
    let on_disk: InstalledDocument =
        serde_json::from_slice(&std::fs::read(layout.state.join(RECORDS_FILE)).unwrap()).unwrap();
    assert_eq!(on_disk.generation, 2);
    assert!(
        on_disk
            .records
            .iter()
            .all(|record| record.approval.is_none())
    );

    // Re-trust: the idle plugin becomes loadable, the running one stays
    // "revocation pending restart" for the daemon lifetime.
    runtime.set_trust(user(), true).await.unwrap();
    assert_eq!(runtime.pending_restart(), ["acme.live"]);
    let reports = runtime.executor().unwrap().load_committed().await;
    assert_eq!(
        status(&reports, "acme.live"),
        LoadStatus::Refused(PolicyError::RevocationPendingRestart)
    );
    assert_eq!(status(&reports, "acme.idle"), LoadStatus::Loaded);
    assert_eq!(
        *fixture.handoff.0.lock().unwrap(),
        ["acme.proc", "acme.idle", "acme.proc"]
    );

    // Untrust again: the next load is blocked by current policy.
    runtime.set_trust(user(), false).await.unwrap();
    let reports = runtime.executor().unwrap().load_committed().await;
    assert_eq!(
        status(&reports, "acme.idle"),
        LoadStatus::Refused(PolicyError::InProcessDenied)
    );
    runtime.shutdown().await;
    fixture.host.destroy_all(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_trusted_source_revokes_like_untrust() {
    let fixture = Fixture::new();
    let layout = fixture.layout();
    write_records(
        &layout,
        vec![record(artifact("acme.proc", Runtime::Process, 3), true)],
    );
    let runtime = fixture.open().await;
    runtime.replace_sources(sources_with_user()).await.unwrap();
    runtime.set_trust(user(), true).await.unwrap();
    let official: Vec<_> = sources_with_user().into_iter().take(3).collect();
    let removed = runtime.replace_sources(official).await.unwrap();
    assert_eq!(removed.approvals_cleared, ["acme.proc"]);
    let (_, records) = runtime.fetch().unwrap().sources().snapshot().unwrap();
    assert!(records.iter().all(|record| record.identity != user()));
    // Control: a change that removes no trust clears nothing.
    let kept = runtime
        .replace_sources(sources_with_user().into_iter().take(3).collect())
        .await
        .unwrap();
    assert!(kept.approvals_cleared.is_empty());
    runtime.shutdown().await;
}

#[test]
fn a_tools_backend_record_is_frozen_and_must_be_consistent() {
    use crate::{
        catalog::install::InstalledBackend,
        plugin::{
            approval::Sha256Digest,
            backend::{BackendDigests, BackendOrigin},
        },
    };
    let root = tempfile::tempdir().unwrap();
    let layout = InstallLayout::new(
        root.path().join("state"),
        root.path().join("plugins"),
        root.path().join("tools"),
        root.path().join("overlays"),
        root.path().join("downloads"),
    )
    .unwrap();
    let digests = BackendDigests {
        backend_sha256: Sha256Digest([1; 32]),
        library_sha256: Sha256Digest([2; 32]),
    };
    let origin = |source: &str| BackendOrigin::Installed {
        source: source.into(),
        fixture: false,
    };
    let tool = InstalledRecord {
        kind: InstalledKind::Tool,
        id: "meter".into(),
        artifact: None,
        process_digests: None,
        backend: Some(InstalledBackend {
            backend_sha256: digests.backend_sha256,
            library_sha256: digests.library_sha256,
            linux_user_namespaces: true,
            approval: Some(digests.approval("meter", origin(USER))),
        }),
        ..record(artifact("acme.proc", Runtime::Process, 3), false)
    };
    let value = serde_json::to_value(&tool).unwrap();
    assert_eq!(
        value["backend"],
        serde_json::json!({"backend_sha256":"01".repeat(32),"library_sha256":"02".repeat(32),
            "linux_user_namespaces":true,"approval":{"id":"tool.meter","runtime":"process",
            "backend_sha256":"01".repeat(32),"library_sha256":"02".repeat(32),
            "origin":{"kind":"installed","source":USER}}})
    );
    let reopen = |record: InstalledRecord| {
        write_records(&layout, vec![record]);
        InstalledStore::open(layout.clone())
    };
    assert_eq!(
        reopen(tool.clone()).unwrap().snapshot().records,
        std::slice::from_ref(&tool)
    );

    let approved = |approval| {
        let mut record = tool.clone();
        record.backend.as_mut().unwrap().approval = Some(approval);
        record
    };
    for (what, bad) in [
        (
            "other tool",
            approved(digests.approval("other", origin(USER))),
        ),
        (
            "other source",
            approved(digests.approval("meter", origin("acme/other"))),
        ),
        (
            "local package",
            approved(digests.approval("meter", BackendOrigin::Local { path: "/t".into() })),
        ),
        (
            "no native target",
            InstalledRecord {
                target: "any".into(),
                ..tool.clone()
            },
        ),
        (
            "overlay",
            InstalledRecord {
                kind: InstalledKind::Overlay,
                ..tool.clone()
            },
        ),
        (
            "plugin",
            InstalledRecord {
                backend: tool.backend.clone(),
                ..record(artifact("acme.proc", Runtime::Process, 3), false)
            },
        ),
    ] {
        assert!(reopen(bad).is_err(), "{what}");
    }
    // Records without a backend keep their bytes: older ones still open.
    let plugin = record(artifact("acme.proc", Runtime::Process, 3), false);
    assert!(
        serde_json::to_value(&plugin)
            .unwrap()
            .get("backend")
            .is_none()
    );
    reopen(plugin).unwrap();
}

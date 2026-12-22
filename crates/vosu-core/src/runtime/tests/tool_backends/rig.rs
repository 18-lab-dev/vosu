//! One run of vosu around a single tool with a backend.
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    body::{Body, Bytes, to_bytes},
    http::{Method, Request, StatusCode},
};
use parking_lot::Mutex;
use serde_json::{Value, json};

use super::super::{
    api_v1::InstalledProviders,
    catalog::RootHandoff,
    tool_replacement::{self, ToolImport, ToolImporter},
};
use crate::{
    actions::{ActionDescriptor, ActionRegistry},
    catalog::{
        install::{InstallLayout, InstalledStore},
        runtime::{CatalogHost, CatalogRuntime},
    },
    plugin::{
        HostError, LossCause, PluginHost, ProcessEndpoint, ProcessLaunch, ProcessLauncher,
        approval::{ApprovalGate, ApprovalStore, ApprovedLaunch, InstalledApprovals},
        settings::{PluginSettingsService, PluginSettingsStore},
        test_support::{
            LaunchBehavior, RecordingLauncher, host_target_triple, write_backend_package,
        },
    },
    tools::{BackendParts, ExtraRoots, ToolRegistry, capabilities},
};
use vosu_plugin_api::manifest::{BackendDigest, PackageManifest};

pub(super) const VERSION: &str = "2.0.0-alpha.3";
pub(super) const OFFICIAL: &str = "18-lab-dev/vosu-tools";
pub(super) const ACME: &str = "acme/tools";
pub(super) const OTHER: &str = "other/tools";
pub(super) const SECRET: &str = "sentinel-key";

struct Launcher(Arc<RecordingLauncher>);
impl ApprovedLaunch for Launcher {
    fn launch_approved(
        &self,
        launch: ProcessLaunch<'_>,
        _: [u8; 32],
    ) -> Result<Arc<dyn ProcessEndpoint>, HostError> {
        self.0.launch(launch)
    }
}

/// What vosu itself asks, except for what a test takes away.
pub(super) struct Providers {
    host: Arc<PluginHost>,
    installed: InstalledProviders,
    pub(super) missing: Mutex<Option<&'static str>>,
}
impl ActionRegistry for Providers {
    fn get(&self, action: &str) -> Option<Arc<ActionDescriptor>> {
        ActionRegistry::get(self.host.as_ref(), action)
    }
}
impl capabilities::InstalledCapabilities for Providers {
    fn version(&self, capability: &str) -> Option<semver::Version> {
        (*self.missing.lock() != Some(capability))
            .then(|| self.installed.version(capability))
            .flatten()
    }
    fn native_version(&self, capability: &str) -> Option<semver::Version> {
        (*self.missing.lock() != Some(capability))
            .then(|| self.installed.native_version(capability))
            .flatten()
    }
    fn provider(&self, capability: &str) -> Option<String> {
        self.installed.provider(capability)
    }
    fn native_provider(&self, capability: &str) -> Option<String> {
        self.installed.native_provider(capability)
    }
    fn validation_snapshot(&self) -> crate::plugin::ValidationSnapshot {
        self.installed.validation_snapshot()
    }
    fn validation_generation(&self) -> Option<u64> {
        self.installed.validation_generation()
    }
    fn unavailable_reason(&self, capability: &str) -> Option<String> {
        self.installed.unavailable_reason(capability)
    }
}

/// One run of vosu over `base`. Closing and opening again is a restart.
pub(super) struct Rig {
    pub(super) base: PathBuf,
    pub(super) registry: Arc<ToolRegistry>,
    pub(super) host: Arc<PluginHost>,
    pub(super) launcher: Arc<RecordingLauncher>,
    pub(super) catalog: Arc<CatalogRuntime>,
    pub(super) handoff: Arc<RootHandoff>,
    pub(super) providers: Arc<Providers>,
    pub(super) approvals: Arc<ApprovalStore>,
    /// More manifest tables for the next imported builds, before `[ui]`.
    pub(super) page_requires: Mutex<&'static str>,
}

pub(super) fn write_tool(folder: &Path, library: &[u8], extra: &str) {
    write_backend_package(folder, "meter", "meter.bin", library, extra).unwrap();
    std::fs::write(
        folder.join("backend/settings.schema.json"),
        r#"[{"uniqueID":"rate","type":"number","value":1},{"uniqueID":"API_KEY","type":"password","value":""}]"#,
    )
    .unwrap();
}

pub(super) fn digest(folder: &Path) -> BackendDigest {
    let text = std::fs::read_to_string(folder.join("manifest.toml")).unwrap();
    let PackageManifest::Tool(tool) = PackageManifest::parse(&text).unwrap() else {
        panic!("a tool");
    };
    let backend = tool.backend.unwrap();
    backend
        .digest(folder, "meter", host_target_triple())
        .unwrap()
}

pub(super) fn hex(bytes: [u8; 32]) -> String {
    crate::plugin::approval::Sha256Digest(bytes).to_string()
}

/// Installs the tool in `<tools>/meter` the way a catalog commit leaves it.
pub(super) fn record(base: &Path, source: &str, approved: bool) {
    let digest = digest(&tool_folder(base));
    let (backend, library) = (hex(digest.backend_sha256), hex(digest.library_sha256));
    let mut recorded = json!({"backend_sha256": backend, "library_sha256": library});
    if approved {
        recorded["approval"] = json!({"id": "tool.meter", "runtime": "process",
            "backend_sha256": backend, "library_sha256": library,
            "origin": {"kind": "installed", "source": source}});
    }
    let records = json!({"format": 1, "generation": 1, "records": [{
        "kind": "tool", "id": "meter", "version": "1.0.0", "source": source,
        "target": host_target_triple(), "sha256": "a".repeat(64), "artifact": null,
        "backend": recorded, "installed_for": "requested"}]});
    std::fs::create_dir_all(base.join("state")).unwrap();
    std::fs::write(
        base.join("state/catalog-installed.json"),
        records.to_string(),
    )
    .unwrap();
}

pub(super) fn tool_folder(base: &Path) -> PathBuf {
    base.join("tools/meter")
}

pub(super) fn layout(base: &Path) -> InstallLayout {
    InstallLayout::new(
        base.join("state"),
        base.join("plugins"),
        base.join("tools"),
        base.join("overlays"),
        base.join("downloads"),
    )
    .unwrap()
}

struct NoTransport;
impl crate::catalog::install::PackageTransport for NoTransport {
    fn download<'a>(
        &'a self,
        _: &'a str,
        _: u64,
        _: &'a Path,
        _: &'a tokio_util::sync::CancellationToken,
    ) -> crate::catalog::install::DownloadFuture<'a> {
        panic!("nothing is downloaded")
    }
}

impl Rig {
    pub(super) async fn open(base: &Path, dev: Vec<PathBuf>) -> Self {
        let logger = crate::logging::Logger::new(
            base.join("logs"),
            crate::logging::LoggerOptions::default(),
            Arc::new(crate::logging::StdoutConsole),
        )
        .unwrap();
        let config = base.join("config");
        let host = PluginHost::new(
            logger,
            Arc::new(PluginSettingsService::new(Arc::new(
                PluginSettingsStore::open(&config),
            ))),
            tokio::runtime::Handle::current(),
        );
        let version = semver::Version::parse(VERSION).unwrap();
        let handoff = Arc::new(
            RootHandoff::for_test(Arc::clone(&host), base.join("plugin-data"), version.clone())
                .with_migration_for_test(&config),
        );
        let catalog = Arc::new(CatalogRuntime::open(
            Arc::clone(&host),
            CatalogHost {
                application: version.clone(),
                target: host_target_triple().into(),
            },
            &config,
            Ok(layout(base)),
            Arc::new(NoTransport),
            handoff.clone(),
            tokio::runtime::Handle::current(),
        ));
        let approvals = Arc::new(ApprovalStore::open(&config));
        let authority: Arc<dyn InstalledApprovals> = catalog.clone();
        approvals.attach_catalog(Arc::downgrade(&authority));
        let launcher = RecordingLauncher::new(LaunchBehavior::Ready);
        host.install_process_launcher(Arc::new(ApprovalGate::new(
            Arc::clone(&approvals),
            Launcher(Arc::clone(&launcher)),
        )))
        .unwrap();
        tool_replacement::recover(&base.join("tools"), catalog.installed().map(Arc::as_ref));
        let registry = ToolRegistry::new(
            config.join("tools"),
            base.join("tools"),
            base.join("cache"),
            ExtraRoots {
                dev,
                catalog: catalog.installed().cloned(),
            },
            "http://127.0.0.1:25150".into(),
            Some("http://127.0.0.1:25151".into()),
            version,
        )
        .await
        .unwrap();
        let fetch = Arc::clone(catalog.fetch().unwrap());
        registry.set_trusted_source_check(Arc::new(move |identity| {
            crate::tools::is_source_trusted(fetch.sources(), identity)
        }));
        registry.attach_backends(BackendParts {
            host: Arc::clone(&host),
            approvals: Arc::clone(&approvals),
            catalog: Arc::downgrade(&catalog),
            pool: crate::plugin::WorkerPool::new(1, 16),
            migrating: handoff.migration_gate(),
        });
        handoff.attach_tools_for_test(Arc::clone(&registry));
        let providers = Arc::new(Providers {
            host: Arc::clone(&host),
            installed: InstalledProviders(Arc::downgrade(&host)),
            missing: Mutex::new(None),
        });
        registry.set_action_providers(providers.clone(), providers.clone());
        let rig = Self {
            base: base.to_owned(),
            registry,
            host,
            launcher,
            catalog,
            handoff,
            providers,
            approvals,
            page_requires: Mutex::new(""),
        };
        rig.settle().await;
        rig
    }

    pub(super) async fn close(self) {
        self.registry.shutdown().await;
        self.catalog.shutdown().await;
        let host = Arc::clone(&self.host);
        tokio::task::spawn_blocking(move || host.destroy_all(Duration::from_secs(2)))
            .await
            .unwrap();
    }

    /// What the registry's own once-a-second round does.
    pub(super) async fn settle(&self) {
        self.registry.rescan_installed().await;
    }

    pub(super) async fn send(
        &self,
        method: Method,
        path: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/tools{path}"))
            .body(Body::empty())
            .unwrap();
        let body = Bytes::from(body.to_string());
        let response = self.registry.dashboard(request, body).await;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    pub(super) async fn view(&self) -> Value {
        let (status, view) = self.send(Method::GET, "/meter", Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{view}");
        view
    }

    pub(super) async fn state(&self) -> String {
        self.view().await["backend"]["state"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    pub(super) fn launches(&self) -> usize {
        self.launcher.launches().len()
    }

    /// Approves what the dashboard shows right now.
    pub(super) async fn approve(&self) -> (StatusCode, Value) {
        let view = self.view().await;
        let shown = &view["backend"]["approval"];
        let body = json!({"manifest_sha256": view["manifest_sha256"],
            "backend_sha256": shown["backend_sha256"],
            "library_sha256": shown["library_sha256"]});
        self.send(Method::POST, "/meter/backend/approval", body)
            .await
    }

    pub(super) async fn answer(&self, choice: &str) -> (StatusCode, Value) {
        let question = self.view().await["backend"]["data_owner"].clone();
        let body = json!({"choice": choice, "from": question["from"], "to": question["to"]});
        self.send(Method::POST, "/meter/backend/data", body).await
    }

    pub(super) fn data(&self) -> PathBuf {
        self.base.join("tool-data/meter")
    }

    pub(super) fn write_data(&self) {
        std::fs::create_dir_all(self.data()).unwrap();
        std::fs::write(self.data().join("queue"), "old").unwrap();
    }

    pub(super) fn settings(&self) -> serde_json::Map<String, Value> {
        self.host.settings().stored_overrides("tool.meter").unwrap()
    }

    pub(super) fn installed(&self) -> &Arc<InstalledStore> {
        self.catalog.installed().unwrap()
    }

    pub(super) fn local_build(&self) -> bool {
        self.installed().snapshot().records[0].local_build
    }

    /// The whole import of a staged local build, as `runtime::imports` runs it.
    pub(super) async fn import(
        &self,
        library: &[u8],
        approve: bool,
        hand_over: bool,
    ) -> Result<(), String> {
        let staged = self.base.join("tools/.stage-local");
        let _ = std::fs::remove_dir_all(&staged);
        write_tool(&staged, library, "");
        let text = std::fs::read_to_string(staged.join("manifest.toml")).unwrap();
        // A local build has its own version.
        let text = text.replacen("version='1.0.0'", "version='9.0.0'", 1);
        let text = text.replacen("[ui]", &format!("{}[ui]", self.page_requires.lock()), 1);
        std::fs::write(staged.join("manifest.toml"), &text).unwrap();
        let PackageManifest::Tool(tool) = PackageManifest::parse(&text).unwrap() else {
            panic!("a tool");
        };
        let importer = || ToolImporter {
            tools: Arc::clone(&self.registry),
            installed: self.catalog.installed().cloned(),
        };
        let destination = tool_folder(&self.base);
        let _operation = self.catalog.plans().begin_operation().unwrap();
        let gate = self.registry.lock_import().await;
        let (publisher, replaces_catalog) =
            (importer(), !self.installed().snapshot().records.is_empty());
        let published = tokio::task::spawn_blocking(move || {
            publisher.publish(ToolImport {
                tool: &tool,
                source: &staged,
                destination: &destination,
                exists: destination.exists(),
                replaces_catalog,
                approve,
                hand_over,
            })
        })
        .await
        .unwrap();
        drop(gate);
        match published {
            Ok(replacement) => importer().finish(replacement).await,
            Err(error) => Err(error),
        }
        .map_err(|error| error.detail().to_owned())
    }

    /// Reports the running process lost, as its exit watcher would.
    pub(super) fn crash(&self) {
        let launches = self.launcher.launches();
        let last = launches.last().unwrap();
        assert!(
            last.loss
                .report(LossCause::ProcessExited { status: Some(9) })
        );
    }

    pub(super) async fn wait_state(&self, wanted: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.state().await != wanted {
            assert!(
                Instant::now() < deadline,
                "{}",
                self.view().await["backend"]
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

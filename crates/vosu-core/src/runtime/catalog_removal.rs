//! U0 removal effects for the root composition (M6b H0).
//!
//! `stop` runs before anything moves: catalog process plugins and tools are
//! stopped. In-process native code keeps running until vosu restarts (A6b.7).
//! After commit `removed` forgets the stopped processes, records the native
//! restart requirements, rescans the web hosts and republishes offers.
//! `remove_data` and `remove_settings` each delete only what `stored_data`
//! named under that heading for the same package.
use super::*;
use crate::catalog::{
    install::{HandoffFuture, InstalledKind},
    installed::{DataTarget, RemovalPlan, RemovalRuntime, StoredData, StoredPath, StoredSettings},
    runtime::CatalogRuntime,
};
use std::{
    collections::BTreeSet,
    fs,
    sync::{OnceLock, Weak},
};
use vosu_plugin_api::manifest::{PackageKind, Registration, backend_id};

/// Every plugin id vosu currently knows in any state, running or not. `None`
/// while that is unknown: then no data counts as leftover. Reads folders.
pub(super) type KnownPlugins = Arc<dyn Fn() -> Option<BTreeSet<String>> + Send + Sync>;

/// Daemon-lifetime list of removed (or optional-grant-losing) plugins whose
/// already loaded in-process code keeps running until restart. Bounded by the
/// installed-record limit; only a restart clears it.
#[derive(Default)]
pub struct RestartRequired(parking_lot::Mutex<BTreeSet<String>>);
impl RestartRequired {
    pub fn list(&self) -> Vec<String> {
        self.0.lock().iter().cloned().collect()
    }
    fn extend(&self, ids: impl IntoIterator<Item = String>) {
        self.0.lock().extend(ids);
    }
}

pub(super) struct RootRemoval {
    pub(super) handoff: Arc<RootHandoff>,
    pub(super) runtime: OnceLock<Weak<CatalogRuntime>>,
    pub(super) restart: Arc<RestartRequired>,
    pub(super) suspended: parking_lot::Mutex<Vec<String>>,
    /// Set once plugin management exists.
    pub(super) known: OnceLock<KnownPlugins>,
    /// Shown to the user; the plugin host's settings service owns the file.
    pub(super) settings_file: PathBuf,
}

impl RootRemoval {
    /// Catalog-installed plugin ids with a live in-process instance.
    fn live(&self) -> BTreeSet<String> {
        self.handoff
            .host
            .validation_snapshot()
            .providers
            .into_iter()
            .filter(|provider| !provider.builtin && self.handoff.process(&provider.id).is_none())
            .map(|provider| provider.id)
            .collect()
    }

    fn data_paths(&self, target: &DataTarget) -> Vec<PathBuf> {
        match target.kind {
            InstalledKind::Plugin => vec![self.handoff.plugin_data.join(&target.id)],
            InstalledKind::Tool => self
                .handoff
                .tools
                .get()
                .map(|tools| tools.installed_data_paths(&target.id).to_vec())
                .unwrap_or_default(),
            // An overlay stores nothing but its settings.
            InstalledKind::Overlay => Vec::new(),
        }
    }

    /// Blocking. Overlays whose folder is gone but whose settings are not.
    fn leftover_overlays(handoff: &RootHandoff, installed: &BTreeSet<String>) -> Vec<String> {
        let orphaned = |overlay: &Arc<dyn OverlayComposition>| overlay.orphaned_values().ok();
        let unfinished = match &handoff.migration {
            Some(migration) => migration.unfinished_overlays(),
            None => Some(Vec::new()),
        };
        unused_overlay_settings(
            handoff.overlay.get().and_then(orphaned),
            handoff.overlays.as_deref(),
            unfinished,
            installed,
        )
        .unwrap_or_default()
    }

    /// Blocking. Tools that are gone but whose data or settings are not.
    fn leftover_tools(handoff: &RootHandoff, installed: &BTreeSet<String>) -> Vec<String> {
        let unfinished = match &handoff.migration {
            Some(migration) => migration.unfinished_tools(),
            None => Some(Vec::new()),
        };
        let (Some(tools), Some(unfinished)) = (handoff.tools.get(), unfinished) else {
            return Vec::new();
        };
        let stored = handoff.host.settings().stored_plugins().unwrap_or_default();
        let backends = stored.iter().filter_map(|id| below_backend_namespace(id));
        let mut ids = tools.stored_ids();
        ids.extend(backends.map(str::to_owned));
        ids.into_iter()
            .filter(|id| {
                crate::server::ids::valid_id(id)
                    && !installed.contains(id)
                    && !unfinished.contains(id)
                    && !tools.has_package(id)
            })
            .collect()
    }

    /// Blocking. Settings that cannot be read are not offered.
    fn stored_settings(
        handoff: &RootHandoff,
        settings_file: &std::path::Path,
        target: &DataTarget,
    ) -> Vec<StoredSettings> {
        let whole = |file: PathBuf| StoredSettings {
            file: file.display().to_string(),
            values: None,
        };
        let shared = |owner: &str| {
            let stored = handoff.host.settings().stored_overrides(owner);
            let values = stored.map_or(0, |stored| stored.len());
            (values > 0).then(|| StoredSettings {
                file: settings_file.display().to_string(),
                values: Some(values),
            })
        };
        match target.kind {
            InstalledKind::Plugin => shared(&target.id).into_iter().collect(),
            InstalledKind::Tool => handoff
                .tools
                .get()
                .and_then(|tools| tools.installed_settings_file(&target.id))
                .map(whole)
                .into_iter()
                .chain(shared(&backend_id(&target.id)))
                .collect(),
            InstalledKind::Overlay => handoff
                .overlay
                .get()
                .and_then(|overlay| overlay.saved_value_files(&target.id).ok())
                .into_iter()
                .flatten()
                .map(whole)
                .collect(),
        }
    }
}

/// The `orphaned` overlays whose settings nothing can still need: not an
/// installed record, not a folder in the root vosu `started` with (catalog
/// overlays stay there when the static folder changes, K0), and not a 1.x
/// overlay whose migration is `unfinished`. `None` while any of that cannot be
/// told. Blocking.
fn unused_overlay_settings(
    orphaned: Option<Vec<String>>,
    started: Option<&std::path::Path>,
    unfinished: Option<Vec<String>>,
    installed: &BTreeSet<String>,
) -> Option<Vec<String>> {
    let (mut ids, started, unfinished) = (orphaned?, started?, unfinished?);
    fs::read_dir(started).ok()?;
    ids.retain(|id| {
        !installed.contains(id)
            && !unfinished.contains(id)
            && fs::symlink_metadata(started.join(id)).is_err()
    });
    Some(ids)
}

impl RemovalRuntime for RootRemoval {
    fn stop<'a>(&'a self, plan: &'a RemovalPlan) -> HandoffFuture<'a, Result<(), String>> {
        Box::pin(async move {
            // Consumers first, as the closure orders them.
            let ids: Vec<_> = plan
                .removals
                .iter()
                .filter_map(|removal| match removal.kind {
                    InstalledKind::Plugin => Some(removal.id.clone()),
                    InstalledKind::Tool => Some(backend_id(&removal.id)),
                    InstalledKind::Overlay => None,
                })
                .collect();
            let handoff = Arc::clone(&self.handoff);
            let suspended = tokio::task::spawn_blocking(move || {
                let mut suspended = Vec::new();
                for id in ids {
                    match handoff.stop_process(&id) {
                        Ok(true) => suspended.push(id),
                        Ok(false) => {}
                        Err(error) => {
                            for id in suspended.iter().rev() {
                                handoff.resume_process(id);
                            }
                            return Err(error);
                        }
                    }
                }
                Ok(suspended)
            })
            .await
            .map_err(|_| "plugin teardown worker failed".to_owned())??;
            *self.suspended.lock() = suspended;
            // Consumers first, exactly in the closure's order.
            for removal in &plan.removals {
                if removal.kind == InstalledKind::Tool
                    && let Some(tools) = self.handoff.tools.get()
                {
                    tools.revoke_installed(&removal.id).await;
                }
            }
            Ok(())
        })
    }

    fn rolled_back(&self) -> HandoffFuture<'_, ()> {
        let suspended = std::mem::take(&mut *self.suspended.lock());
        let handoff = Arc::clone(&self.handoff);
        Box::pin(async move {
            if let Err(error) = tokio::task::spawn_blocking(move || {
                for id in suspended.iter().rev() {
                    handoff.resume_process(id);
                }
            })
            .await
            {
                tracing::warn!(%error, "could not resume installed process plugins after rollback");
            }
        })
    }

    fn removed<'a>(&'a self, plan: &'a RemovalPlan) -> HandoffFuture<'a, ()> {
        Box::pin(async move {
            self.suspended.lock().clear();
            for removal in &plan.removals {
                if removal.kind == InstalledKind::Plugin {
                    self.handoff.remove_process(&removal.id);
                    self.handoff.remove_in_process(&removal.id);
                }
                if removal.kind == InstalledKind::Tool
                    && let Some(tools) = self.handoff.tools.get()
                    && let Err(error) = tools.forget_removed(&removal.id)
                {
                    tracing::warn!(tool = %removal.id, %error, "could not forget the removed tool's trust");
                }
            }
            let live = self.live();
            self.restart.extend(
                plan.removals
                    .iter()
                    .filter(|removal| removal.kind == InstalledKind::Plugin)
                    .map(|removal| removal.id.clone())
                    .chain(plan.dropped_optional.iter().map(|d| d.consumer.clone()))
                    .filter(|id| live.contains(id)),
            );
            self.handoff.rescan_web().await;
            if let Some(runtime) = self.runtime.get().and_then(Weak::upgrade) {
                if let Some(executor) = runtime.executor() {
                    for removal in &plan.removals {
                        executor.update_report(removal.kind, &removal.id, None);
                    }
                }
                runtime.refresh_offers();
            }
        })
    }

    fn remove_data<'a>(
        &'a self,
        kind: InstalledKind,
        id: &'a str,
    ) -> HandoffFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if kind == InstalledKind::Plugin && self.live().contains(id) {
                return Err(format!(
                    "{id} keeps running until vosu restarts; its data was kept"
                ));
            }
            if kind == InstalledKind::Tool {
                return match self.handoff.tools.get() {
                    Some(tools) => tools
                        .remove_installed_data(id)
                        .await
                        .map_err(|error| error.kind().to_string()),
                    None => Ok(()),
                };
            }
            let paths = self.data_paths(&DataTarget {
                kind,
                id: id.to_owned(),
            });
            tokio::task::spawn_blocking(move || {
                paths
                    .iter()
                    .try_for_each(|path| match fs::symlink_metadata(path) {
                        Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(path),
                        Ok(_) => fs::remove_file(path),
                        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                        Err(error) => Err(error),
                    })
            })
            .await
            .map_err(|_| "data removal worker failed".to_owned())?
            .map_err(|error| error.kind().to_string())
        })
    }

    fn remove_settings<'a>(
        &'a self,
        kind: InstalledKind,
        id: &'a str,
    ) -> HandoffFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if kind == InstalledKind::Plugin && self.live().contains(id) {
                return Err(format!(
                    "{id} keeps running until vosu restarts; its settings were kept"
                ));
            }
            if kind == InstalledKind::Tool {
                return match self.handoff.tools.get() {
                    Some(tools) => tools
                        .remove_installed_settings(id)
                        .await
                        .map_err(|error| error.kind().to_string()),
                    None => Ok(()),
                };
            }
            let handoff = Arc::clone(&self.handoff);
            let id = id.to_owned();
            tokio::task::spawn_blocking(move || match (kind, handoff.overlay.get()) {
                (InstalledKind::Plugin, _) => handoff
                    .host
                    .settings()
                    .delete_overrides(&id)
                    .map_err(|error| error.to_string()),
                (_, Some(overlay)) => overlay.remove_saved_values(&id),
                (_, None) => Ok(()),
            })
            .await
            .map_err(|_| "settings removal worker failed".to_owned())?
        })
    }

    fn stored_data(&self, targets: Vec<DataTarget>) -> HandoffFuture<'_, Vec<StoredData>> {
        let handoff = Arc::clone(&self.handoff);
        let settings_file = self.settings_file.clone();
        let live = self.live();
        let targets: Vec<_> = targets
            .into_iter()
            .map(|target| {
                let paths = self.data_paths(&target);
                let in_use = match target.kind {
                    InstalledKind::Plugin => live.contains(&target.id),
                    InstalledKind::Tool => {
                        let tools = self.handoff.tools.get();
                        tools.is_some_and(|tools| tools.developed(&target.id))
                    }
                    InstalledKind::Overlay => false,
                };
                (target, paths, in_use)
            })
            .collect();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                targets
                    .into_iter()
                    .filter_map(|(target, paths, in_use)| {
                        let paths: Vec<_> =
                            paths.iter().filter_map(|p| StoredPath::read(p)).collect();
                        let settings = Self::stored_settings(&handoff, &settings_file, &target);
                        (!paths.is_empty() || !settings.is_empty()).then_some(StoredData {
                            target,
                            paths,
                            settings,
                            in_use,
                        })
                    })
                    .collect()
            })
            .await
            .unwrap_or_default()
        })
    }

    fn leftovers(&self) -> HandoffFuture<'_, Vec<DataTarget>> {
        let catalog = self.runtime.get().and_then(Weak::upgrade);
        let installed: Vec<_> = catalog
            .as_ref()
            .and_then(|catalog| catalog.installed())
            .map(|store| store.snapshot().records)
            .into_iter()
            .flatten()
            .map(|record| (record.kind, record.id))
            .collect();
        let of_kind = |wanted: InstalledKind| -> BTreeSet<String> {
            let ids = installed.iter().filter(|(kind, _)| *kind == wanted);
            ids.map(|(_, id)| id.clone()).collect()
        };
        let installed_tools = of_kind(InstalledKind::Tool);
        let installed = of_kind(InstalledKind::Overlay);
        let known = self.known.get().cloned();
        let live = self.live();
        let handoff = Arc::clone(&self.handoff);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let Some(known) = known.and_then(|known| known()) else {
                    return Vec::new();
                };
                let overlays = Self::leftover_overlays(&handoff, &installed);
                let tools = Self::leftover_tools(&handoff, &installed_tools);
                let settings = handoff.host.settings().stored_plugins();
                let ids: BTreeSet<_> = fs::read_dir(&handoff.plugin_data)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                    .filter_map(|entry| entry.file_name().into_string().ok())
                    .chain(settings.unwrap_or_default())
                    // Only what a plugin id could have created.
                    .filter(|id| {
                        crate::plugin::owns_valid_namespace(&Registration {
                            kind: PackageKind::Plugin,
                            id,
                            source: "",
                            official: true,
                            builtin: false,
                            replaces: &[],
                        }) && !known.contains(id)
                            && !live.contains(id)
                    })
                    .collect();
                let target = |kind| move |id| DataTarget { kind, id };
                ids.into_iter()
                    .map(target(InstalledKind::Plugin))
                    .chain(overlays.into_iter().map(target(InstalledKind::Overlay)))
                    .chain(tools.into_iter().map(target(InstalledKind::Tool)))
                    .collect()
            })
            .await
            .unwrap_or_default()
        })
    }
}

#[cfg(all(test, feature = "test-harness"))]
mod tests {
    use super::*;

    #[test]
    fn overlay_settings_that_something_may_still_need_are_no_leftovers() {
        let root = tempfile::tempdir().unwrap();
        let started = root.path().join("static");
        fs::create_dir_all(started.join("elsewhere")).unwrap();
        let ids = |ids: &[&str]| Some(ids.iter().map(|&id| id.to_owned()).collect::<Vec<_>>());
        let orphaned = ids(&["elsewhere", "gone", "pending", "recorded"]);
        let installed = BTreeSet::from(["recorded".to_owned()]);
        assert_eq!(
            unused_overlay_settings(
                orphaned.clone(),
                Some(&started),
                ids(&["pending"]),
                &installed
            ),
            ids(&["gone"])
        );
        // An unreadable overlay folder or migration journal decides nothing.
        let missing = root.path().join("unmounted");
        for (orphaned, started, unfinished) in [
            (None, Some(started.as_path()), ids(&[])),
            (orphaned.clone(), Some(missing.as_path()), ids(&[])),
            (orphaned.clone(), None, ids(&[])),
            (orphaned, Some(started.as_path()), None),
        ] {
            assert_eq!(
                unused_overlay_settings(orphaned, started, unfinished, &installed),
                None
            );
        }
    }

    #[test]
    fn an_unfinished_overlay_migration_keeps_its_settings() {
        use crate::migration::{IntentStatus, load_journal, save_journal};
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config");
        let migration = catalog_migration::MigrationRuntime::open(&config, None);
        assert_eq!(migration.unfinished_overlays(), Some(Vec::new()));
        fs::create_dir_all(config.join("tools")).unwrap();
        fs::write(
            config.join("tools/overlay-catalog-state.json"),
            r#"{"pp-counter":{"source":"18-lab-dev/vosu-overlays","version":"0.4.0"}}"#,
        )
        .unwrap();
        // Runs the first-start migration, which queues the replacement.
        crate::migration::tests_intents::seed_legacy_runtime(
            &config,
            &root.path().join("data"),
            &[],
        );
        assert_eq!(
            migration.unfinished_overlays(),
            Some(vec!["pp-counter".to_owned()])
        );
        let mut journal = load_journal(&config).unwrap().unwrap();
        journal.pending_intents[0].status = IntentStatus::Completed;
        save_journal(&config, &mut journal).unwrap();
        assert_eq!(migration.unfinished_overlays(), Some(Vec::new()));
        fs::write(config.join("migration-v2-journal.json"), "broken").unwrap();
        assert_eq!(migration.unfinished_overlays(), None);
    }

    #[test]
    fn an_unfinished_tool_migration_keeps_its_data_and_settings() {
        use crate::migration::{IntentStatus, load_journal, save_journal};
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config");
        crate::migration::tests_intents::seed_legacy_runtime(
            &config,
            &root.path().join("data"),
            &["downloader"],
        );
        let migration = catalog_migration::MigrationRuntime::open(&config, None);
        let unfinished = || migration.unfinished_tools().unwrap();
        assert!(unfinished().contains(&"downloader".to_owned()));
        // Both steps must be done: the replacement and the transfer.
        let mut journal = load_journal(&config).unwrap().unwrap();
        let count = journal.pending_intents.len();
        assert!(count > 1);
        for done in 0..count {
            assert!(!unfinished().is_empty(), "{done} of {count} done");
            journal.pending_intents[done].status = IntentStatus::Completed;
            save_journal(&config, &mut journal).unwrap();
        }
        assert!(unfinished().is_empty());
        fs::write(config.join("migration-v2-journal.json"), "broken").unwrap();
        assert_eq!(migration.unfinished_tools(), None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_removed_tool_leaves_data_and_two_settings_stores_that_go_apart() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config");
        let logger = crate::logging::Logger::new(
            root.path(),
            crate::logging::LoggerOptions::default(),
            Arc::new(crate::logging::StdoutConsole),
        )
        .unwrap();
        let store = Arc::new(plugin::settings::PluginSettingsStore::open(&config));
        let host = PluginHost::new(
            logger.clone(),
            Arc::new(plugin::settings::PluginSettingsService::new(store.clone())),
            tokio::runtime::Handle::current(),
        );
        let data = root.path().join("tool-data");
        // `present` is still there, but too broken to read.
        fs::create_dir_all(root.path().join("tools/present")).unwrap();
        fs::write(root.path().join("tools/present/manifest.toml"), "broken").unwrap();
        for id in ["gone", "present", ".af2-stage-gone", "Not-An-Id"] {
            fs::create_dir_all(data.join(id)).unwrap();
        }
        let page = config.join("tools").join("settings");
        fs::create_dir_all(&page).unwrap();
        for id in ["gone", "paged", "present"] {
            fs::write(page.join(format!("{id}.json")), "{}").unwrap();
        }
        for id in ["tool.gone", "tool.keyed", "tool.present"] {
            let values = serde_json::json!({"API_KEY": "sentinel-key"});
            store.store(id, values.as_object().unwrap()).unwrap();
        }
        let version = semver::Version::parse("2.0.0-alpha.3").unwrap();
        let handoff = Arc::new(RootHandoff::for_test(
            host.clone(),
            root.path().join("plugins"),
            version.clone(),
        ));
        let tools = crate::tools::ToolRegistry::new(
            config.join("tools"),
            root.path().join("tools"),
            root.path().join("cache"),
            crate::tools::ExtraRoots::default(),
            "http://127.0.0.1:1".into(),
            None,
            version,
        )
        .await
        .unwrap();
        tools.attach_backends(crate::tools::BackendParts {
            host,
            approvals: Arc::new(ApprovalStore::open(&config)),
            catalog: Weak::new(),
            pool: WorkerPool::new(1, 1),
            migrating: Box::new(|_, _| None),
        });
        let owner = crate::tools::backend_owner::BackendOwner::Local {};
        tools.backend_owners().set("gone", Some(owner)).unwrap();
        handoff.attach_tools_for_test(Arc::clone(&tools));
        let removal = RootRemoval {
            settings_file: store.path().to_owned(),
            handoff,
            runtime: OnceLock::new(),
            restart: Arc::default(),
            suspended: parking_lot::Mutex::default(),
            known: OnceLock::new(),
        };
        let _ = removal.known.set(Arc::new(|| Some(BTreeSet::new())));
        let target = |id: &str| DataTarget {
            kind: InstalledKind::Tool,
            id: id.into(),
        };
        // The next package with this id is not trusted for the removed one.
        let trusted = || {
            let saved = fs::read(config.join("tools/state.json")).unwrap();
            let saved: serde_json::Value = serde_json::from_slice(&saved).unwrap();
            saved["gone"]["trusted"].clone()
        };
        tools.set_trusted("gone", true).unwrap();
        assert_eq!(trusted(), true);
        let plan = RemovalPlan {
            removals: vec![crate::catalog::installed::Removal {
                kind: InstalledKind::Tool,
                id: "gone".into(),
                version: "1.0.0".into(),
                source: crate::catalog::sources::SourceIdentity::parse("acme/tools")
                    .unwrap()
                    .identity,
                fixture: false,
                reason: crate::catalog::installed::RemovalReason::Explicit,
            }],
            dropped_optional: Vec::new(),
        };
        removal.removed(&plan).await;
        assert_eq!(trusted(), false);
        // No `tool.` settings are offered as a removed plugin's.
        assert_eq!(
            removal.leftovers().await,
            ["gone", "keyed", "paged"].map(target)
        );
        let shared = StoredSettings {
            file: store.path().display().to_string(),
            values: Some(1),
        };
        let own = StoredSettings {
            file: page.join("gone.json").display().to_string(),
            values: None,
        };
        let stored = removal.stored_data(vec![target("gone")]).await;
        assert_eq!(stored[0].settings, [own, shared]);
        assert_eq!(stored[0].paths.len(), 1);
        assert!(!stored[0].in_use);
        let owned = || tools.backend_owners().owner("gone").unwrap().is_some();
        removal
            .remove_settings(InstalledKind::Tool, "gone")
            .await
            .unwrap();
        assert!(store.load("tool.gone").unwrap().is_empty() && !page.join("gone.json").exists());
        assert!(data.join("gone").exists() && owned());
        removal
            .remove_data(InstalledKind::Tool, "gone")
            .await
            .unwrap();
        assert!(!data.join("gone").exists() && !owned());
        assert_eq!(removal.leftovers().await, ["keyed", "paged"].map(target));
        tools.shutdown().await;
        logger.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn leftover_data_is_only_what_a_removed_plugin_left_behind() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("plugins");
        for id in [
            "acme.gone",
            "acme.installed",
            "vosu.tools.gone",
            // Migration staging, and names no plugin id can have.
            ".af2-stage-acme.gone",
            "notes",
            "vosu.play",
        ] {
            fs::create_dir_all(data.join(id)).unwrap();
        }
        fs::write(data.join("acme.gone/cache.db"), [0; 40]).unwrap();
        fs::create_dir(data.join("acme.gone/nested")).unwrap();
        fs::write(data.join("acme.gone/nested/more"), [0; 2]).unwrap();
        fs::write(data.join("acme.file"), "not a data folder").unwrap();
        let store = Arc::new(plugin::settings::PluginSettingsStore::open(root.path()));
        for id in ["acme.gone", "acme.keyed", "acme.installed", "not-a-plugin"] {
            let values = serde_json::json!({"API_KEY": "sentinel-key", "RATE": 1});
            store.store(id, values.as_object().unwrap()).unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.path(), data.join("acme.link")).unwrap();
        let logger = crate::logging::Logger::new(
            root.path(),
            crate::logging::LoggerOptions::default(),
            Arc::new(crate::logging::StdoutConsole),
        )
        .unwrap();
        let host = PluginHost::new(
            logger.clone(),
            Arc::new(plugin::settings::PluginSettingsService::new(store.clone())),
            tokio::runtime::Handle::current(),
        );
        let settings_file = store.path().to_owned();
        let removal = RootRemoval {
            settings_file: settings_file.clone(),
            handoff: Arc::new(RootHandoff::for_test(
                host,
                data.clone(),
                semver::Version::new(2, 0, 0),
            )),
            runtime: OnceLock::new(),
            restart: Arc::default(),
            suspended: parking_lot::Mutex::default(),
            known: OnceLock::new(),
        };
        // Nothing is offered before the present plugins are known.
        assert!(removal.leftovers().await.is_empty());
        let _ = removal
            .known
            .set(Arc::new(|| Some(BTreeSet::from(["acme.installed".into()]))));
        let target = |id: &str| DataTarget {
            kind: InstalledKind::Plugin,
            id: id.into(),
        };
        assert_eq!(
            removal.leftovers().await,
            ["acme.gone", "acme.keyed", "vosu.tools.gone"].map(target)
        );
        let settings = vec![StoredSettings {
            file: settings_file.display().to_string(),
            values: Some(2),
        }];
        let stored = removal
            .stored_data(
                ["acme.gone", "acme.keyed", "acme.absent"]
                    .map(target)
                    .into(),
            )
            .await;
        assert_eq!(
            stored,
            [
                StoredData {
                    target: target("acme.gone"),
                    paths: vec![StoredPath {
                        path: data.join("acme.gone").display().to_string(),
                        bytes: Some(42),
                    }],
                    settings: settings.clone(),
                    in_use: false,
                },
                StoredData {
                    target: target("acme.keyed"),
                    paths: Vec::new(),
                    settings,
                    in_use: false,
                }
            ]
        );
        let shown = serde_json::to_string(&stored).unwrap();
        assert!(!shown.contains("sentinel-key") && !shown.contains("API_KEY"));
        // Deleting the data keeps the settings, and the other way round.
        removal
            .remove_data(InstalledKind::Plugin, "acme.gone")
            .await
            .unwrap();
        assert!(!data.join("acme.gone").exists());
        assert!(data.join("vosu.tools.gone").exists());
        assert_eq!(store.load("acme.gone").unwrap()["API_KEY"], "sentinel-key");
        removal
            .remove_settings(InstalledKind::Plugin, "acme.gone")
            .await
            .unwrap();
        let reopened = plugin::settings::PluginSettingsStore::open(root.path());
        assert!(reopened.load("acme.gone").unwrap().is_empty());
        assert_eq!(reopened.load("acme.keyed").unwrap().len(), 2);
        assert_eq!(
            removal.leftovers().await,
            ["acme.keyed", "vosu.tools.gone"].map(target)
        );
        logger.shutdown().await.unwrap();
    }
    use crate::catalog::{
        installed::{Removal, RemovalReason},
        sources::SourceIdentity,
    };
    use crate::plugin::{self, PluginInstanceId};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn removed_clears_in_process_handoff_entry() {
        vosu_proptest::bounded!(async {
            let root = tempfile::tempdir().unwrap();
            let logger = crate::logging::Logger::new(
                root.path(),
                crate::logging::LoggerOptions::default(),
                Arc::new(crate::logging::StdoutConsole),
            )
            .unwrap();
            let host = PluginHost::new(
                logger.clone(),
                Arc::new(plugin::settings::PluginSettingsService::new(Arc::new(
                    plugin::settings::PluginSettingsStore::open(root.path()),
                ))),
                tokio::runtime::Handle::current(),
            );
            let loaded = plugin::load_bundled(
                &semver::Version::parse("2.0.0-alpha.2").unwrap(),
                &plugin::ValidationSnapshot::default(),
                &[plugin::BundledPlugin {
                    manifest: concat!(
                        "kind='plugin'\nmanifest_version=1\nid='test.removal.inproc'\n",
                        "name='Removal In-Process'\nversion='1.0.0'\n",
                        "host='>=2.0.0-alpha.1, <3.0.0'\nabi_version=1\nruntime='in-process'\n",
                    ),
                    settings_schema: None,
                    namespace_schemas: &[],
                    action_schemas: &[],
                    vtable: vosu_plugin_testkit::echo::vosu_plugin_vtable,
                }],
            )
            .unwrap();
            let instance = PluginInstanceId::new(1 << 32);
            host.create_instance(instance, &loaded[0], root.path().join("data"), None)
                .unwrap();

            let handoff = Arc::new(RootHandoff::for_test(
                Arc::clone(&host),
                root.path().join("data"),
                semver::Version::parse("2.0.0-alpha.2").unwrap(),
            ));
            let managed = Arc::new(
                super::super::plugin_management::ManagedPlugin::installed_in_process(
                    instance, &loaded[0], None, None,
                ),
            );
            handoff.insert_in_process_for_test("test.removal.inproc".into(), managed);
            assert!(handoff.in_process("test.removal.inproc").is_some());

            let restart = Arc::new(RestartRequired::default());
            let removal = RootRemoval {
                handoff: Arc::clone(&handoff),
                runtime: OnceLock::new(),
                restart,
                suspended: parking_lot::Mutex::default(),
                known: OnceLock::new(),
                settings_file: root.path().join("settings.json"),
            };
            let plan = RemovalPlan {
                removals: vec![Removal {
                    kind: InstalledKind::Plugin,
                    id: "test.removal.inproc".into(),
                    version: "1.0.0".into(),
                    source: SourceIdentity::parse("18-lab-dev/vosu-tools")
                        .unwrap()
                        .identity,
                    fixture: false,
                    reason: RemovalReason::Explicit,
                }],
                dropped_optional: Vec::new(),
            };
            removal.removed(&plan).await;
            assert!(
                handoff.in_process("test.removal.inproc").is_none(),
                "RootRemoval::removed must clear uninstalled catalog in-process entries"
            );

            let destroy = Arc::clone(&host);
            tokio::task::spawn_blocking(move || destroy.destroy_all(Duration::from_secs(2)))
                .await
                .unwrap();
            logger.shutdown().await.unwrap();
        });
    }
}

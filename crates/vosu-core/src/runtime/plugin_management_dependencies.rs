//! Dashboard joins over installed manifests. The plugin host supplies current
//! availability; the roster also preserves manifests of stopped plugins.
use super::*;
use crate::catalog::{
    install::{InstalledKind, read_manifest},
    resolver::{DependencyIndex, DependencySource, add_usage},
};
use std::collections::{BTreeMap, BTreeSet};
use vosu_plugin_api::manifest::{PackageKind, PackageManifest, PluginManifest, files};

impl Package {
    pub(super) fn read_refused(directory: &std::path::Path) -> Option<Self> {
        let text = files::read_file(directory, "manifest.toml", files::MAX_MANIFEST_BYTES).ok()?;
        let manifest = PackageManifest::parse(&text).ok()?.into_plugin().ok()?;
        Some(Self::manifest_only(manifest))
    }

    fn manifest_only(manifest: PluginManifest) -> Self {
        Self {
            linux_user_namespaces: manifest.linux_user_namespaces(),
            id: manifest.id,
            name: manifest.name,
            version: manifest.version,
            runtime: manifest.runtime,
            provides: manifest.provides,
            requires: manifest.requires,
            optional: manifest.optional,
            process: None,
            library_digest: Mutex::new(None),
            settings_schema: None,
        }
    }
}

impl PluginManagement {
    pub(in crate::runtime) fn attach_tools(&mut self, tools: &Arc<crate::tools::ToolRegistry>) {
        self.tools = Arc::downgrade(tools);
        // One startup switch covers local official builds of plugins and tools.
        tools.set_local_official(self.local_official.enabled());
    }

    pub(in crate::runtime) fn dependency_source(self: &Arc<Self>) -> DependencySource {
        let owner = Arc::downgrade(self);
        Arc::new(move || {
            owner
                .upgrade()
                .map_or_else(DependencyIndex::default, |owner| {
                    owner.dependency_inventory(&owner.roster_snapshot()).0
                })
        })
    }

    /// Every plugin id present in any state: bundled, installed, local and
    /// development packages, including stopped, refused and staged ones.
    pub(in crate::runtime) fn known_ids(&self) -> BTreeSet<String> {
        let mut ids: BTreeSet<String> = self.staged.lock().keys().cloned().collect();
        for plugin in self.roster_snapshot() {
            ids.extend(plugin.current_package().map(|package| package.id.clone()));
            ids.extend(plugin.refused_package.as_ref().map(|p| p.id.clone()));
        }
        // A package too broken to read still sits in the folder of its id.
        ids.extend(
            self.local_plugins_dir
                .iter()
                .filter_map(|root| std::fs::read_dir(root).ok())
                .flatten()
                .flatten()
                .filter_map(|entry| entry.file_name().into_string().ok()),
        );
        if let Some((runtime, _)) = &self.catalog
            && let Some(installed) = runtime.installed()
        {
            ids.extend(
                installed
                    .snapshot()
                    .records
                    .into_iter()
                    .filter(|record| record.kind == InstalledKind::Plugin)
                    .map(|record| record.id),
            );
        }
        ids
    }

    fn dependency_inventory(
        &self,
        roster: &[Arc<ManagedPlugin>],
    ) -> (DependencyIndex, BTreeMap<String, Arc<Package>>) {
        let snapshot = self.host.validation_snapshot_shared();
        let live: BTreeSet<_> = snapshot
            .providers
            .iter()
            .map(|provider| provider.id.as_str())
            .collect();
        let mut index = DependencyIndex::new(&snapshot.core_revisions);
        let mut packages = BTreeMap::new();
        for plugin in roster {
            if let Some(package) = plugin.current_package() {
                if plugin.trust == Trust::Installed
                    && plugin.failure.is_some()
                    && package.process.is_none()
                {
                    // The committed manifest still describes a plugin that
                    // could not be loaded, even if its library is unusable.
                    continue;
                }
                if packages.contains_key(&package.id) {
                    continue;
                }
                index.add_plugin(
                    &package.id,
                    &package.name,
                    live.contains(package.id.as_str()),
                    plugin.trust == Trust::Bundled,
                    &package.provides,
                );
                packages.insert(package.id.clone(), package);
            }
        }
        if let Some((runtime, _)) = &self.catalog
            && let Some(installed) = runtime.installed()
        {
            for record in installed.snapshot().records {
                if record.kind != InstalledKind::Plugin || packages.contains_key(&record.id) {
                    continue;
                }
                let Ok(PackageManifest::Plugin(manifest)) =
                    read_manifest(installed.layout(), &record)
                else {
                    continue;
                };
                let package = Arc::new(Package::manifest_only(manifest));
                index.add_plugin(&package.id, &package.name, false, false, &package.provides);
                packages.insert(package.id.clone(), package);
            }
        }
        (index, packages)
    }

    pub(super) fn listed(&self) -> Vec<(PluginInstanceId, Value)> {
        let roster = self.roster_snapshot();
        let (index, packages) = self.dependency_inventory(&roster);
        let mut reverse = BTreeMap::new();
        let mut dependencies = BTreeMap::new();
        for package in packages.values() {
            let resolved = index.resolve(Some(&package.id), &package.requires, &package.optional);
            add_usage(
                &mut reverse,
                &resolved,
                PackageKind::Plugin,
                &package.id,
                &package.name,
            );
            dependencies.insert(package.id.as_str(), resolved);
        }
        if let Some(tools) = self.tools.upgrade() {
            tools.visit_dashboard_packages(|tool| {
                let resolved = index.resolve(None, &tool.requires, &tool.optional);
                add_usage(
                    &mut reverse,
                    &resolved,
                    PackageKind::Tool,
                    &tool.id,
                    &tool.name,
                );
            });
        }
        if let Some(handler) = &self.overlay_root {
            for overlay in handler.overlay.dependency_manifests() {
                let fields = overlay.fields();
                let resolved = index.resolve(None, fields.requires, fields.optional);
                add_usage(
                    &mut reverse,
                    &resolved,
                    PackageKind::Overlay,
                    fields.id,
                    fields.name,
                );
            }
        }
        let mut views = Vec::with_capacity(roster.len());
        for plugin in &roster {
            let mut view = self.view(plugin, None);
            if let Some(version) = view["id"].as_str().and_then(|id| self.staged_version(id)) {
                view["restart_required"] = json!(true);
                view["staged_version"] = json!(version);
            }
            if let Some(id) = view["id"].as_str() {
                let resolved = json!(dependencies.get(id).map(Vec::as_slice).unwrap_or_default());
                let users = json!(reverse.get(id).map(Vec::as_slice).unwrap_or_default());
                view["dependencies"] = resolved;
                view["used_by"] = users;
            } else if let Some(package) = &plugin.refused_package {
                // Preserve the existing unidentified roster row; its parsed
                // manifest is only used to explain what it needed.
                view["dependencies"] =
                    json!(index.resolve(Some(&package.id), &package.requires, &package.optional,));
            }
            views.push((plugin.instance, view));
        }
        views
    }
}

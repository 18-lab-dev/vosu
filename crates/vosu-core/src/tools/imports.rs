use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use vosu_plugin_api::manifest::{ToolManifest, files, settings::MAX_SETTINGS_SCHEMA_BYTES};

use super::{PackageKind, ToolRegistry, catalog, settings};
use crate::plugin::approval::RevokedApprovals;

/// What was saved about a tool id and its folder before an import: `None` for
/// an id nothing was saved about.
pub(crate) struct ClearedImport {
    trust: Vec<(String, Option<super::Saved>)>,
    folder: PathBuf,
    approvals: RevokedApprovals,
}

impl ToolRegistry {
    /// Switches on local official builds of tools (the `local-official-builds`
    /// startup switch, shared with plugins).
    pub(crate) fn set_local_official(&self, enabled: bool) {
        self.local_official
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
    }

    pub(crate) fn local_official(&self) -> bool {
        self.local_official
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Whether an import of `id` is a local build of a tool installed from an
    /// official catalog source: it replaces the catalog copy's files in place.
    /// The record stays, so the catalog version can return, but it vouches for
    /// nothing meanwhile.
    pub(crate) fn local_official_replacement(&self, id: &str) -> bool {
        self.local_official()
            && self.catalog.as_ref().is_some_and(|store| {
                store
                    .map_record(PackageKind::Tool, id, catalog::official_record)
                    .unwrap_or(false)
            })
    }

    /// Whether a local build has replaced the catalog version of `entry`.
    pub(super) fn replaced_by_local_build(&self, entry: &super::Entry) -> bool {
        entry.source != "dev"
            && self.catalog.as_ref().is_some_and(|store| {
                store
                    .map_record(PackageKind::Tool, &entry.id, |record| record.local_build)
                    .unwrap_or(false)
            })
    }

    pub(crate) fn set_trusted(&self, id: &str, trusted: bool) -> io::Result<()> {
        super::replaces::edit_saved(&self.config, Some(self), |saved| {
            let changed = saved.get(id).is_some_and(|state| state.trusted) != trusted;
            if changed {
                saved.entry(id.to_owned()).or_default().trusted = trusted;
            }
            Ok(changed)
        })
    }

    /// The package `id` was uninstalled: whoever uses this id or folder next
    /// is trusted and approved anew.
    pub(crate) fn forget_removed(&self, id: &str) -> io::Result<()> {
        self.forget_backend(id);
        self.revoke_local_approvals(&self.data.join(id))?;
        self.set_trusted(id, false)
    }

    /// Tool ids with a data folder or saved page settings. Blocking.
    pub(crate) fn stored_ids(&self) -> std::collections::BTreeSet<String> {
        let names = |folder: PathBuf| {
            std::fs::read_dir(folder)
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|entry| Some((entry.file_type().ok()?, entry.file_name())))
                .filter_map(|(kind, name)| Some((kind, name.into_string().ok()?)))
        };
        let data = self.tool_data("");
        let folders = names(data).filter_map(|(kind, name)| kind.is_dir().then_some(name));
        let settings = names(self.config.join("settings")).filter_map(|(kind, name)| {
            let id = name.strip_suffix(".json")?;
            kind.is_file().then(|| id.to_owned())
        });
        folders.chain(settings).collect()
    }

    /// Whether a package with this id exists in any state, readable or not.
    pub(crate) fn has_package(&self, id: &str) -> bool {
        self.entries
            .lock()
            .values()
            .any(|entry| entry.id == id || entry.root.file_name().is_some_and(|name| name == id))
    }

    pub(crate) fn import_root(&self) -> &Path {
        &self.data
    }

    pub(crate) async fn lock_import(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.gate.lock().await
    }

    pub(crate) fn discover_import(&self, id: &str) -> Result<(), String> {
        self.entry(id)?.error.clone().map_or(Ok(()), Err)
    }

    pub(crate) fn import_destination(&self, id: &str) -> Result<PathBuf, String> {
        let destination = if let Ok(entry) = self.entry(id) {
            if entry.source == "dev" || entry.root.parent() != Some(self.data.as_path()) {
                return Err(format!(
                    "Tool id {id} is already in use outside the local tools folder"
                ));
            }
            entry.root.clone()
        } else {
            self.data.join(id)
        };
        if self
            .roots
            .iter()
            .any(|(path, source)| *source == "dev" && same_directory(path, &destination))
        {
            return Err("The destination is used by an explicit development tool".into());
        }
        Ok(destination)
    }

    /// Takes trust, approvals and sessions away before the new files become
    /// visible to any registry or tool-host snapshot, including ones still
    /// tied to the old folder. No import inherits them, whatever catalog
    /// record exists beside it. Blocking.
    pub(crate) fn prepare_import(&self, id: &str, destination: &Path) -> io::Result<ClearedImport> {
        let previous: Vec<_> = self
            .entries
            .lock()
            .iter()
            .filter(|(_, entry)| {
                entry.root == destination
                    || cfg!(windows) && same_directory(&entry.root, destination)
            })
            .map(|(key, entry)| (key == &entry.id, Arc::clone(entry)))
            .collect();
        let mut cleared = ClearedImport {
            trust: self.clear_saved_trust(id, &previous)?,
            folder: destination.to_owned(),
            approvals: RevokedApprovals::default(),
        };
        match self.revoke_local_approvals(destination) {
            Ok(approvals) => cleared.approvals = approvals,
            Err(error) => {
                self.restore_import(cleared)?;
                return Err(error);
            }
        }
        for (primary, entry) in previous {
            entry.package.revoke();
            if primary {
                self.invalidate_tool(&entry.id);
            }
        }
        Ok(cleared)
    }

    /// Makes trust and approvals exactly what they were before
    /// [`Self::prepare_import`], also where there were none.
    pub(crate) fn restore_import(&self, cleared: ClearedImport) -> io::Result<()> {
        super::replaces::edit_saved(&self.config, Some(self), |saved| {
            let mut changed = false;
            for (id, state) in cleared.trust {
                if saved.get(&id) != state.as_ref() {
                    changed = true;
                    match state {
                        Some(state) => saved.insert(id, state),
                        None => saved.remove(&id),
                    };
                }
            }
            Ok(changed)
        })?;
        // The import may have approved its own backend.
        self.revoke_local_approvals(&cleared.folder)?;
        self.restore_local_approvals(cleared.approvals)
    }

    fn clear_saved_trust(
        &self,
        id: &str,
        previous: &[(bool, Arc<super::Entry>)],
    ) -> io::Result<Vec<(String, Option<super::Saved>)>> {
        let mut before = Vec::new();
        super::replaces::edit_saved(&self.config, Some(self), |saved| {
            let displaced = previous
                .iter()
                .filter(|(primary, entry)| *primary && entry.id != id)
                .map(|(_, entry)| entry.id.as_str());
            let mut changed = false;
            for id in std::iter::once(id).chain(displaced) {
                before.push((id.to_owned(), saved.get(id).cloned()));
                if let Some(state) = saved.get_mut(id)
                    && (state.trusted || state.official || state.catalog_source.is_some())
                {
                    changed = true;
                    state.trusted = false;
                    state.official = false;
                    state.catalog_source = None;
                }
            }
            Ok(changed)
        })?;
        Ok(before)
    }

    pub(crate) fn validate_import(root: &Path, tool: &ToolManifest) -> Result<(), String> {
        let entry = format!("{}/{}", tool.ui.root, tool.ui.entry);
        files::confined_file(root, &entry).map_err(|error| error.to_string())?;
        if !matches!(root.join("settings.json").symlink_metadata(), Err(error) if error.kind() == io::ErrorKind::NotFound)
        {
            let schema = files::read_file(root, "settings.json", MAX_SETTINGS_SCHEMA_BYTES)
                .map_err(|error| error.to_string())?;
            settings::Schema::parse(schema.as_bytes())
                .map_err(|error| format!("settings.json: {error}"))?;
        }
        Ok(())
    }
}

fn same_directory(left: &Path, right: &Path) -> bool {
    left == right
        || left
            .canonicalize()
            .ok()
            .is_some_and(|left| right.canonicalize().is_ok_and(|right| left == right))
}

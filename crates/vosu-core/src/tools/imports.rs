use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use vosu_plugin_api::manifest::{ToolManifest, files, settings::MAX_SETTINGS_SCHEMA_BYTES};

use super::{PackageKind, ToolRegistry, catalog, settings};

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
    /// official catalog source: it replaces the catalog copy's files in place,
    /// and the catalog record stays, so trust still comes from that record.
    pub(crate) fn local_official_replacement(&self, id: &str) -> bool {
        self.local_official()
            && self.catalog.as_ref().is_some_and(|store| {
                store
                    .map_record(PackageKind::Tool, id, catalog::official_record)
                    .unwrap_or(false)
            })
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

    /// Clear trust before the new files become visible to any registry or
    /// tool-host snapshot, including ones still tied to the old folder. A
    /// local official build keeps the saved state: its trust comes from the
    /// catalog record, which stays.
    pub(crate) fn prepare_import(
        &self,
        id: &str,
        destination: &Path,
        local_official: bool,
    ) -> io::Result<()> {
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
        if !local_official {
            self.clear_saved_trust(id, &previous)?;
        }
        for (primary, entry) in previous {
            entry.package.revoke();
            if primary {
                self.invalidate_tool(&entry.id);
            }
        }
        Ok(())
    }

    fn clear_saved_trust(
        &self,
        id: &str,
        previous: &[(bool, Arc<super::Entry>)],
    ) -> io::Result<()> {
        super::replaces::edit_saved(&self.config, Some(self), |saved| {
            let mut changed = false;
            let displaced = previous
                .iter()
                .filter(|(primary, _)| *primary)
                .map(|(_, entry)| entry.id.as_str());
            for id in std::iter::once(id).chain(displaced) {
                if let Some(state) = saved.get_mut(id) {
                    changed |= state.trusted || state.official || state.catalog_source.is_some();
                    state.trusted = false;
                    state.official = false;
                    state.catalog_source = None;
                }
            }
            Ok(changed)
        })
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

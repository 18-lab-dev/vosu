use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use vosu_plugin_api::manifest::{ToolManifest, files, settings::MAX_SETTINGS_SCHEMA_BYTES};

use super::{ToolRegistry, settings};

impl ToolRegistry {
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
    /// tool-host snapshot, including ones still tied to the old folder.
    pub(crate) fn prepare_import(&self, id: &str, destination: &Path) -> io::Result<()> {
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
        })?;
        for (primary, entry) in previous {
            entry.package.revoke();
            if primary {
                self.invalidate_tool(&entry.id);
            }
        }
        Ok(())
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

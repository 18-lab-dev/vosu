use std::{
    io,
    path::{Path, PathBuf},
};

use vosu_plugin_api::manifest::{ToolManifest, files, settings::MAX_SETTINGS_SCHEMA_BYTES};

use super::{ToolRegistry, settings};

impl ToolRegistry {
    pub(crate) fn import_root(&self) -> &Path {
        &self.data
    }

    pub(crate) fn discover_import(&self, id: &str) -> Result<(), String> {
        self.entry(id)?.error.clone().map_or(Ok(()), Err)
    }

    pub(crate) fn import_destination(&self, id: &str) -> Result<PathBuf, String> {
        if let Ok(entry) = self.entry(id) {
            if entry.source == "user" && entry.root.parent() == Some(self.data.as_path()) {
                return Ok(entry.root.clone());
            }
            return Err(format!(
                "Tool id {id} is already in use outside the local tools folder"
            ));
        }
        Ok(self.data.join(id))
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

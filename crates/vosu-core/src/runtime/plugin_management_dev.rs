//! Local/development plugin helpers for `PluginManagement`:
//! - `POST /api/plugins/open-root`: ensures `<data>/local-plugins/` exists and
//!   opens it in the system file manager via `FolderOpener`.
//! - Reloading `manifest.toml` + schemas from disk when restarting a local or
//!   development process plugin (`POST /api/plugins/<id>/restart`).

use super::*;

/// One submitted value (`POST /api/plugins/<id>/settings`).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingInput {
    #[serde(rename = "uniqueID")]
    unique_id: String,
    value: Value,
}

/// A refused settings read or write: fixed text naming at most a setting's
/// key, never a submitted value or a storage path.
fn settings_refusal(plugin: &str, error: &SettingsError) -> Response {
    match error {
        SettingsError::Schema(error) => refusal(
            StatusCode::BAD_REQUEST,
            "invalid_settings",
            error.to_string(),
        ),
        SettingsError::Storage(detail) => {
            tracing::warn!(%plugin, %detail, "plugin settings storage failed");
            refusal(
                StatusCode::INTERNAL_SERVER_ERROR,
                "settings_not_saved",
                "vosu could not read or save this plugin's settings",
            )
        }
    }
}

impl PluginManagement {
    /// `id`'s validated `settings_schema`: `Some(None)` for a known plugin
    /// that declares none, `None` for an id no listed or loaded plugin has.
    /// Live catalog in-process plugins have no lifecycle roster entry.
    pub(super) fn settings_schema(&self, id: &str) -> Option<Option<SettingsSchema>> {
        if let Some(plugin) = self.find(id) {
            return plugin
                .current_package()
                .map(|package| package.settings_schema.clone());
        }
        if let Some(plugin) = self
            .catalog
            .as_ref()
            .and_then(|(_, handoff)| handoff.installed_plugin(id))
        {
            return plugin
                .current_package()
                .map(|package| package.settings_schema.clone());
        }
        if let Some(schema) = self.host.schema_for(id) {
            return Some(Some(schema));
        }
        self.host
            .validation_snapshot()
            .providers
            .iter()
            .any(|provider| provider.id == id)
            .then_some(None)
    }

    /// `GET`/`POST /api/plugins/<id>/settings` (A7.1 `PluginSettings`). A
    /// valid write is stored, then delivered once; an invalid one changes
    /// and delivers nothing.
    pub(super) fn settings(
        &self,
        id: &str,
        schema: Option<SettingsSchema>,
        method: &Method,
        body: &[u8],
    ) -> Response {
        let service = self.host.settings();
        if method == Method::GET {
            return match service.dashboard_view(id, schema.as_ref()) {
                Ok(view) => respond(StatusCode::OK, view),
                Err(error) => settings_refusal(id, &error),
            };
        }
        let Some(schema) = schema else {
            return refusal(
                StatusCode::BAD_REQUEST,
                "no_settings",
                "this plugin declares no settings",
            );
        };
        let Ok(inputs) = serde_json::from_slice::<Vec<SettingInput>>(body) else {
            return refusal(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "expected [{\"uniqueID\", \"value\"}]",
            );
        };
        let inputs: Vec<(String, Value)> = inputs
            .into_iter()
            .map(|input| (input.unique_id, input.value))
            .collect();
        let next_overlay_root = match self
            .overlay_root
            .as_ref()
            .map(|handler| handler.resolve_submission(id, &inputs))
            .transpose()
        {
            Ok(resolved) => resolved.flatten(),
            Err(message) => return refusal(StatusCode::BAD_REQUEST, "invalid_settings", message),
        };
        let message = match service.submit(id, &schema, inputs) {
            Ok(message) => message,
            Err(error) => return settings_refusal(id, &error),
        };
        if let (Some(handler), Some(resolved)) = (&self.overlay_root, next_overlay_root) {
            handler.overlay.reload_root(resolved);
        } else {
            self.delivery.settings_changed(id, message);
        }
        match service.dashboard_view(id, Some(&schema)) {
            Ok(view) => respond(StatusCode::OK, view),
            Err(error) => settings_refusal(id, &error),
        }
    }

    pub(super) fn open_plugins_root(&self) -> Response {
        let Some(dir) = &self.local_plugins_dir else {
            return refusal(
                StatusCode::INTERNAL_SERVER_ERROR,
                "open_root_unavailable",
                "local plugins directory is not configured",
            );
        };
        if let Err(error) = std::fs::create_dir_all(dir).and_then(|()| self.opener.open(dir)) {
            return refusal(
                StatusCode::INTERNAL_SERVER_ERROR,
                "open_root_failed",
                format!("could not open local plugins folder: {error}"),
            );
        }
        respond(StatusCode::OK, json!({"ok": true}))
    }

    /// Re-reads `manifest.toml` and schemas from `dir` before restarting a
    /// local/development process plugin. Invalid edits return 400 without
    /// disrupting the running generation.
    pub(super) fn reload_and_restart_dev(
        &self,
        plugin: &ManagedPlugin,
        current_id: &str,
        dir: &std::path::Path,
        generation: u64,
    ) -> Response {
        let mut snapshot = self.host.validation_snapshot();
        // Exclude this plugin's own currently registered identity so reloading
        // its manifest does not trip duplicate-provider validation.
        snapshot
            .providers
            .retain(|provider| provider.id != current_id);
        // Pass `debug_build = false` to `load_development` so an edited
        // manifest requesting `runtime = "in-process"` is refused BEFORE any
        // shared library is `dlopen`'d in core, even in debug builds.
        // (`load_official_test_fixture` already rejects `in-process` before
        // opening any library.)
        let loaded = match plugin.trust {
            #[cfg(feature = "test-harness")]
            Trust::FixtureOfficial => crate::plugin::load_official_test_fixture(
                &self.version,
                &snapshot,
                dir,
                cfg!(debug_assertions),
            ),
            _ => {
                crate::plugin::load_local(&self.version, &snapshot, dir, false, self.local_official)
            }
        };
        let reloaded = match loaded {
            Ok(loaded) => loaded,
            Err(HostError::InProcessRefused { .. }) => {
                return refusal(
                    StatusCode::BAD_REQUEST,
                    "invalid_manifest",
                    "cannot switch a running process plugin to in-process on restart",
                );
            }
            Err(error) => {
                return refusal(
                    StatusCode::BAD_REQUEST,
                    "invalid_manifest",
                    error.to_string(),
                );
            }
        };
        if reloaded.manifest().id != current_id {
            return refusal(
                StatusCode::BAD_REQUEST,
                "invalid_manifest",
                format!(
                    "manifest id changed from {current_id} to {}",
                    reloaded.manifest().id
                ),
            );
        }
        if !matches!(reloaded.execution(), Execution::Process(_)) {
            return refusal(
                StatusCode::BAD_REQUEST,
                "invalid_manifest",
                "cannot switch a running process plugin to in-process on restart",
            );
        }
        let (swapped, started) = self.host.restart_process_generation_with_plugin(
            plugin.instance,
            generation,
            reloaded.clone(),
        );
        if swapped {
            plugin.set_package(Package::of(&reloaded));
        }
        match started {
            Ok(()) | Err(HostError::ProcessStartupFailed(_) | HostError::InstanceLost) => {
                respond(StatusCode::OK, self.view(plugin, None))
            }
            Err(HostError::GenerationChanged) => generation_changed(),
            Err(error @ HostError::State(_)) => {
                refusal(StatusCode::CONFLICT, "busy", error.to_string())
            }
            Err(error) => {
                tracing::warn!(plugin = %current_id, %error, "manual plugin reload/restart failed");
                refusal(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "start_failed",
                    error.to_string(),
                )
            }
        }
    }
}

//! The dashboard's routes for one tool's backend
//! (`docs/v2/tool-backends.md` "Dashboard API"). Routing has already checked
//! the listener, the dashboard's provenance and `X-Vosu-CSRF`.
//!
//! Everything here is blocking: it may hash files, and wait for a process.
use std::{path::PathBuf, sync::Arc};

use axum::{
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use parking_lot::MutexGuard;
use serde::Deserialize;
use serde_json::{Value, json};
use vosu_plugin_api::manifest::{backend_id, files, settings::SettingsSchema};

use super::{Backends, CHANGE_WAIT, Condition, Size, Slot, package};
use crate::{
    catalog::{plans::CatalogOperation, runtime::CatalogRuntime},
    plugin::{
        approval::Sha256Digest,
        settings::{PluginSettingsService, SettingsChangeDelivery as _, SettingsError},
    },
    tools::{
        Entry, ToolRegistry,
        backend_owner::{BackendOwner, DataChoice},
    },
};

/// A refused request: status, stable code and a sentence for people.
#[derive(Debug)]
struct Refusal(StatusCode, &'static str, String);

impl Refusal {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self(status, code, message.into())
    }
    fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code, message)
    }
    fn invalid(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_request", message)
    }
    fn busy(message: impl Into<String>) -> Self {
        Self::conflict("busy", message)
    }
    fn not_saved(error: impl std::fmt::Display) -> Self {
        let message = format!("vosu could not save that: {error}");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "not_saved", message)
    }
    fn not_applicable(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "approval_not_applicable", message)
    }
    fn stale() -> Self {
        Self::conflict(
            "approval_stale",
            "the backend changed since it was shown; review it again",
        )
    }
}

fn respond(status: StatusCode, value: Value) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        axum::Json(value),
    )
        .into_response()
}

fn parse<'a, T: Deserialize<'a>>(body: &'a [u8], expected: &str) -> Result<T, Refusal> {
    serde_json::from_slice(body).map_err(|_| Refusal::invalid(format!("expected {expected}")))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApprovalBody {
    /// The approval also trusts the page, so it names what the page declared.
    manifest_sha256: Sha256Digest,
    backend_sha256: Sha256Digest,
    library_sha256: Sha256Digest,
    #[serde(default)]
    trust_folder: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RestartBody {
    generation: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DataBody {
    choice: DataChoice,
    from: Option<BackendOwner>,
    to: BackendOwner,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingInput {
    #[serde(rename = "uniqueID")]
    unique_id: String,
    value: Value,
}

/// The catalog operation gate, held so that no install, import or removal
/// changes the package meanwhile.
struct Gate(Option<(Arc<CatalogRuntime>, CatalogOperation)>);
impl Gate {
    fn catalog(&self) -> Option<&CatalogRuntime> {
        self.0.as_ref().map(|(catalog, _)| catalog.as_ref())
    }
    fn release(self) {
        if let Some((_, operation)) = self.0 {
            operation.finish(Ok(()));
        }
    }
}

impl Backends {
    fn gate(&self) -> Result<Gate, Refusal> {
        let Some(catalog) = self.parts.catalog.upgrade() else {
            return Ok(Gate(None));
        };
        let operation = catalog
            .plans()
            .begin_operation()
            .map_err(|error| Refusal::busy(error.to_string()))?;
        Ok(Gate(Some((catalog, operation))))
    }
}

impl Slot {
    fn begin(&self) -> Result<MutexGuard<'_, ()>, Refusal> {
        let change = self
            .change
            .try_lock_for(CHANGE_WAIT)
            .ok_or_else(|| Refusal::busy("the backend is starting or stopping; try again"))?;
        if self.now.lock().held {
            return Err(Refusal::busy("the tool's package is being replaced"));
        }
        Ok(change)
    }
}

impl ToolRegistry {
    /// `/api/tools/<id>/backend/<action>` and
    /// `POST /api/tools/<id>/settings/backend`.
    pub(in crate::tools) fn backend_route(
        &self,
        method: &Method,
        id: &str,
        action: &str,
        body: &[u8],
    ) -> Response {
        let answer = self
            .backend_entry(id)
            .and_then(|(backends, entry)| match (method, action) {
                (&Method::GET, "backend/logs") => {
                    let lines = backends.parts.host.process_logs(&backend_id(id));
                    Ok(json!({"id": id, "lines": lines}))
                }
                (&Method::POST, "settings/backend") => {
                    self.save_backend_settings(backends, &entry, body)
                }
                (&Method::POST, "backend/approval") => {
                    self.approve(backends, &entry, body).map(|()| Value::Null)
                }
                (&Method::DELETE, "backend/approval") => {
                    self.revoke(backends, &entry).map(|()| Value::Null)
                }
                (&Method::POST, "backend/restart") => {
                    self.restart(backends, &entry, body).map(|()| Value::Null)
                }
                (&Method::POST, "backend/data") => self
                    .choose_data(backends, &entry, body)
                    .map(|()| Value::Null),
                _ => Err(Refusal::new(
                    StatusCode::NOT_FOUND,
                    "unknown_route",
                    "no such route",
                )),
            });
        self.publish();
        match answer {
            Ok(Value::Null) => match self.entry(id) {
                Ok(entry) => respond(StatusCode::OK, self.tool_view(&entry)),
                Err(error) => respond(
                    StatusCode::NOT_FOUND,
                    json!({"code": "unknown_tool", "error": error}),
                ),
            },
            Ok(value) => respond(StatusCode::OK, value),
            Err(Refusal(status, code, error)) => {
                respond(status, json!({"code": code, "error": error}))
            }
        }
    }

    fn backend_entry(&self, id: &str) -> Result<(&Backends, Arc<Entry>), Refusal> {
        let entry = self
            .entry(id)
            .map_err(|error| Refusal::new(StatusCode::NOT_FOUND, "unknown_tool", error))?;
        let missing = || {
            Refusal::new(
                StatusCode::NOT_FOUND,
                "no_backend",
                "this tool has no backend",
            )
        };
        if !entry.has_backend() {
            return Err(missing());
        }
        let backends = self
            .backends
            .get()
            .ok_or_else(|| Refusal::busy("vosu is still starting"))?;
        Ok((backends, entry))
    }

    /// Records the user's approval of exactly the backend they were shown,
    /// trusts the tool with it, and starts it.
    fn approve(&self, backends: &Backends, entry: &Arc<Entry>, body: &[u8]) -> Result<(), Refusal> {
        let input: ApprovalBody = parse(
            body,
            r#"{"manifest_sha256", "backend_sha256", "library_sha256", optional "trust_folder"}"#,
        )?;
        let gate = backends.gate()?;
        let slot = backends.slot(&entry.id);
        let _change = slot.begin()?;
        self.current(entry)?;
        if !self.needs_consent(entry) {
            return Err(Refusal::not_applicable(
                "this backend does not need an approval",
            ));
        }
        // Read again: what is approved is what is on disk, not a memory of it.
        let fresh = self
            .read_backend(backends, entry)
            .map_err(|_| Refusal::stale())?;
        let (process, backend) = package(&fresh);
        let digests = backend.digests();
        let manifest_sha256 = Sha256Digest(*process.manifest_sha256());
        let unchanged = slot.now.lock().plugin.as_ref().is_some_and(|known| {
            let (known_process, known) = package(known);
            known.digests() == digests
                && known_process.manifest_sha256() == process.manifest_sha256()
        });
        if !unchanged {
            backends.stop(&slot, Condition::Stopped);
            slot.now.lock().plugin = Some(fresh.clone());
        }
        if (digests.backend_sha256, digests.library_sha256)
            != (input.backend_sha256, input.library_sha256)
            || manifest_sha256 != input.manifest_sha256
            || entry.manifest_sha256 != Some(manifest_sha256)
        {
            self.settle(backends, &slot, &entry.id);
            return Err(Refusal::stale());
        }
        match (&entry.catalog, input.trust_folder) {
            (None, Some(folder)) => {
                if entry.source != "dev" || folder != backend.folder() {
                    return Err(Refusal::invalid(
                        "only the folder of a `vosu --tool` tool can be trusted",
                    ));
                }
                let id = backend_id(&entry.id);
                backends.parts.approvals.approve_folder(&id, process)
            }
            (None, None) => backends
                .parts
                .approvals
                .approve_backend(digests.approval(&entry.id, backend.origin().clone())),
            (Some(_), Some(_)) => {
                return Err(Refusal::invalid("a catalog tool has no folder to trust"));
            }
            (Some(_), None) => gate
                .catalog()
                .and_then(CatalogRuntime::installed)
                .ok_or_else(|| Refusal::busy("the catalog is unavailable"))?
                .approve_backend(&entry.id, digests.backend_sha256)
                .map_err(std::io::Error::other),
        }
        .map_err(Refusal::not_saved)?;
        if entry.catalog.is_none() && !self.trusted(entry) {
            self.set_trusted(&entry.id, true)
                .map_err(Refusal::not_saved)?;
        }
        self.settle(backends, &slot, &entry.id);
        gate.release();
        Ok(())
    }

    /// Takes the approval back; the backend stops because of it.
    fn revoke(&self, backends: &Backends, entry: &Arc<Entry>) -> Result<(), Refusal> {
        let gate = backends.gate()?;
        let slot = backends.slot(&entry.id);
        let _change = slot.begin()?;
        self.current(entry)?;
        let nothing = || Refusal::not_applicable("this backend has no approval");
        if entry.catalog.is_some() {
            let known = slot.now.lock().plugin.clone();
            if !known.is_some_and(|plugin| self.consent(&plugin).approved) {
                return Err(nothing());
            }
            gate.catalog()
                .and_then(CatalogRuntime::installed)
                .ok_or_else(|| Refusal::busy("the catalog is unavailable"))?
                .clear_approvals(&[&backend_id(&entry.id)])
                .map_err(Refusal::not_saved)?;
        } else if !backends
            .parts
            .approvals
            .revoke_backend(&entry.id)
            .map_err(Refusal::not_saved)?
        {
            return Err(nothing());
        }
        self.settle(backends, &slot, &entry.id);
        gate.release();
        Ok(())
    }

    /// Starts the backend again from the files as they are now.
    fn restart(&self, backends: &Backends, entry: &Arc<Entry>, body: &[u8]) -> Result<(), Refusal> {
        let RestartBody { generation } = parse(body, r#"{"generation"}"#)?;
        let gate = backends.gate()?;
        let slot = backends.slot(&entry.id);
        let _change = slot.begin()?;
        self.current(entry)?;
        if generation != backends.status(&slot).map_or(0, |status| status.generation) {
            return Err(Refusal::conflict(
                "generation_changed",
                "the backend restarted since it was shown",
            ));
        }
        backends.unload(&slot, Condition::Stopped);
        self.settle(backends, &slot, &entry.id);
        gate.release();
        Ok(())
    }

    fn choose_data(
        &self,
        backends: &Backends,
        entry: &Arc<Entry>,
        body: &[u8],
    ) -> Result<(), Refusal> {
        let DataBody { choice, from, to } = parse(body, r#"{"choice", "from", "to"}"#)?;
        let gate = backends.gate()?;
        let slot = backends.slot(&entry.id);
        let _change = slot.begin()?;
        self.current(entry)?;
        let answered = to == entry.origin()
            && self
                .answer_data_question(&entry.id, from.as_ref(), &to, choice)
                .map_err(Refusal::not_saved)?;
        self.settle(backends, &slot, &entry.id);
        if !answered {
            return Err(Refusal::conflict(
                "data_owner_changed",
                "the question changed since it was shown; look again",
            ));
        }
        gate.release();
        Ok(())
    }

    /// The request was routed before it got its turn.
    fn current(&self, entry: &Arc<Entry>) -> Result<(), Refusal> {
        let same = self
            .entry(&entry.id)
            .is_ok_and(|current| Arc::ptr_eq(&current, entry));
        if same && entry.package.is_live() {
            Ok(())
        } else {
            Err(Refusal::busy("the tool's package just changed; try again"))
        }
    }

    /// The backend's settings schema: the loaded one, or the one on disk while
    /// it is not loaded.
    fn backend_schema(&self, entry: &Entry) -> Result<Option<SettingsSchema>, String> {
        if let Some(plugin) = self.see_backend(entry).and_then(|seen| seen.plugin) {
            return Ok(plugin.settings_schema().cloned());
        }
        let Some(backend) = entry
            .manifest
            .as_ref()
            .and_then(|manifest| manifest.tool.backend.as_ref())
        else {
            return Ok(None);
        };
        let Some(path) = &backend.settings_schema else {
            return Ok(None);
        };
        let text = files::confined_dir(&entry.root, &backend.root)
            .and_then(|root| {
                let limit = vosu_plugin_api::manifest::settings::MAX_SETTINGS_SCHEMA_BYTES;
                files::read_file(&root, path, limit)
            })
            .map_err(|error| error.to_string())?;
        SettingsSchema::parse(&text)
            .map(Some)
            .map_err(|error| error.to_string())
    }

    /// The `backend` member of `GET /api/tools/<id>/settings`. Another
    /// origin's values are not shown: the user has not given them to it.
    pub(in crate::tools) fn backend_settings_view(&self, entry: &Entry) -> Result<Value, String> {
        let Some(schema) = self.backend_schema(entry)? else {
            return Ok(Value::Null);
        };
        let stored = match self.data_question(&entry.id, &entry.origin(), Size::Skip)? {
            Some(_) => serde_json::Map::new(),
            None => self.backend_settings(&entry.id)?,
        };
        let mut view = PluginSettingsService::redacted_view(&schema, stored)
            .map_err(|error| error.to_string())?;
        view["settings"] = view["schema"].take();
        view.as_object_mut()
            .expect("a settings view is an object")
            .remove("schema");
        Ok(view)
    }

    fn save_backend_settings(
        &self,
        backends: &Backends,
        entry: &Arc<Entry>,
        body: &[u8],
    ) -> Result<Value, Refusal> {
        let inputs: Vec<SettingInput> = parse(body, r#"[{"uniqueID", "value"}]"#)?;
        let invalid =
            |message: String| Refusal::new(StatusCode::BAD_REQUEST, "invalid_settings", message);
        let schema = self
            .backend_schema(entry)
            .map_err(invalid)?
            .ok_or_else(|| invalid("this backend has no settings".to_owned()))?;
        let slot = backends.slot(&entry.id);
        let _change = slot.begin()?;
        self.current(entry)?;
        let origin = entry.origin();
        if self
            .data_question(&entry.id, &origin, Size::Skip)
            .map_err(Refusal::not_saved)?
            .is_some()
        {
            return Err(Refusal::conflict(
                "data_owner",
                "the saved settings belong to another source; choose what happens to them first",
            ));
        }
        self.owners
            .set(&entry.id, Some(origin))
            .map_err(Refusal::not_saved)?;
        let id = backend_id(&entry.id);
        let inputs = inputs
            .into_iter()
            .map(|input| (input.unique_id, input.value))
            .collect();
        let message = backends
            .parts
            .host
            .settings()
            .submit(&id, &schema, inputs)
            .map_err(|error| match error {
                SettingsError::Schema(error) => invalid(error.to_string()),
                SettingsError::Storage(error) => Refusal::not_saved(error),
            })?;
        backends.parts.host.settings_changed(&id, message);
        Ok(json!({"result": "success"}))
    }
}

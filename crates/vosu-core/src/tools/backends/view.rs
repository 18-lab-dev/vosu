//! What the dashboard shows about a tool's backend. Nothing here reads a
//! backend file: every digest was taken when the backend was loaded.
use serde_json::{Value, json};

use super::{Condition, PendingTransfer, package};
use crate::{
    plugin::{
        LoadedPlugin,
        approval::BackendConsent,
        backend::BackendDigests,
        process::{
            control::StartupStage,
            supervisor::{FailureReason, ProcessPhase, ProcessStatus},
        },
    },
    tools::{Entry, ToolRegistry, backend_owner::DataQuestion},
};

/// One backend as it is now.
#[derive(Default)]
pub(super) struct Seen {
    pub state: &'static str,
    pub reason: Option<String>,
    pub detail: Option<String>,
    pub question: Option<DataQuestion>,
    pub plugin: Option<LoadedPlugin>,
    pub status: Option<ProcessStatus>,
}

fn failure(reason: &FailureReason) -> (String, String) {
    let code = match reason {
        // The start check says what is wrong with the files or the approval.
        FailureReason::Startup(failure) if failure.stage == StartupStage::Approval => {
            return (failure.code.clone(), failure.message.clone());
        }
        FailureReason::Startup(failure) => failure.stage.as_str(),
        FailureReason::Loss(cause) => cause.reason(),
        FailureReason::Refused(_) => "refused",
    };
    (code.to_owned(), reason.to_string())
}

impl ToolRegistry {
    /// `None` for a web-only tool.
    pub(super) fn see_backend(&self, entry: &Entry) -> Option<Seen> {
        if !entry.has_backend() {
            return None;
        }
        let slot = self
            .backends
            .get()
            .and_then(|backends| Some((backends, backends.slots.lock().get(&entry.id)?.clone())));
        let enabled = self.enabled(entry) && entry.error.is_none();
        let Some((backends, slot)) = slot else {
            return Some(Seen {
                state: if enabled { "starting" } else { "stopped" },
                ..Seen::default()
            });
        };
        let (held, condition, plugin) = {
            let now = slot.now.lock();
            if !now
                .entry
                .as_ref()
                .is_some_and(|known| std::ptr::eq(known.as_ref(), entry))
            {
                // The slot is another package's, of the same id.
                return Some(Seen {
                    state: if enabled && !now.held {
                        "starting"
                    } else {
                        "stopped"
                    },
                    ..Seen::default()
                });
            }
            (now.held, now.condition.clone(), now.plugin.clone())
        };
        let status = backends.status(&slot);
        let mut seen = Seen {
            plugin,
            ..Seen::default()
        };
        let mut because = |code: String, message: String| {
            seen.reason = Some(code);
            seen.detail = Some(message);
        };
        seen.state = match condition {
            _ if held => "stopped",
            Condition::Stopped => "stopped",
            Condition::Checking => "starting",
            Condition::Waiting(reason) => {
                because("requirement".to_owned(), reason);
                "waiting"
            }
            Condition::Migrating(PendingTransfer::Moving) => {
                because(
                    "migrating".to_owned(),
                    "vosu is moving its data from version 1".to_owned(),
                );
                "waiting"
            }
            Condition::Migrating(PendingTransfer::Failed(error)) => {
                because(
                    "migration_failed".to_owned(),
                    format!(
                        "vosu could not move its data from version 1: {error}. Nothing was lost. Fix that, then restart vosu to try again"
                    ),
                );
                "waiting"
            }
            Condition::ApprovalRequired { code, message } => {
                because(code, message);
                "approval_required"
            }
            Condition::DataOwner(question) => {
                because(
                    "data_owner".to_owned(),
                    "its saved data belongs to another source".to_owned(),
                );
                seen.question = Some(question);
                "data_owner"
            }
            Condition::Failed { code, message } => {
                because(code, message);
                "failed"
            }
            Condition::Created => {
                let last = status.as_ref().and_then(|s| s.last_failure.as_ref());
                if let Some(last) = last {
                    let (code, message) = failure(last);
                    because(code, message);
                }
                match status.as_ref().map(|status| &status.phase) {
                    Some(ProcessPhase::Running) => "running",
                    Some(ProcessPhase::Backoff { .. }) => "backoff",
                    Some(ProcessPhase::Failed | ProcessPhase::Stopped) => "failed",
                    Some(ProcessPhase::Starting) | None => "starting",
                }
            }
        };
        seen.status = status;
        Some(seen)
    }

    /// Why the tool cannot be used although its page could be: its backend is
    /// not running.
    pub(in crate::tools) fn blocked_backend(&self, entry: &Entry) -> Option<String> {
        let seen = self.see_backend(entry)?;
        Some(match seen.state {
            "running" => return None,
            "starting" => "The backend is starting".to_owned(),
            "backoff" => "The backend stopped unexpectedly and will restart".to_owned(),
            "approval_required" => "The backend needs your approval".to_owned(),
            "data_owner" => {
                "Its saved data belongs to another source; choose what happens to it".to_owned()
            }
            state => match seen.detail {
                Some(detail) if state == "waiting" => detail,
                Some(detail) => format!("The backend is not running: {detail}"),
                None => "The backend is not running".to_owned(),
            },
        })
    }

    pub(super) fn consent(&self, plugin: &LoadedPlugin) -> BackendConsent {
        let (process, backend) = package(plugin);
        self.backends
            .get()
            .map(|backends| backends.parts.approvals.backend_consent(process, backend))
            .unwrap_or_default()
    }

    /// Whether this backend starts only once the user approved it.
    pub(super) fn needs_consent(&self, entry: &Entry) -> bool {
        let user_namespaces = entry
            .manifest
            .as_ref()
            .and_then(|manifest| manifest.tool.backend.as_ref())
            .is_some_and(|backend| backend.linux_user_namespaces());
        match &entry.catalog {
            Some(origin) => {
                (cfg!(target_os = "linux") && user_namespaces)
                    || !(origin.source.is_official() || self.source_is_trusted(entry))
            }
            None => true,
        }
    }

    /// The `backend` member of a tool's view, `null` for a web-only tool.
    pub(in crate::tools) fn backend_view(&self, entry: &Entry) -> Value {
        let (Some(seen), Some(manifest)) = (self.see_backend(entry), &entry.manifest) else {
            return Value::Null;
        };
        let (Some(needs), Some(declared)) = (&manifest.backend, &manifest.tool.backend) else {
            return Value::Null;
        };
        let (requires, optional) = self.backend_capability_view(needs);
        let page_actions: Vec<_> = declared
            .actions
            .iter()
            .filter(|action| action.page)
            .map(|action| json!({"name": action.name, "title": action.title}))
            .collect();
        let consent = seen.plugin.as_ref().map(|plugin| self.consent(plugin));
        let consent = consent.unwrap_or_default();
        let digests: Option<BackendDigests> = seen
            .plugin
            .as_ref()
            .map(|plugin| package(plugin).1.digests());
        // Only a `--tool` folder can be trusted across rebuilds.
        let folder = seen
            .plugin
            .as_ref()
            .filter(|_| entry.source == "dev")
            .map(|plugin| package(plugin).1.folder().to_owned());
        let status = seen.status.as_ref();
        let delay = status.and_then(|status| match status.phase {
            ProcessPhase::Backoff { delay, .. } => Some(delay.as_millis() as u64),
            _ => None,
        });
        json!({
            "state": seen.state,
            "reason": seen.reason,
            "detail": seen.detail,
            "generation": status.map_or(0, |status| status.generation),
            "crash_events": status.map_or(0, |status| status.crash_events),
            "restarts": status.map_or(0, |status| status.restarts),
            "restart_delay_ms": delay,
            "origin": entry.origin(),
            "linux_user_namespaces": declared.linux_user_namespaces(),
            "requires": requires,
            "optional": optional,
            "page_actions": page_actions,
            "approval": {
                "required": self.needs_consent(entry),
                "approved": consent.approved,
                "trusted_folder": consent.folder,
                "folder": folder,
                "backend_sha256": digests.map(|digests| digests.backend_sha256),
                "library_sha256": digests.map(|digests| digests.library_sha256),
            },
            "data_owner": seen.question,
        })
    }

    pub(in crate::tools) fn backend_has_settings(&self, entry: &Entry) -> bool {
        entry
            .manifest
            .as_ref()
            .and_then(|manifest| manifest.tool.backend.as_ref())
            .is_some_and(|backend| backend.settings_schema.is_some())
    }
}

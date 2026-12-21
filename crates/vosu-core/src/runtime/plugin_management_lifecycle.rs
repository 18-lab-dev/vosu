//! Optional lifecycle actions for a child runtime, independent of the plugin's host instance.
use std::time::Duration;

use tokio::sync::oneshot;
use vosu_plugin_api::{ActionProgress, ActionSessionMode};

use super::*;
use crate::actions::{
    ActionDescriptor, ActionRegistry, InvocationPolicy, InvocationSink, JobFailure, Principal,
    TerminalOutcome,
};

const STATUS_DEADLINE: Duration = Duration::from_millis(750);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Verb {
    Status,
    Start,
    Stop,
    Restart,
}

impl Verb {
    fn name(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
        }
    }
}

pub(super) fn runtime_path(path: &str) -> Option<(String, Verb)> {
    let (id, verb) = path
        .strip_prefix("/api/plugins/")?
        .split_once("/runtime/")?;
    let verb = match verb {
        "start" => Verb::Start,
        "stop" => Verb::Stop,
        "restart" => Verb::Restart,
        _ => return None,
    };
    Some((decode_segment(id)?, verb))
}

fn lifecycle_action(
    host: &PluginHost,
    instance: PluginInstanceId,
    id: &str,
    verb: Verb,
) -> Option<Arc<ActionDescriptor>> {
    let lookup = |verb: Verb| {
        ActionRegistry::get(host, &format!("{id}.{}", verb.name())).filter(|action| {
            action.provider == instance
                && action.provider_id == id
                && action.cli
                && action.session == ActionSessionMode::None
                && action.args_schema.validate_arguments(&json!({})).is_ok()
        })
    };
    // Recognize the whole convention, not an unrelated standalone `status` action.
    let mut requested = None;
    for candidate in [Verb::Status, Verb::Start, Verb::Stop, Verb::Restart] {
        let descriptor = lookup(candidate)?;
        if candidate == verb {
            requested = Some(descriptor);
        }
    }
    requested
}

fn report(view: &mut Value, result: Option<&Value>) {
    let state = result
        .and_then(|value| value.get("state"))
        .and_then(Value::as_str)
        .filter(|state| {
            matches!(
                *state,
                "stopped" | "starting" | "running" | "stopping" | "backoff" | "failed"
            )
        });
    let failure = state.and_then(|_| {
        let failure = result?.get("lastFailure")?;
        let code = failure.get("code")?.as_str()?;
        let message = failure.get("message")?.as_str()?;
        Some(json!({"code": bounded(code, 128), "message": bounded(message, 1024)}))
    });
    view["runtime_state"] = json!(state.unwrap_or("unavailable"));
    view["runtime_failure"] = failure.unwrap_or(Value::Null);
}

fn bounded(text: &str, limit: usize) -> &str {
    &text[..text.floor_char_boundary(limit)]
}

struct Reply(parking_lot::Mutex<Option<oneshot::Sender<TerminalOutcome>>>);

impl InvocationSink for Reply {
    fn progress(&self, _: ActionProgress) {}

    fn finish(&self, result: TerminalOutcome) {
        if let Some(sender) = self.0.lock().take() {
            let _ = sender.send(result);
        }
    }
}

async fn invoke(
    host: &PluginHost,
    action: Arc<ActionDescriptor>,
    deadline: Option<Duration>,
) -> TerminalOutcome {
    let (sender, reply) = oneshot::channel();
    let executor = deadline.map_or_else(
        || host.invocation_executor(),
        |deadline| {
            host.invocation_executor_with_policy(InvocationPolicy {
                deadline,
                ..InvocationPolicy::default()
            })
        },
    );
    if let Err(error) = executor.invoke(
        Principal::Broker,
        action,
        None,
        json!({}),
        Arc::new(Reply(parking_lot::Mutex::new(Some(sender)))),
    ) {
        return TerminalOutcome::Failed(JobFailure {
            code: error.to_string(),
            message: "Could not dispatch the runtime action".into(),
        });
    }
    reply.await.unwrap_or(TerminalOutcome::Cancelled)
}

impl PluginManagement {
    pub(super) async fn list_response(self: Arc<Self>) -> Response {
        static LISTINGS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let permit = LISTINGS
            .acquire()
            .await
            .expect("listing semaphore is never closed");
        let owner = Arc::clone(&self);
        let Ok(mut plugins) = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            owner.listed()
        })
        .await
        else {
            return refusal(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "Could not list plugins",
            );
        };
        futures_util::future::join_all(plugins.iter_mut().filter_map(|(instance, view)| {
            if view["state"] != "running" || view["runtime"] != "in-process" {
                return None;
            }
            let action =
                lifecycle_action(&self.host, *instance, view["id"].as_str()?, Verb::Status)?;
            let host = &self.host;
            Some(async move {
                let result = match invoke(host, action, Some(STATUS_DEADLINE)).await {
                    TerminalOutcome::Succeeded(value) => Some(value),
                    _ => None,
                };
                report(view, result.as_ref());
            })
        }))
        .await;
        let views: Vec<_> = plugins.into_iter().map(|(_, view)| view).collect();
        let mut listing = json!({"plugins": views});
        if self.local_official.enabled() {
            // The dashboard offers "Replace with local build…" for official ids.
            listing["local_official_builds"] = json!(true);
        }
        respond(StatusCode::OK, listing)
    }

    pub(super) async fn runtime_action(&self, id: &str, verb: Verb) -> Response {
        let Some(plugin) = self.managed_plugin(id) else {
            return refusal(StatusCode::NOT_FOUND, "unknown_plugin", "No such plugin");
        };
        let action = plugin
            .current_package()
            .filter(|package| {
                package.runtime == Runtime::InProcess
                    && plugin.inactive.is_none()
                    && plugin.failure.is_none()
            })
            .and_then(|_| lifecycle_action(&self.host, plugin.instance, id, verb));
        let Some(action) = action else {
            return refusal(
                StatusCode::CONFLICT,
                "runtime_not_managed",
                "This plugin does not expose runtime controls",
            );
        };
        match invoke(&self.host, action, None).await {
            TerminalOutcome::Succeeded(result) => {
                let mut view = json!({});
                report(&mut view, Some(&result));
                respond(StatusCode::OK, view)
            }
            TerminalOutcome::Failed(failure) => refusal(
                StatusCode::BAD_GATEWAY,
                bounded(&failure.code, 128),
                bounded(&failure.message, 1024),
            ),
            TerminalOutcome::Cancelled => refusal(
                StatusCode::CONFLICT,
                "cancelled",
                "The runtime action was cancelled",
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_projects_only_the_runtime_fields_and_bounds_failure_text() {
        let mut view = json!({"state": "running"});
        let message = "é".repeat(600);
        report(
            &mut view,
            Some(&json!({
                "state": "backoff",
                "lastFailure": { "code": "exited", "message": message },
                "pid": 42,
            })),
        );
        assert_eq!(
            view,
            json!({
                "state": "running", "runtime_state": "backoff",
                "runtime_failure": { "code": "exited", "message": "é".repeat(512) },
            })
        );
        report(&mut view, Some(&json!({"state": "not_a_state"})));
        assert_eq!(view["runtime_state"], "unavailable");
        assert_eq!(view["runtime_failure"], Value::Null);
    }
}

#[cfg(test)]
#[path = "tests/plugin_runtime_lifecycle.rs"]
mod route_tests;

//! Lock order: instances -> sessions -> state delivery -> action state.
//! No plugin dispatch or sink callback runs while action state is locked.
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde_json::Value;
use vosu_plugin_api::{
    ActionCancel, ActionInvoke, ActionProgress, ActionResult, ActionSessionMode, ActionStatus,
    Caller, CallerKind, CborValue, Message, vosu_status,
};

use super::{InstanceSlot, OwnedMessage, PluginHost};
use crate::actions::{
    ActionDescriptor, ActionRegistry, InvocationError, InvocationExecutor, InvocationId,
    InvocationPolicy, InvocationSink, JobFailure, Principal, PrivateAction, TerminalOutcome,
    private::refuses_private_call,
};
use crate::plugin::{PluginInstanceId, registry::LoadedPlugin, session::SessionHandle};

pub(super) const MAX_INVOCATIONS: usize = 2048;
pub(super) const MAX_RELAYS: usize = 64;

pub(super) struct PendingInvocation {
    pub action: Arc<ActionDescriptor>,
    pub session: Option<SessionHandle>,
    guest_session: bool,
    pub(super) queued_message: Option<OwnedMessage>,
    pub sink: Option<Arc<dyn InvocationSink>>,
    pub deadline: Option<tokio::task::JoinHandle<()>>,
    pub cancelled: bool,
    pub dispatched: bool,
    pub caller: Option<PluginInstanceId>,
}
impl Drop for PendingInvocation {
    fn drop(&mut self) {
        if let Some(task) = self.deadline.take() {
            task.abort();
        }
    }
}

/// A timed-out invocation of a `runtime = "process"` callee waiting out its
/// cancellation grace (§7.6 A5.4). Dropping it cancels the grace timer.
pub(super) struct Grace {
    provider: PluginInstanceId,
    timer: Option<tokio::task::JoinHandle<()>>,
}
impl Drop for Grace {
    fn drop(&mut self) {
        if let Some(task) = self.timer.take() {
            task.abort();
        }
    }
}

pub(super) struct ActionGrant {
    action: String,
    version: semver::VersionReq,
}

#[derive(Default)]
pub(super) struct ActionState {
    pub descriptors: HashMap<String, Arc<ActionDescriptor>>,
    pub grants: HashMap<PluginInstanceId, Vec<ActionGrant>>,
    pub pending: HashMap<InvocationId, PendingInvocation>,
    pub relays: HashMap<(PluginInstanceId, u64), Option<InvocationId>>,
    /// Timed-out process invocations in their grace. Each came from a
    /// pending invocation (at most `MAX_INVOCATIONS` at once) and lasts one
    /// grace, or ends earlier with its callee's answer or loss.
    pub graces: HashMap<InvocationId, Grace>,
    pub next_id: u64,
    pub policy: InvocationPolicy,
    pub cli_updates: Option<tokio::sync::watch::Sender<()>>,
}

impl ActionRegistry for PluginHost {
    fn get(&self, action: &str) -> Option<Arc<ActionDescriptor>> {
        self.action_state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .descriptors
            .get(action)
            .cloned()
    }

    fn list(&self) -> Vec<Arc<ActionDescriptor>> {
        let instances = self.instances.lock().unwrap_or_else(|p| p.into_inner());
        let state = self.action_state.lock().unwrap_or_else(|p| p.into_inner());
        let mut actions: Vec<_> = state
            .descriptors
            .values()
            .filter(|action| matches!(instances.get(&action.provider), Some(InstanceSlot::Live(_))))
            .cloned()
            .collect();
        actions.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        actions
    }
}

impl PluginHost {
    /// Private broker metadata, sorted by exact action id.
    pub fn cli_actions(&self) -> Vec<Arc<ActionDescriptor>> {
        let instances = self.instances.lock().unwrap_or_else(|p| p.into_inner());
        let state = self.action_state.lock().unwrap_or_else(|p| p.into_inner());
        let mut actions: Vec<_> = state
            .descriptors
            .values()
            .filter(|action| {
                action.cli && matches!(instances.get(&action.provider), Some(InstanceSlot::Live(_)))
            })
            .cloned()
            .collect();
        actions.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        actions
    }

    /// Lifecycle-driven invalidation; latest-only and idle without a consumer.
    pub fn subscribe_cli_actions(&self) -> tokio::sync::watch::Receiver<()> {
        let mut state = self.action_state.lock().unwrap_or_else(|p| p.into_inner());
        state
            .cli_updates
            .get_or_insert_with(|| tokio::sync::watch::channel(()).0)
            .subscribe()
    }

    pub fn invocation_executor(&self) -> InvocationExecutor {
        self.invocation_executor_with_policy(self.action_policy())
    }

    pub(super) fn action_policy(&self) -> InvocationPolicy {
        self.action_state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .policy
    }

    #[cfg(any(test, feature = "test-harness"))]
    pub fn set_invocation_policy_for_tests(&self, policy: InvocationPolicy) {
        self.action_state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .policy = policy;
    }

    /// One policy for both jobs and relays; tests may inject a short deadline.
    pub fn invocation_executor_with_policy(&self, policy: InvocationPolicy) -> InvocationExecutor {
        InvocationExecutor {
            host: self.self_ref.clone(),
            policy,
            tool_authority: None,
        }
    }

    pub(super) fn register_actions(&self, instance: PluginInstanceId, plugin: &LoadedPlugin) {
        let manifest = plugin.manifest();
        let mut state = self.action_state.lock().unwrap_or_else(|p| p.into_inner());
        state.grants.insert(
            instance,
            manifest
                .requires
                .iter()
                .chain(&manifest.optional)
                .filter_map(|capability| {
                    capability
                        .id
                        .strip_prefix("action:")
                        .map(|action| ActionGrant {
                            action: action.into(),
                            version: semver::VersionReq::parse(&capability.version)
                                .expect("validated requirement"),
                        })
                })
                .collect(),
        );
        for declaration in &manifest.actions {
            let id = format!("{}.{}", manifest.id, declaration.name);
            state.descriptors.insert(
                id.clone(),
                Arc::new(ActionDescriptor {
                    backend: plugin.backend().map(|backend| PrivateAction {
                        owner: backend.owner.clone(),
                        page: backend.page_actions.contains(&id),
                    }),
                    id,
                    version: semver::Version::parse(&declaration.version)
                        .expect("validated manifest"),
                    provider: instance,
                    provider_id: manifest.id.clone(),
                    title: declaration.title.clone(),
                    session: declaration.session,
                    cli: declaration.cli,
                    args_schema: Arc::clone(
                        &plugin.compiled_action_schemas()[&declaration.args_schema],
                    ),
                    result_schema: Arc::clone(
                        &plugin.compiled_action_schemas()[&declaration.result_schema],
                    ),
                    args_schema_json: Arc::new(
                        serde_json::from_str(&plugin.action_schemas()[&declaration.args_schema])
                            .unwrap_or(Value::Null),
                    ),
                    result_schema_json: Arc::new(
                        serde_json::from_str(&plugin.action_schemas()[&declaration.result_schema])
                            .unwrap_or(Value::Null),
                    ),
                }),
            );
        }
        if let Some(updates) = &state.cli_updates {
            updates.send_replace(());
        }
    }

    /// Moves a registered action to `id` as a backend's private one. Package
    /// loading refuses the reserved namespace, so tests cannot get there by it.
    #[cfg(test)]
    pub(crate) fn make_action_private(
        &self,
        action: &str,
        id: &str,
        backend: PrivateAction,
        cli: bool,
    ) {
        let mut state = self.action_state.lock().unwrap_or_else(|p| p.into_inner());
        let mut descriptor = (*state.descriptors.remove(action).unwrap()).clone();
        descriptor.id = id.into();
        descriptor.backend = Some(backend);
        descriptor.cli = cli;
        state.descriptors.insert(id.into(), Arc::new(descriptor));
    }

    pub(crate) fn prepare_action(
        &self,
        principal: Principal,
        action: Arc<ActionDescriptor>,
        session: Option<String>,
        arguments: Value,
        policy: InvocationPolicy,
    ) -> Result<crate::actions::PreparedInvocation, InvocationError> {
        // First, so no other error tells an outsider about a private action.
        if refuses_private_call(&principal, &action.id, Some(&action)) {
            return Err(InvocationError::PermissionDenied);
        }
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(InvocationError::Unavailable);
        }
        let caller = match &principal {
            Principal::Broker => {
                if !action.cli {
                    return Err(InvocationError::PermissionDenied);
                }
                Caller {
                    kind: CallerKind::Cli,
                    id: "vosux".into(),
                }
            }
            Principal::Tool(owner) => Caller {
                kind: CallerKind::Tool,
                id: owner
                    .tool_id()
                    .ok_or(InvocationError::PermissionDenied)?
                    .into(),
            },
            Principal::Plugin(instance) => Caller {
                kind: CallerKind::Plugin,
                id: self
                    .plugin_id_of(*instance)
                    .ok_or(InvocationError::PermissionDenied)?,
            },
        };
        let handle = {
            let sessions = self.sessions.lock().unwrap_or_else(|p| p.into_inner());
            match (action.session, session.as_deref()) {
                (ActionSessionMode::Required, None) | (ActionSessionMode::None, Some(_)) => {
                    return Err(InvocationError::InvalidSession);
                }
                (_, None) => None,
                (_, Some(id)) => {
                    let handle = sessions
                        .identified_sessions()
                        .find(|(h, _, _)| sessions.public_id_of(*h) == Some(id))
                        .map(|(h, _, _)| h)
                        .ok_or(InvocationError::InvalidSession)?;
                    Some(handle)
                }
            }
        };
        action
            .args_schema
            .validate_arguments(&arguments)
            .map_err(|_| InvocationError::InvalidArguments)?;
        let args =
            CborValue::serialized(&arguments).map_err(|_| InvocationError::InvalidArguments)?;
        // Close detach-vs-reserve: lifecycle removes a session under this lock,
        // then cancels pending invocations after unlocking. Either it observes
        // this reservation, or this check observes its completed removal.
        let sessions = self.sessions.lock().unwrap_or_else(|p| p.into_inner());
        if handle.is_some_and(|handle| !sessions.is_identified(handle)) {
            return Err(InvocationError::InvalidSession);
        }
        let guest_session = handle
            .and_then(|handle| sessions.owner_and_pid(handle))
            .is_some_and(|(owner, _)| owner.as_str() != action.provider_id);
        let id = {
            let mut state = self.action_state.lock().unwrap_or_else(|p| p.into_inner());
            let registered = state
                .descriptors
                .get(&action.id)
                .ok_or(InvocationError::UnknownAction)?;
            if !Arc::ptr_eq(registered, &action) {
                return Err(InvocationError::UnknownAction);
            }
            if let Principal::Plugin(instance) = principal {
                if instance == action.provider {
                    return Err(InvocationError::PermissionDenied);
                }
                if !state.grants.get(&instance).is_some_and(|grants| {
                    grants
                        .iter()
                        .any(|g| g.action == action.id && g.version.matches(&action.version))
                }) {
                    return Err(InvocationError::PermissionDenied);
                }
            }
            if state.pending.len() >= MAX_INVOCATIONS {
                return Err(InvocationError::Capacity);
            }
            state.next_id = state
                .next_id
                .checked_add(1)
                .ok_or(InvocationError::Capacity)?;
            let id = state.next_id;
            let message = Message::ActionInvoke(ActionInvoke {
                invocation: id,
                action: action.id.clone(),
                session: handle.map(|h| h.0),
                caller,
                args,
            });
            // The callee id's CBOR width is part of the frame budget.
            let message = OwnedMessage::from_message(&message, 0)
                .map_err(|_| InvocationError::ArgumentsTooLarge)?;
            state.pending.insert(
                id,
                PendingInvocation {
                    action: Arc::clone(&action),
                    session: handle,
                    guest_session,
                    queued_message: None,
                    sink: None,
                    deadline: None,
                    cancelled: false,
                    dispatched: false,
                    caller: match principal {
                        Principal::Plugin(instance) => Some(instance),
                        _ => None,
                    },
                },
            );
            (id, message)
        };
        drop(sessions);
        Ok(crate::actions::PreparedInvocation {
            host: self.self_ref.clone(),
            id: id.0,
            message: Some(id.1.payload),
            provider: action.provider,
            policy,
            tool_check: None,
        })
    }

    pub(crate) fn discard_prepared_action(&self, id: InvocationId) {
        self.action_state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pending
            .remove(&id);
    }

    pub(crate) fn start_action(
        &self,
        invocation: InvocationId,
        provider: PluginInstanceId,
        message: OwnedMessage,
        sink: Arc<dyn InvocationSink>,
        policy: InvocationPolicy,
    ) -> Result<(), InvocationError> {
        let guest_session = {
            let mut state = self.action_state.lock().unwrap_or_else(|p| p.into_inner());
            let pending = state
                .pending
                .get_mut(&invocation)
                .ok_or(InvocationError::Unavailable)?;
            pending.sink = Some(sink);
            pending.session.filter(|_| pending.guest_session)
        };
        let weak = self.self_ref.clone();
        let timer = self.state_runtime.spawn(async move {
            tokio::time::sleep(policy.deadline).await;
            if let Some(host) = weak.upgrade() {
                host.action_deadline_expired(invocation, policy.grace);
            }
        });
        {
            let mut state = self.action_state.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(pending) = state.pending.get_mut(&invocation) {
                pending.deadline = Some(timer);
            } else {
                timer.abort();
            }
        }
        if let Some(handle) = guest_session {
            match self.queue_guest_action(provider, handle, invocation, message) {
                Ok(()) => {}
                Err(InvocationError::InvalidSession) => {
                    self.discard_prepared_action(invocation);
                    return Err(InvocationError::InvalidSession);
                }
                Err(_) => self.finish_action(
                    invocation,
                    failure("plugin_crashed", "Action provider unavailable"),
                ),
            }
            return Ok(());
        }
        let dispatched = {
            let instances = self.instances.lock().unwrap_or_else(|p| p.into_inner());
            match instances.get(&provider) {
                Some(InstanceSlot::Live(entry)) => entry.instance.dispatch(message),
                _ => Err(crate::plugin::HostError::UnknownInstance),
            }
        };
        if dispatched.is_err() {
            self.finish_action(
                invocation,
                failure("plugin_crashed", "Action provider unavailable"),
            );
        }
        if self.mark_action_dispatched(invocation) {
            let _ = self.dispatch_to_instance(
                provider,
                &Message::ActionCancel(ActionCancel { invocation }),
                0,
            );
        }
        Ok(())
    }

    /// An advisory cancellation that raced dispatch must follow the invoke.
    pub(super) fn mark_action_dispatched(&self, invocation: InvocationId) -> bool {
        self.action_state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pending
            .get_mut(&invocation)
            .is_some_and(|pending| {
                pending.dispatched = true;
                pending.cancelled
            })
    }

    pub(super) fn take_queued_action(&self, invocation: InvocationId) -> Option<OwnedMessage> {
        self.action_state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pending
            .get_mut(&invocation)?
            .queued_message
            .take()
    }

    pub(crate) fn cancel_action(&self, invocation: InvocationId) {
        let provider = {
            let mut state = self.action_state.lock().unwrap_or_else(|p| p.into_inner());
            let Some(pending) = state.pending.get_mut(&invocation) else {
                return;
            };
            if pending.cancelled {
                return;
            }
            pending.cancelled = true;
            if !pending.dispatched {
                return;
            }
            pending.action.provider
        };
        // Advisory only: neither the invocation nor a relay slot is removed.
        let _ = self.dispatch_to_instance(
            provider,
            &Message::ActionCancel(ActionCancel { invocation }),
            0,
        );
    }

    pub(super) fn finish_action(&self, id: InvocationId, result: TerminalOutcome) {
        let pending = self
            .action_state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pending
            .remove(&id);
        if let Some(pending) = pending
            && let Some(sink) = &pending.sink
        {
            sink.finish(result);
        }
    }

    /// The core action deadline elapsed: the invocation becomes
    /// `timed_out`. When its callee is a `runtime = "process"` instance that
    /// received it, core also sends `ACTION_CANCEL` and starts the
    /// invocation's cancellation grace (§7.6 A5.4): an `ACTION_RESULT` for it
    /// before the grace ends proves the instance responsive, and otherwise
    /// [`Self::action_grace_expired`] kills it. The deadline and grace are
    /// decided under one hold of `instances` then `action_state` (the host's
    /// lock order), so no result can fall between them.
    fn action_deadline_expired(&self, id: InvocationId, grace: std::time::Duration) {
        let (pending, cancel) = {
            let instances = self.instances.lock().unwrap_or_else(|p| p.into_inner());
            let mut state = self.action_state.lock().unwrap_or_else(|p| p.into_inner());
            let Some(pending) = state.pending.remove(&id) else {
                return;
            };
            let provider = pending.action.provider;
            let process = matches!(
                instances.get(&provider),
                Some(InstanceSlot::Live(entry)) if entry.instance.is_process()
            );
            let cancel = (pending.dispatched && process).then_some(provider);
            if cancel.is_some() {
                state.graces.insert(
                    id,
                    Grace {
                        provider,
                        timer: None,
                    },
                );
            }
            (pending, cancel)
        };
        if let Some(sink) = &pending.sink {
            sink.finish(failure("timed_out", "Action deadline elapsed"));
        }
        drop(pending);
        let Some(provider) = cancel else {
            return;
        };
        let weak = self.self_ref.clone();
        let timer = self.state_runtime.spawn(async move {
            tokio::time::sleep(grace).await;
            if let Some(host) = weak.upgrade() {
                host.action_grace_expired(id);
            }
        });
        if let Some(entry) = self
            .action_state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .graces
            .get_mut(&id)
        {
            entry.timer = Some(timer);
        }
        let _ = self.dispatch_to_instance(
            provider,
            &Message::ActionCancel(ActionCancel { invocation: id }),
            0,
        );
    }

    /// An invocation's grace ended unanswered: its callee is killed, one
    /// loss (`action_grace_expired`) however many of its invocations were
    /// in grace. The loss fails its other running jobs and relay calls
    /// with `plugin_crashed`; timed-out and terminal jobs keep their state.
    fn action_grace_expired(&self, id: InvocationId) {
        let grace = self
            .action_state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .graces
            .remove(&id);
        let Some(mut grace) = grace else {
            return;
        };
        // This task is the timer itself: nothing to abort.
        grace.timer.take();
        tracing::warn!(
            invocation = id,
            provider = ?grace.provider,
            "a process action ignored its cancellation past the grace; killing the plugin host"
        );
        self.lose_process_instance(
            grace.provider,
            super::super::execution::LossCause::ActionGraceExpired,
        );
    }

    pub(super) fn handle_action_progress(
        &self,
        instance: PluginInstanceId,
        progress: ActionProgress,
    ) -> vosu_status {
        if progress
            .fraction
            .is_some_and(|f| !f.is_finite() || !(0.0..=1.0).contains(&f))
        {
            return vosu_status::VOSU_ERR_INVALID_ARGUMENT;
        }
        let sink = {
            let state = self.action_state.lock().unwrap_or_else(|p| p.into_inner());
            let Some(pending) = state.pending.get(&progress.invocation) else {
                return vosu_status::VOSU_ERR_INVALID_ARGUMENT;
            };
            if pending.action.provider != instance {
                return vosu_status::VOSU_ERR_PERMISSION_DENIED;
            }
            let Some(sink) = pending.sink.as_ref() else {
                return vosu_status::VOSU_ERR_INVALID_ARGUMENT;
            };
            Arc::clone(sink)
        };
        sink.progress(progress);
        vosu_status::VOSU_OK
    }

    pub(super) fn handle_action_result(
        &self,
        instance: PluginInstanceId,
        result: ActionResult,
    ) -> vosu_status {
        let pending = {
            let mut state = self.action_state.lock().unwrap_or_else(|p| p.into_inner());
            let Some(pending) = state.pending.get(&result.invocation) else {
                // A late result for an invocation in its cancellation
                // grace proves the callee responsive: no kill. It is
                // discarded with the same status as in-process, and the
                // job stays `timed_out`.
                if state
                    .graces
                    .get(&result.invocation)
                    .is_some_and(|grace| grace.provider == instance)
                {
                    state.graces.remove(&result.invocation);
                }
                return vosu_status::VOSU_ERR_INVALID_ARGUMENT;
            };
            if pending.action.provider != instance {
                return vosu_status::VOSU_ERR_PERMISSION_DENIED;
            }
            if pending.sink.is_none() {
                return vosu_status::VOSU_ERR_INVALID_ARGUMENT;
            }
            state
                .pending
                .remove(&result.invocation)
                .expect("checked entry")
        };
        let outcome = if result.status == ActionStatus::Ok {
            let value = result
                .value
                .unwrap_or(CborValue::Null)
                .deserialized::<Value>();
            match value {
                Ok(value) if pending.action.result_schema.validate_result(&value).is_ok() => {
                    TerminalOutcome::Succeeded(value)
                }
                _ => failure(
                    "invalid_result",
                    "Action returned a contract-invalid result",
                ),
            }
        } else {
            failure(
                result.code.as_deref().unwrap_or("action_failed"),
                result.message.as_deref().unwrap_or("Action failed"),
            )
        };
        pending
            .sink
            .as_ref()
            .expect("started invocation")
            .finish(outcome);
        vosu_status::VOSU_OK
    }

    /// Production instance-loss seam, shared by shutdown and future process host.
    pub fn action_instance_lost(&self, instance: PluginInstanceId) {
        let pending = {
            let mut state = self.action_state.lock().unwrap_or_else(|p| p.into_inner());
            state.descriptors.retain(|_, d| d.provider != instance);
            state.grants.remove(&instance);
            state.relays.retain(|(caller, _), _| *caller != instance);
            state.graces.retain(|_, grace| grace.provider != instance);
            if let Some(updates) = &state.cli_updates {
                updates.send_replace(());
            }
            let ids: Vec<_> = state
                .pending
                .iter()
                .filter_map(|(id, p)| {
                    (p.action.provider == instance || p.caller == Some(instance)).then_some(*id)
                })
                .collect();
            ids.into_iter()
                .filter_map(|id| state.pending.remove(&id).map(|pending| (id, pending)))
                .collect::<Vec<_>>()
        };
        for (id, entry) in pending {
            if entry.caller == Some(instance) {
                if entry.action.provider != instance && entry.dispatched {
                    let _ = self.dispatch_to_instance(
                        entry.action.provider,
                        &Message::ActionCancel(ActionCancel { invocation: id }),
                        0,
                    );
                }
            } else if let Some(sink) = &entry.sink {
                sink.finish(failure("plugin_crashed", "Action provider unavailable"));
            }
        }
    }

    pub(super) fn action_session_detached(&self, handle: SessionHandle) {
        let ids: Vec<_> = self
            .action_state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pending
            .iter()
            .filter_map(|(id, p)| (p.session == Some(handle)).then_some(*id))
            .collect();
        for id in ids {
            self.cancel_action(id);
        }
    }
}

pub(super) fn failure(code: &str, message: &str) -> TerminalOutcome {
    TerminalOutcome::Failed(JobFailure {
        code: code.into(),
        message: message.into(),
    })
}

#[cfg(test)]
mod tests;

mod host_boundary;

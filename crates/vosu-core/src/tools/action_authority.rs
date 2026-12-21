//! Browser credentials terminate here; core sees only an exact launch principal.
use std::sync::{Arc, Weak};

use crate::actions::{
    ActionDescriptor, ActionRegistry, JobOwner, Principal, ToolAuthority,
    private::{in_private_namespace, page_may_call},
};

use super::{
    Entry, ToolRegistry,
    capabilities::{EmptyRegistry, ForBackend, InstalledCapabilities, Requirement},
    manifest::BackendNeeds,
};

pub(super) const MAX_LAUNCH_SESSIONS: usize = 1024;

pub(super) struct LaunchSession {
    pub tool: String,
    entry: Weak<Entry>,
    owner: JobOwner,
}
impl LaunchSession {
    pub(super) fn new(entry: &Arc<Entry>) -> Self {
        Self {
            tool: entry.id.clone(),
            entry: Arc::downgrade(entry),
            owner: JobOwner::for_tool(entry.identity.clone()),
        }
    }
    pub(super) fn is_live(&self) -> bool {
        self.entry.strong_count() != 0
    }
    /// Whether this session was exchanged for exactly this package discovery.
    pub(super) fn is(&self, entry: &Arc<Entry>) -> bool {
        std::ptr::eq(self.entry.as_ptr(), Arc::as_ptr(entry))
    }
    pub(super) fn owner(&self) -> JobOwner {
        self.owner.clone()
    }
}

pub(super) struct Providers {
    pub actions: Arc<dyn ActionRegistry>,
    pub capabilities: Arc<dyn InstalledCapabilities>,
}
impl Default for Providers {
    fn default() -> Self {
        Self {
            actions: Arc::new(EmptyRegistry),
            capabilities: Arc::new(EmptyRegistry),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Forbidden;

impl ToolRegistry {
    /// Composition injects live loaded-provider metadata. Empty by default.
    pub fn set_action_providers(
        &self,
        actions: Arc<dyn ActionRegistry>,
        capabilities: Arc<dyn InstalledCapabilities>,
    ) {
        {
            let mut providers = self.action_providers.lock();
            *providers = Providers {
                actions,
                capabilities,
            };
            self.topology_generation
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
        self.publish();
    }

    /// The API v1 job registry whose jobs an invalidated session's owner
    /// asks to cancel (API v1 "Tool launch sessions" item 6).
    pub fn set_jobs(&self, jobs: crate::actions::JobRegistry) {
        *self.jobs.lock() = Some(jobs);
    }

    /// Recheck this on every action/job request, using the job's fixed action.
    /// Lock order: sessions -> release -> entries -> release -> saved/state.
    /// Metadata callbacks always run without any registry lock held.
    pub fn authorize_action_session(
        &self,
        token: &str,
        action: &str,
    ) -> Result<Principal, Forbidden> {
        let (entry, owner) = self.session_record(token)?;
        self.authorize_entry(&entry, action, None)?;
        Ok(Principal::Tool(owner))
    }

    /// Authenticate only for owner-scoped job lookup. Before exposing or
    /// cancelling the job, reauthorize its fixed action with the method above.
    pub fn authenticate_action_session(&self, token: &str) -> Result<Principal, Forbidden> {
        let (entry, owner) = self.session_record(token)?;
        self.check_live_entry(&entry)?;
        Ok(Principal::Tool(owner))
    }

    fn session_record(&self, token: &str) -> Result<(Arc<Entry>, JobOwner), Forbidden> {
        let sessions = self.sessions.lock();
        let record = sessions
            .iter()
            .find(|(key, _)| super::equal(key, token))
            .map(|(_, record)| record)
            .ok_or(Forbidden)?;
        Ok((
            record.entry.upgrade().ok_or(Forbidden)?,
            record.owner.clone(),
        ))
    }

    fn check_live_entry(&self, entry: &Arc<Entry>) -> Result<(), Forbidden> {
        if self.stopping.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Forbidden);
        }
        let is_current = self
            .entries
            .lock()
            .get(&entry.id)
            .is_some_and(|current| Arc::ptr_eq(entry, current));
        if !is_current
            || entry.manifest.is_none()
            || entry.error.is_some()
            || !self.enabled_and_trusted(entry)
        {
            return Err(Forbidden);
        }
        Ok(())
    }

    fn validation_snapshot(
        &self,
        installed: &dyn InstalledCapabilities,
    ) -> crate::plugin::ValidationSnapshot {
        // Provider callbacks run before taking the tool entries lock.
        let mut snapshot = installed.validation_snapshot();
        snapshot
            .packages
            .extend(self.entries.lock().values().filter_map(|entry| {
                entry
                    .manifest
                    .as_ref()
                    .map(|manifest| manifest.registration(entry.source))
            }));
        snapshot
    }

    /// Clones the live action/capability providers alongside the matching
    /// `topology_generation` under one `action_providers` lock hold so a
    /// concurrent `set_action_providers` swap can never associate an older
    /// provider instance with the newer topology generation.
    fn action_providers_snapshot(
        &self,
    ) -> (Arc<dyn ActionRegistry>, Arc<dyn InstalledCapabilities>, u64) {
        let providers = self.action_providers.lock();
        let tool_gen = self
            .topology_generation
            .load(std::sync::atomic::Ordering::Acquire);
        (
            providers.actions.clone(),
            providers.capabilities.clone(),
            tool_gen,
        )
    }

    /// Validates `entry` against the current tool + provider topology, hitting
    /// the entry's leaf `(tool_gen, provider_gen)` cache when both generations
    /// are unchanged and the provider reports a monotonic generation.
    fn validate_entry_context(
        &self,
        entry: &Entry,
        manifest: &super::manifest::ToolPackage,
        installed: &dyn InstalledCapabilities,
        tool_gen: u64,
    ) -> Result<(), String> {
        let provider_gen = installed.validation_generation();
        if let Some(provider_gen) = provider_gen
            && entry.context_validated_at(tool_gen, provider_gen)
        {
            return Ok(());
        }
        let snapshot = self.validation_snapshot(installed);
        manifest.validate_context(&snapshot, &self.version, entry.source)?;
        if let Some(provider_gen) = provider_gen
            && self
                .topology_generation
                .load(std::sync::atomic::Ordering::Acquire)
                == tool_gen
            && installed.validation_generation() == Some(provider_gen)
        {
            entry.record_context_validated(tool_gen, provider_gen);
        }
        Ok(())
    }

    fn authorize_entry(
        &self,
        entry: &Arc<Entry>,
        action: &str,
        expected: Option<&ActionDescriptor>,
    ) -> Result<(), Forbidden> {
        self.check_live_entry(entry)?;
        let manifest = entry.manifest.as_ref().ok_or(Forbidden)?;
        let (registry, installed, tool_gen) = self.action_providers_snapshot();
        self.validate_entry_context(entry, manifest, installed.as_ref(), tool_gen)
            .map_err(|_| Forbidden)?;
        let descriptor = registry.get(action).ok_or(Forbidden)?;
        if descriptor.id != action
            || expected.is_some_and(|value| value.version != descriptor.version)
        {
            return Err(Forbidden);
        }
        if manifest.requires.iter().any(|r| {
            if r.id.strip_prefix("action:") == Some(action) {
                !r.satisfied_by_version(&r.id, &descriptor.version)
            } else {
                !r.resolved(registry.as_ref(), installed.as_ref())
            }
        }) {
            return Err(Forbidden);
        }
        // A page declares nothing to call its own backend, and nothing it
        // declares lets it call another one.
        let granted = if descriptor.backend.is_some() || in_private_namespace(action) {
            page_may_call(&entry.identity, &descriptor)
        } else {
            manifest.requires.iter().chain(&manifest.optional).any(|r| {
                r.id.strip_prefix("action:") == Some(action)
                    && r.satisfied_by_version(&r.id, &descriptor.version)
            })
        };
        granted.then_some(()).ok_or(Forbidden)
    }

    /// Revoking one tab never changes any other tab's owner.
    pub fn revoke_action_session(&self, token: &str) {
        self.sessions
            .lock()
            .retain(|key, _| !super::equal(key, token));
    }

    pub(super) fn blocked_capabilities(&self, entry: &Entry) -> Option<String> {
        let manifest = entry.manifest.as_ref()?;
        let (actions, installed, tool_gen) = self.action_providers_snapshot();
        if let Some(reason) = unmet(&manifest.requires, actions.as_ref(), installed.as_ref()) {
            return Some(reason);
        }
        if let Some(reason) = self.unmet_by_backend(entry) {
            return Some(reason);
        }
        self.validate_entry_context(entry, manifest, installed.as_ref(), tool_gen)
            .err()
    }

    /// What keeps `entry`'s backend from running among the things it requires.
    pub(super) fn unmet_by_backend(&self, entry: &Entry) -> Option<String> {
        let backend = entry.manifest.as_ref()?.backend.as_ref()?;
        let (actions, installed, _) = self.action_providers_snapshot();
        unmet(
            &backend.requires,
            actions.as_ref(),
            &ForBackend(installed.as_ref()),
        )
    }

    pub(super) fn capability_view(
        &self,
        entry: &Entry,
    ) -> Option<(serde_json::Value, serde_json::Value)> {
        let manifest = entry.manifest.as_ref()?;
        let (actions, installed, _) = self.action_providers_snapshot();
        let describe = |list: &[Requirement]| describe(list, actions.as_ref(), installed.as_ref());
        Some((describe(&manifest.requires), describe(&manifest.optional)))
    }

    /// The same for what the native backend uses.
    pub(super) fn backend_capability_view(
        &self,
        needs: &BackendNeeds,
    ) -> (serde_json::Value, serde_json::Value) {
        let (actions, installed, _) = self.action_providers_snapshot();
        let installed = ForBackend(installed.as_ref());
        let describe = |list: &[Requirement]| describe(list, actions.as_ref(), &installed);
        (describe(&needs.requires), describe(&needs.optional))
    }
}

/// Presence and provider of every entry of one `requires` or `optional` list.
fn describe(
    requirements: &[Requirement],
    actions: &dyn ActionRegistry,
    installed: &dyn InstalledCapabilities,
) -> serde_json::Value {
    requirements
        .iter()
        .map(|r| {
            serde_json::json!({
                "id": r.id, "version": r.raw_version,
                "satisfied": r.resolved(actions, installed),
                "provider": r.provider(actions, installed),
            })
        })
        .collect()
}

/// Why the first unresolved requirement is unmet.
fn unmet(
    requires: &[Requirement],
    actions: &dyn ActionRegistry,
    installed: &dyn InstalledCapabilities,
) -> Option<String> {
    let missing = requires.iter().find(|r| !r.resolved(actions, installed))?;
    if let Some(reason) = installed.unavailable_reason(&missing.id) {
        return Some(reason);
    }
    let present_version = missing
        .id
        .strip_prefix("action:")
        .and_then(|action| actions.get(action).map(|d| d.version.clone()))
        .or_else(|| installed.version(&missing.id));
    Some(match present_version {
        Some(version) => format!(
            "Requires capability {} {} (provider has {})",
            missing.id, missing.raw_version, version
        ),
        None => format!("Requires capability {} (provider not running)", missing.id),
    })
}

impl ToolAuthority for ToolRegistry {
    fn authorizes(&self, owner: &JobOwner, action: &ActionDescriptor) -> bool {
        let entry = {
            let sessions = self.sessions.lock();
            sessions
                .values()
                .find(|record| record.owner.same(owner))
                .and_then(|record| record.entry.upgrade())
        };
        entry.is_some_and(|entry| {
            owner.tool_id() == Some(entry.id.as_str())
                && self
                    .authorize_entry(&entry, &action.id, Some(action))
                    .is_ok()
        })
    }
}

impl crate::server::api_v1::actions::ActionAuthority for ToolRegistry {
    fn authenticate_action_session(&self, token: &str) -> Option<Principal> {
        ToolRegistry::authenticate_action_session(self, token).ok()
    }

    fn authorize_action_session(&self, token: &str, action: &str) -> Option<Principal> {
        ToolRegistry::authorize_action_session(self, token, action).ok()
    }
}

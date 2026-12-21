//! Read-only installed-provider lookup. Only Live instance entries authorize;
//! creation, loss and destruction immediately cease to provide capabilities.
use super::{InstanceSlot, PluginHost};
use semver::Version;
use vosu_plugin_api::{CapabilityId, covers, parse_capability};

pub mod validation;

pub(super) struct ProvidedCapability {
    pub id: String,
    pub version: Version,
}

/// D8: only native code may name private osu! fields.
fn hidden_from_pages(capability: &str) -> bool {
    covers("field:vosu.osu.internal", capability)
}

impl PluginHost {
    /// What a page may depend on. `field:vosu.osu.internal` and everything
    /// below it is as if absent; see [`Self::native_capability_version`].
    pub fn installed_capability_version(&self, capability: &str) -> Option<Version> {
        if hidden_from_pages(capability) {
            return None;
        }
        self.native_capability_version(capability)
    }

    /// What native code may depend on, private osu! fields included.
    pub fn native_capability_version(&self, capability: &str) -> Option<Version> {
        let kind = parse_capability(capability).ok()?;
        if matches!(kind, CapabilityId::Action(_)) {
            return None;
        }
        // Core namespaces and core resource kinds are always installed. Their
        // schema version, not the application's version, is the public
        // capability version.
        let core_namespace = match kind {
            CapabilityId::Field(field) => crate::state::schema::CORE_NAMESPACES
                .into_iter()
                .find(|ns| covers(ns, field)),
            CapabilityId::Resource(resource) => {
                crate::state::schema::core_resource_namespace(resource)
            }
            CapabilityId::Action(_) | CapabilityId::Game(_) => None,
        };
        if let Some(ns) = core_namespace {
            return self
                .state
                .registry
                .read()
                .unwrap_or_else(|p| p.into_inner())
                .get(ns)
                .map(|schema| schema.version.clone());
        }
        // Only the instances lock is held; no plugin callback or schema lock.
        self.instances
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter_map(|slot| match slot {
                InstanceSlot::Live(entry) => Some(entry),
                _ => None,
            })
            .flat_map(|entry| &entry.capabilities)
            .filter(|provided| {
                provided.id == capability
                    || matches!(kind, CapabilityId::Field(_)) && covers(&provided.id, capability)
            })
            .map(|provided| &provided.version)
            .max()
            .cloned()
    }

    /// The plugin id of the live instance whose provided capability resolves
    /// `capability` at [`Self::installed_capability_version`]'s version.
    /// `None` for core namespaces, actions and unresolved capabilities.
    pub fn installed_capability_provider(&self, capability: &str) -> Option<String> {
        if hidden_from_pages(capability) {
            return None;
        }
        self.native_capability_provider(capability)
    }

    /// The same for [`Self::native_capability_version`].
    pub fn native_capability_provider(&self, capability: &str) -> Option<String> {
        let kind = parse_capability(capability).ok()?;
        if matches!(kind, CapabilityId::Action(_)) {
            return None;
        }
        let core = match kind {
            CapabilityId::Field(field) => crate::state::schema::CORE_NAMESPACES
                .iter()
                .any(|ns| covers(ns, field)),
            CapabilityId::Resource(resource) => {
                crate::state::schema::core_resource_namespace(resource).is_some()
            }
            CapabilityId::Action(_) | CapabilityId::Game(_) => false,
        };
        if core {
            return None;
        }
        self.instances
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter_map(|slot| match slot {
                InstanceSlot::Live(entry) => Some(entry),
                _ => None,
            })
            .flat_map(|entry| {
                entry
                    .capabilities
                    .iter()
                    .map(move |provided| (&entry.plugin_id, provided))
            })
            .filter(|(_, provided)| {
                provided.id == capability
                    || matches!(kind, CapabilityId::Field(_)) && covers(&provided.id, capability)
            })
            .max_by(|(_, a), (_, b)| a.version.cmp(&b.version))
            .map(|(plugin, _)| plugin.clone())
    }
}

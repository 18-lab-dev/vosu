use crate::state::schema::{CORE_NAMESPACES, CORE_RESOURCE_KINDS, SchemaRegistry};
use vosu_plugin_api::manifest::{Capability, PackageManifest, Requirement};

/// Construct from the actual core schema registry and compiled bundled manifests,
/// never from catalogs. These providers have no installable node or reference.
#[derive(Debug, Default)]
pub struct BuiltinProviders {
    capabilities: Vec<(String, String)>,
}
impl BuiltinProviders {
    pub fn from_registry(registry: &SchemaRegistry, bundled: &[PackageManifest]) -> Self {
        let mut core = Self::from_core(CORE_NAMESPACES.into_iter().filter_map(|namespace| {
            registry
                .get(namespace)
                .map(|schema| (namespace, &schema.version))
        }));
        for manifest in bundled {
            for Capability { id, version, .. } in manifest.fields().provides {
                core.capabilities.push((id.clone(), version.clone()));
            }
        }
        core
    }

    pub(super) fn from_core<'a>(
        revisions: impl IntoIterator<Item = (&'a str, &'a semver::Version)>,
    ) -> Self {
        let mut capabilities = Vec::new();
        for (namespace, version) in revisions {
            let version = version.to_string();
            capabilities.push((format!("field:{namespace}"), version.clone()));
            for (resource, _) in CORE_RESOURCE_KINDS
                .iter()
                .filter(|(_, owner)| *owner == namespace)
            {
                capabilities.push((format!("resource:{resource}"), version.clone()));
            }
        }
        Self { capabilities }
    }
    pub(in crate::catalog) fn satisfies(&self, requirement: &Requirement) -> bool {
        self.capabilities.iter().any(|(id, version)| {
            vosu_plugin_api::covers(id, &requirement.id) && requirement.satisfied_by(id, version)
        })
    }
}

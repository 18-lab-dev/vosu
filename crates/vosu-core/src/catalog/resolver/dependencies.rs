//! Read-only dashboard edges. Unlike an install plan, this view keeps going
//! when a requirement is missing and never considers uninstalled candidates.
use super::BuiltinProviders;
use std::{collections::BTreeMap, sync::Arc};
use vosu_plugin_api::manifest::{Capability, PackageKind, Requirement, ToolManifest};
use vosu_surface::dependencies::PluginDependency;

pub type DependencySource = Arc<dyn Fn() -> DependencyIndex + Send + Sync>;

#[derive(Default)]
pub struct DependencyIndex {
    core: BuiltinProviders,
    plugins: Vec<Provider>,
    capabilities: BTreeMap<String, Vec<(usize, String)>>,
}

#[derive(Debug)]
struct Provider {
    id: String,
    name: String,
    enabled: bool,
    bundled: bool,
}

impl DependencyIndex {
    pub(crate) fn new(core_revisions: &[(String, semver::Version)]) -> Self {
        Self {
            core: BuiltinProviders::from_core(
                core_revisions
                    .iter()
                    .map(|(id, version)| (id.as_str(), version)),
            ),
            ..Self::default()
        }
    }

    pub(crate) fn add_plugin(
        &mut self,
        id: &str,
        name: &str,
        enabled: bool,
        bundled: bool,
        provides: &[Capability],
    ) {
        let index = self.plugins.len();
        self.plugins.push(Provider {
            id: id.into(),
            name: name.into(),
            enabled,
            bundled,
        });
        for capability in provides {
            self.capabilities
                .entry(capability.id.clone())
                .or_default()
                .push((index, capability.version.clone()));
        }
    }

    fn provider(
        &self,
        requirement: &Requirement,
        consumer_plugin: Option<&str>,
    ) -> Option<&Provider> {
        // Probe only exact and dotted ancestor keys. R0 uses the same SDK
        // coverage and semver predicate for installed providers.
        let id = requirement.id.as_str();
        std::iter::once(id)
            .chain(id.rmatch_indices('.').map(|(end, _)| &id[..end]))
            .filter_map(|key| self.capabilities.get(key).map(|entries| (key, entries)))
            .flat_map(|(key, entries)| {
                entries
                    .iter()
                    .map(move |(index, version)| (key, *index, version))
            })
            .filter(|(key, index, version)| {
                consumer_plugin != Some(self.plugins[*index].id.as_str())
                    && requirement.satisfied_by(key, version)
            })
            .min_by_key(|(_, index, _)| {
                let provider = &self.plugins[*index];
                (!provider.enabled, !provider.bundled, *index)
            })
            .map(|(_, index, _)| &self.plugins[index])
    }

    /// The plugins one tool uses, through its page or through its backend.
    pub fn resolve_tool(&self, tool: &ToolManifest) -> Vec<PluginDependency> {
        let (requires, optional): (&[_], &[_]) = tool
            .backend
            .as_ref()
            .map_or((&[], &[]), |b| (&b.requires, &b.optional));
        self.resolve(
            None,
            tool.shared.requires.iter().chain(requires),
            tool.shared.optional.iter().chain(optional),
        )
    }

    pub fn resolve<'c>(
        &self,
        consumer_plugin: Option<&str>,
        requires: impl IntoIterator<Item = &'c Capability>,
        optional: impl IntoIterator<Item = &'c Capability>,
    ) -> Vec<PluginDependency> {
        let mut groups = BTreeMap::new();
        // A required capability makes the supplying plugin required even
        // when the same plugin also supplies optional capabilities.
        let capabilities = requires
            .into_iter()
            .map(|cap| (false, cap))
            .chain(optional.into_iter().map(|cap| (true, cap)));
        for (optional, cap) in capabilities {
            let Ok(requirement) = Requirement::parse(&cap.id, &cap.version) else {
                continue;
            };
            if self.core.satisfies(&requirement) {
                continue;
            }
            let provider = self.provider(&requirement, consumer_plugin);
            let name = provider.map_or(cap.id.as_str(), |p| p.name.as_str());
            let key = provider.map_or((true, cap.id.as_str()), |p| (false, p.id.as_str()));
            let capabilities = &mut groups
                .entry(key)
                .or_insert_with(|| PluginDependency {
                    plugin_id: provider.map(|p| p.id.clone()),
                    name: name.to_owned(),
                    optional,
                    satisfied: provider.is_some_and(|p| p.enabled),
                    capabilities: Vec::new(),
                })
                .capabilities;
            // A page and its backend may both use one capability.
            if !capabilities.contains(&cap.id) {
                capabilities.push(cap.id.clone());
            }
        }
        groups.into_values().collect()
    }
}

#[derive(serde::Serialize)]
pub(crate) struct Usage {
    pub kind: &'static str,
    pub id: String,
    pub name: String,
    pub optional: bool,
}

pub(crate) fn add_usage(
    reverse: &mut BTreeMap<String, Vec<Usage>>,
    dependencies: &[PluginDependency],
    kind: PackageKind,
    id: &str,
    name: &str,
) {
    let kind = match kind {
        PackageKind::Plugin => "plugin",
        PackageKind::Tool => "tool",
        PackageKind::Overlay => "overlay",
    };
    for dependency in dependencies {
        if let Some(provider) = &dependency.plugin_id {
            let users = reverse.entry(provider.clone()).or_default();
            if !users
                .last()
                .is_some_and(|usage| usage.kind == kind && usage.id == id)
            {
                users.push(Usage {
                    kind,
                    id: id.into(),
                    name: name.into(),
                    optional: dependency.optional,
                });
            }
        }
    }
}

#[cfg(test)]
#[path = "dependency_tests.rs"]
mod tests;

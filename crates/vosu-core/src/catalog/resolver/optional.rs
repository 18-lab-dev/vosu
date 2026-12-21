use super::{
    Edge, Failure, Installed, Node, Resolution, Snapshot, solve::Search,
    version_req::FastVersionReq,
};
use vosu_plugin_api::manifest::{PackageKind, Requirement};

impl Search<'_, '_> {
    /// The required search has already reached closure. Its available provider
    /// set cannot grow during this pass, so one complete pass is the optional
    /// fixed point: adding a grant never installs or activates another provider.
    pub(super) fn resolve_optional(&mut self) -> Result<(), Failure> {
        for consumer_index in 0..self.selected.len() {
            let consumer = self.selected[consumer_index];
            for capability in consumer.requirements(self.snapshot, true) {
                self.tick()?;
                let requirement = Requirement::parse(&capability.id, &capability.version)
                    .map_err(|_| Failure::InvalidInput)?;
                let fast_req = FastVersionReq::for_requirement(&requirement)?;
                let provider = if self.snapshot.builtins.satisfies(&requirement) {
                    None
                } else {
                    let mut provider = None;
                    // Installed providers remain ahead of catalog alternatives.
                    if self.has_installed {
                        for node in self
                            .selected
                            .iter()
                            .copied()
                            .filter(|n| matches!(n, Node::Installed(_)))
                        {
                            if node.satisfies_fast(self.snapshot, &requirement, &fast_req) {
                                provider = Some(node);
                                break;
                            }
                        }
                    }
                    if provider.is_none() {
                        provider = self
                            .selected
                            .iter()
                            .copied()
                            .filter(|n| {
                                matches!(n, Node::Catalog(_))
                                    && n.satisfies_fast(self.snapshot, &requirement, &fast_req)
                            })
                            .min_by_key(|n| match n {
                                Node::Catalog(i) => self.snapshot.candidates[*i].rank(),
                                Node::Installed(_) => unreachable!(),
                            });
                    }
                    let Some(provider) = provider else {
                        continue;
                    };
                    Some(provider)
                };
                self.edges.push(Edge {
                    consumer,
                    provider,
                    requirement,
                    optional: true,
                });
            }
        }
        Ok(())
    }
}

/// An uninstalled plugin that packages in a plan could use but do not need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionalProvider {
    /// Candidate index.
    pub provider: usize,
    /// Candidate indices of the adds with an optional requirement it meets.
    pub consumers: Vec<usize>,
    /// The unmet optional capability ids it would supply, in first-use order.
    pub capabilities: Vec<String>,
}

/// The first ranked eligible provider for every optional requirement of the
/// resolved adds that nothing built-in, installed or planned satisfies. This
/// only names choices: `resolve` never selects one by itself. At most
/// `MAX_REQUIREMENTS` unmet requirements are examined.
pub fn optional_providers(
    snapshot: &Snapshot<'_>,
    resolution: &Resolution,
) -> Vec<OptionalProvider> {
    let taken = |id: &str| {
        let installed = |installed: &Installed<'_>| {
            installed.manifest.kind() == PackageKind::Plugin && installed.manifest.fields().id == id
        };
        snapshot.installed.iter().any(installed)
            || resolution.adds.iter().any(|&add| {
                snapshot.candidates[add].kind == PackageKind::Plugin
                    && snapshot.candidates[add].entry.id == id
            })
    };
    let unmet = resolution.adds.iter().flat_map(|&add| {
        Node::Catalog(add)
            .requirements(snapshot, true)
            .filter(move |capability| {
                // A page and its backend may ask for different versions.
                !resolution.edges.iter().any(|edge| {
                    edge.optional
                        && edge.consumer == Node::Catalog(add)
                        && edge.requirement.id == capability.id
                        && edge.requirement.raw_version == capability.version
                })
            })
            .map(move |capability| (add, capability))
    });
    let mut found: Vec<OptionalProvider> = Vec::new();
    for (consumer, capability) in unmet.take(super::MAX_REQUIREMENTS) {
        let Ok(requirement) = Requirement::parse(&capability.id, &capability.version) else {
            continue;
        };
        let mut matching: Vec<usize> = (0..snapshot.candidates.len())
            .filter(|&i| {
                snapshot.candidates[i].kind == PackageKind::Plugin
                    && Node::Catalog(i).satisfies(snapshot, &requirement)
                    && !taken(&snapshot.candidates[i].entry.id)
            })
            .collect();
        matching.sort_by_key(|&i| snapshot.candidates[i].rank());
        let Some(provider) = matching
            .into_iter()
            .find(|&i| snapshot.candidates[i].eligibility(snapshot).is_ok())
        else {
            continue;
        };
        let index = found
            .iter()
            .position(|choice| choice.provider == provider)
            .unwrap_or_else(|| {
                found.push(OptionalProvider {
                    provider,
                    consumers: Vec::new(),
                    capabilities: Vec::new(),
                });
                found.len() - 1
            });
        let choice = &mut found[index];
        if !choice.consumers.contains(&consumer) {
            choice.consumers.push(consumer);
        }
        if !choice.capabilities.contains(&capability.id) {
            choice.capabilities.push(capability.id.clone());
        }
    }
    found
}

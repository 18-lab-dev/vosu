//! Updates one change cannot work without. A breaking provider release leaves
//! no single-package update that resolves: the updated consumer needs the new
//! provider, and the kept consumers need the old one. This pass asks for both
//! sides at once, so they reach the user as one reviewed plan.
use super::{Failure, Node, Request, RequirementSite, Resolution, Snapshot, resolve};
use semver::Version;
use vosu_plugin_api::manifest::Requirement;

/// `resolve`, then, only if the installed versions make it fail, the same
/// requests plus the updates that would satisfy the failed requirement: the
/// installed provider's, else the requiring package's own. Every added update
/// is a newer eligible version from the exact source that package was
/// installed from. If no set of such updates resolves, the first failure is
/// returned: it describes what the user actually asked for.
///
/// The second value holds the candidate indices of the added updates.
pub fn resolve_with_updates(
    snapshot: &Snapshot<'_>,
    requests: &[Request<'_>],
) -> (Resolution, Vec<usize>) {
    let first = resolve(snapshot, requests);
    let mut updates = Vec::new();
    let mut requests = requests.to_vec();
    let mut next = failed_site(&first).and_then(|site| update_for(snapshot, &requests, site));
    // Every round adds a different installed package, so this ends.
    while let Some(update) = next {
        let candidate = &snapshot.candidates[update];
        requests.push(Request {
            kind: candidate.kind,
            id: &candidate.entry.id,
            source: candidate.source,
        });
        updates.push(update);
        let resolution = resolve(snapshot, &requests);
        if resolution.errors.is_empty() {
            return (resolution, updates);
        }
        next = failed_site(&resolution).and_then(|site| update_for(snapshot, &requests, site));
    }
    (first, Vec::new())
}

/// The requirement the solver could not satisfy (the last site of a conflict).
fn failed_site(resolution: &Resolution) -> Option<&RequirementSite> {
    match resolution.errors.first()? {
        Failure::Missing(site) => Some(site),
        Failure::Conflict(sites) => sites.last(),
        _ => None,
    }
}

fn update_for(
    snapshot: &Snapshot<'_>,
    requests: &[Request<'_>],
    site: &RequirementSite,
) -> Option<usize> {
    let requirement = Requirement::parse(&site.capability, &site.range).ok()?;
    // Newer same-source versions of installed packages not requested yet.
    let updates = || {
        snapshot
            .installed
            .iter()
            .enumerate()
            .filter_map(|(node, installed)| {
                let fields = installed.manifest.fields();
                let kind = installed.manifest.kind();
                if requests.iter().any(|r| r.kind == kind && r.id == fields.id) {
                    return None;
                }
                let index = snapshot.candidates.iter().position(|candidate| {
                    candidate.kind == kind
                        && candidate.entry.id == fields.id
                        && candidate.source == installed.source
                })?;
                let candidate = &snapshot.candidates[index];
                let newer = Version::parse(&candidate.entry.version).ok()?
                    > Version::parse(fields.version).ok()?;
                (newer && candidate.eligibility(snapshot).is_ok()).then_some((node, index))
            })
    };
    updates()
        .find(|(_, index)| {
            snapshot.candidates[*index]
                .entry
                .provides
                .iter()
                .any(|provide| requirement.satisfied_by(&provide.id, &provide.version))
        })
        .or_else(|| {
            updates().find(|(node, _)| {
                let node = Node::Installed(*node);
                node.id(snapshot) == site.consumer
                    && node
                        .requirements(snapshot, false)
                        .any(|cap| cap.id == site.capability && cap.version == site.range)
            })
        })
        .map(|(_, index)| index)
}

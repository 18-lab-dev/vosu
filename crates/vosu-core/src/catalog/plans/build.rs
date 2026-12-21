use super::permissions::{BackendReview, Permission, PermissionChange, changes, permissions};
use crate::{
    catalog::{
        approvals::{Approval, Artifact, BackendArtifact},
        data_owner::DataQuestion,
        resolver::{self, Node, Request, Snapshot},
        sources::SourceIdentity,
        trust::{CurrentPolicy, TrustTier},
    },
    plugin::approval::Sha256Digest,
    state::InternalGrant,
};
use ring::digest::{SHA256, digest};
use serde::Serialize;
use std::sync::Arc;
use vosu_plugin_api::{
    catalog::CatalogEntry,
    manifest::{PackageKind, Runtime},
};

/// Every authority/input revision is pinned, including changes that restore an
/// older value. `snapshot_fingerprint` covers source entries and installed graph
/// metadata, not secrets. Composition computes it from its immutable snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Prerequisites {
    pub source_generation: u64,
    pub trust_generation: u64,
    pub private_generation: u64,
    pub credential_generation: u64,
    pub installed_generation: u64,
    pub limit_generation: u64,
    pub snapshot_fingerprint: [u8; 32],
    pub application: String,
    pub target: String,
    pub max_package_bytes: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Reason {
    Requested,
    Dependency,
    /// An installed package updated because another change in the plan does
    /// not work with its installed version.
    Update,
    /// An optional provider the user chose for this plan. It is recorded as a
    /// dependency, so it leaves again with the last package that uses it.
    Optional,
}

/// Exact public review envelope. Null trust/runtime on web-only adds are retained.
#[derive(Debug, Clone, Serialize)]
pub struct PlanAdd {
    pub id: String,
    #[serde(serialize_with = "serialize_kind")]
    pub kind: PackageKind,
    pub source: SourceIdentity,
    pub version: String,
    /// The installed version this add replaces.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
    pub reason: Reason,
    pub native: bool,
    pub trust: Option<TrustTier>,
    pub runtime: Option<&'static str>,
    pub needs_approval: bool,
    pub requires_internal_paths: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fixture: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub linux_user_namespaces: bool,
    /// What the page of a tool with a backend may use. The backend's own
    /// permissions are in `backend`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub page_permissions: Vec<Permission>,
    /// How this update changes what a tool's page may use. Confirming the plan
    /// accepts it; no approval depends on it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub page_permission_changes: Vec<PermissionChange>,
    /// Present exactly for a tool with a native backend.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<BackendReview>,
}
/// An optional provider this plan does not install. Choosing it means asking
/// for a new plan that names it, which then reviews it as an ordinary add.
#[derive(Debug, Clone, Serialize)]
pub struct OptionalOffer {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub source: SourceIdentity,
    pub version: String,
    /// Ids of the adds that can use it.
    pub used_by: Vec<String>,
    pub capabilities: Vec<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct PlanView {
    pub plan_id: String,
    pub adds: Vec<PlanAdd>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub optional: Vec<OptionalOffer>,
    pub errors: Vec<String>,
}
/// Dependency-first immutable executor input. The full validated entry is pinned,
/// not looked up again by ID. `package_limit_bytes` bounds compressed AND expanded
/// bytes. Downloads use `package_target` and remain public-only/credential-free.
#[derive(Debug)]
pub struct PinnedAdd {
    pub entry: Arc<CatalogEntry>,
    pub kind: PackageKind,
    pub source: SourceIdentity,
    pub fixture: bool,
    pub package_target: String,
    pub package_limit_bytes: u64,
    /// A plugin's native code.
    pub artifact: Option<Artifact>,
    /// A tool's native code.
    pub backend: Option<BackendArtifact>,
    pub reason: Reason,
}
impl PinnedAdd {
    /// Consent to this add's exact native code.
    pub(super) fn approval(&self) -> Option<Approval> {
        self.artifact
            .as_ref()
            .map(Approval::grant)
            .or_else(|| self.backend.clone().map(Approval::Backend))
    }
}
#[derive(Debug)]
pub struct PinnedPlan {
    pub(super) view: PlanView,
    pub(super) prerequisites: Prerequisites,
    pub(super) adds: Vec<PinnedAdd>,
    pub(super) fingerprint: [u8; 32],
    migration_intent: Option<String>,
}
impl PinnedPlan {
    pub fn view(&self) -> &PlanView {
        &self.view
    }
    pub fn prerequisites(&self) -> &Prerequisites {
        &self.prerequisites
    }
    pub fn adds(&self) -> &[PinnedAdd] {
        &self.adds
    }
    pub fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }
    pub(crate) fn migration_intent(&self) -> Option<&str> {
        self.migration_intent.as_deref()
    }
    pub(crate) fn for_migration(mut self, intent_id: String) -> Self {
        self.migration_intent = Some(intent_id);
        self.fingerprint = self.calculate_fingerprint();
        self
    }
    /// Adds what each tool's backend data asks before this plan may go ahead.
    pub(crate) fn with_data_questions(
        mut self,
        ask: impl Fn(&str, &SourceIdentity) -> Result<Option<DataQuestion>, String>,
    ) -> Self {
        for add in &mut self.view.adds {
            let Some(backend) = &mut add.backend else {
                continue;
            };
            match ask(&add.id, &add.source) {
                Ok(question) => backend.data_owner = question,
                Err(error) => self.view.errors.push(format!("{}: {error}", add.id)),
            }
        }
        if !self.view.errors.is_empty() {
            self.adds.clear();
            self.view.adds.clear();
            self.view.optional.clear();
        }
        self.fingerprint = self.calculate_fingerprint();
        self
    }
    pub(super) fn calculate_fingerprint(&self) -> [u8; 32] {
        // All public fields and prerequisites, including the complete input
        // snapshot fingerprint; selected hashes/sizes/URLs are pinned separately.
        let packages: Vec<_> = self
            .adds
            .iter()
            .map(|a| {
                let p = &a.entry.packages[&a.package_target];
                (
                    &a.package_target,
                    &p.url,
                    &p.sha256,
                    p.size,
                    &p.backend_sha256,
                )
            })
            .collect();
        let bytes = serde_json::to_vec(&(
            &self.view,
            &self.prerequisites,
            packages,
            &self.migration_intent,
        ))
        .expect("plan fields are serializable");
        digest(&SHA256, &bytes)
            .as_ref()
            .try_into()
            .expect("SHA-256 length")
    }
}

/// Resolves once; confirmation never invokes the solver. Invalid/empty results
/// remain reviewable error plans with no executable adds. A plan is bounded by
/// resolver limits and a 4 MiB serialized review envelope.
pub fn build(
    snapshot: &Snapshot<'_>,
    requests: &[Request<'_>],
    policy: &CurrentPolicy<'_>,
    prerequisites: Prerequisites,
) -> PinnedPlan {
    build_with_optional(snapshot, requests, &[], policy, prerequisites)
}

/// `build` plus the optional providers the user chose from an earlier plan's
/// `optional` offers. Any other package there is an error, so the list cannot
/// add something the requested packages do not use.
pub fn build_with_optional(
    snapshot: &Snapshot<'_>,
    requests: &[Request<'_>],
    chosen: &[Request<'_>],
    policy: &CurrentPolicy<'_>,
    prerequisites: Prerequisites,
) -> PinnedPlan {
    let requested = |r: &Request<'_>, i: usize| {
        let candidate = &snapshot.candidates[i];
        r.kind == candidate.kind && r.id == candidate.entry.id && r.source == candidate.source
    };
    let (resolution, updates) =
        resolver::resolve_with_updates(snapshot, &[requests, chosen].concat());
    let mut errors: Vec<_> = resolution.errors.iter().map(ToString::to_string).collect();
    if errors.is_empty() {
        for choice in chosen {
            let used = resolution.edges.iter().any(|edge| {
                edge.optional
                    && matches!(edge.consumer, Node::Catalog(_))
                    && matches!(edge.provider, Some(Node::Catalog(i)) if requested(choice, i))
            });
            let installed = snapshot.installed.iter().any(|installed| {
                installed.manifest.kind() == choice.kind
                    && installed.manifest.fields().id == choice.id
            });
            if !used || installed {
                errors.push(format!(
                    "{} is not an optional extra of this plan",
                    choice.id
                ));
            }
        }
    }
    let mut optional: Vec<_> = resolver::optional_providers(snapshot, &resolution)
        .into_iter()
        .map(|offer| {
            let candidate = &snapshot.candidates[offer.provider];
            OptionalOffer {
                id: candidate.entry.id.clone(),
                name: candidate.entry.name.clone(),
                description: candidate.entry.description.clone(),
                source: candidate.source.clone(),
                version: candidate.entry.version.clone(),
                used_by: offer
                    .consumers
                    .iter()
                    .map(|&i| snapshot.candidates[i].entry.id.clone())
                    .collect(),
                capabilities: offer.capabilities,
            }
        })
        .collect();
    if prerequisites.application != snapshot.application.to_string()
        || prerequisites.target != snapshot.target
        || prerequisites.max_package_bytes != snapshot.max_package_bytes
        || prerequisites.source_generation != policy.generation.0
    {
        errors.push("plan prerequisites do not match resolver snapshot".into());
    }
    let mut adds = Vec::new();
    let mut views = Vec::new();
    for i in resolution.adds {
        let candidate = &snapshot.candidates[i];
        let entry = candidate.entry;
        let native = entry.has_native_code(candidate.kind);
        let target = entry.package_target(candidate.kind, snapshot.target);
        let installed = snapshot.installed.iter().find(|installed| {
            installed.manifest.kind() == candidate.kind
                && installed.manifest.fields().id == entry.id
        });
        let artifact = if candidate.kind == PackageKind::Plugin {
            let package = &entry.packages[target];
            let hash = decode_hash(&package.sha256);
            match (hash, entry.runtime) {
                (Some(sha256), Some(runtime)) => Some(Artifact {
                    id: entry.id.clone(),
                    source: candidate.source.clone(),
                    version: entry.version.clone(),
                    sha256,
                    runtime,
                    linux_user_namespaces: entry.linux_user_namespaces.unwrap_or_default(),
                }),
                _ => {
                    errors.push("invalid native artifact metadata".into());
                    continue;
                }
            }
        } else {
            None
        };
        let mut requirement = match artifact.as_ref().map(|a| policy.requirement(a)).transpose() {
            Ok(value) => value,
            Err(error) => {
                errors.push(format!("{}: {error}", entry.id));
                continue;
            }
        };
        let mut backend = None;
        let mut review = None;
        if let Some(declared) = &entry.backend {
            let Some(backend_sha256) = entry.packages[target]
                .backend_sha256
                .as_deref()
                .and_then(decode_hash)
                .map(Sha256Digest)
            else {
                errors.push("invalid native artifact metadata".into());
                continue;
            };
            let previous = installed
                .filter(|installed| installed.source == candidate.source)
                .and_then(|installed| installed.backend)
                .filter(|previous| previous.backend_sha256 == backend_sha256);
            let mut needed =
                policy.backend_requirement(candidate.source, declared.linux_user_namespaces);
            // Commit carries an approval of exactly this backend over.
            needed.needs_approval &= previous.is_none_or(|previous| !previous.is_approved());
            requirement = Some(needed);
            review = Some(BackendReview::new(declared, previous.is_none()));
            backend = Some(BackendArtifact {
                tool: entry.id.clone(),
                source: candidate.source.clone(),
                backend_sha256,
            });
        }
        let page = if candidate.kind == PackageKind::Tool {
            permissions(&entry.requires, &entry.optional)
        } else {
            Vec::new()
        };
        let page_permission_changes = match installed {
            Some(installed) if candidate.kind == PackageKind::Tool => {
                let fields = installed.manifest.fields();
                changes(permissions(fields.requires, fields.optional), &page)
            }
            _ => Vec::new(),
        };
        let reason = if requests.iter().any(|r| requested(r, i)) {
            Reason::Requested
        } else if chosen.iter().any(|r| requested(r, i)) {
            Reason::Optional
        } else if updates.contains(&i) {
            Reason::Update
        } else {
            Reason::Dependency
        };
        let requires_internal_paths = native
            && resolution
                .edges
                .iter()
                .filter(|edge| edge.consumer == Node::Catalog(i))
                .any(|edge| InternalGrant::names_internal_path(&edge.requirement.id));
        let fixture = candidate.source.is_official_fixture();
        views.push(PlanAdd {
            id: entry.id.clone(),
            kind: candidate.kind,
            source: candidate.source.clone(),
            version: entry.version.clone(),
            installed_version: installed
                .map(|installed| installed.manifest.fields().version.to_owned()),
            reason,
            native,
            trust: requirement.map(|r| r.trust),
            runtime: match &artifact {
                Some(artifact) if artifact.runtime == Runtime::InProcess => Some("in-process"),
                _ => native.then_some("process"),
            },
            needs_approval: requirement.is_some_and(|r| r.needs_approval),
            requires_internal_paths,
            fixture,
            linux_user_namespaces: artifact.as_ref().is_some_and(|a| a.linux_user_namespaces)
                || entry
                    .backend
                    .as_ref()
                    .is_some_and(|backend| backend.linux_user_namespaces),
            page_permissions: if review.is_some() { page } else { Vec::new() },
            page_permission_changes,
            backend: review,
        });
        adds.push(PinnedAdd {
            entry: Arc::new(entry.clone()),
            kind: candidate.kind,
            source: candidate.source.clone(),
            fixture,
            package_target: target.into(),
            package_limit_bytes: snapshot.max_package_bytes,
            artifact,
            backend,
            reason,
        });
    }
    if adds.is_empty() && errors.is_empty() {
        errors.push("plan has no adds".into());
    }
    if serde_json::to_vec(&(&views, &optional)).is_ok_and(|v| v.len() > 4 * 1024 * 1024) {
        errors.push("plan review exceeds size limit".into());
    }
    if !errors.is_empty() {
        adds.clear();
        views.clear();
        optional.clear();
    }
    let mut plan = PinnedPlan {
        view: PlanView {
            plan_id: String::new(),
            adds: views,
            optional,
            errors,
        },
        prerequisites,
        adds,
        fingerprint: [0; 32],
        migration_intent: None,
    };
    plan.fingerprint = plan.calculate_fingerprint();
    plan
}
fn decode_hash(value: &str) -> Option<[u8; 32]> {
    if value.len() != 64 {
        return None;
    }
    let mut hash = [0; 32];
    for (byte, pair) in hash.iter_mut().zip(value.as_bytes().chunks_exact(2)) {
        *byte = (pair[0] as char).to_digit(16)? as u8 * 16 + (pair[1] as char).to_digit(16)? as u8;
    }
    Some(hash)
}

fn serialize_kind<S: serde::Serializer>(
    kind: &PackageKind,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(match kind {
        PackageKind::Plugin => "plugin",
        PackageKind::Tool => "tool",
        PackageKind::Overlay => "overlay",
    })
}

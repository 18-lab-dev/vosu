//! Immutable installed provenance and the consent bound to a reviewed plan.
use super::sources::SourceIdentity;
use crate::plugin::approval::Sha256Digest;
use serde::{Deserialize, Serialize, Serializer};
use vosu_plugin_api::manifest::Runtime;

/// Construct only from SDK-validated, hash-verified package metadata. A correct
/// hash establishes integrity, not source trust. Never populate from a saved tier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub id: String,
    pub source: SourceIdentity,
    pub version: String,
    pub sha256: [u8; 32],
    #[serde(serialize_with = "serialize_runtime")]
    pub runtime: Runtime,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub linux_user_namespaces: bool,
}

fn serialize_runtime<S: Serializer>(runtime: &Runtime, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(match runtime {
        Runtime::InProcess => "in-process",
        Runtime::Process => "process",
    })
}

/// The exact native backend of one tool, as its reviewed catalog entry names
/// it. No version and no package hash: a page-only update changes both.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackendArtifact {
    pub tool: String,
    pub source: SourceIdentity,
    pub backend_sha256: Sha256Digest,
}

/// Explicit consent to one exact plan add, not a stored execution approval.
/// Commit produces the stored record from the corresponding verified archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Approval {
    Artifact(Artifact),
    Backend(BackendArtifact),
}
impl Approval {
    /// Called only after explicit confirmation of this exact native plan add.
    pub fn grant(artifact: &Artifact) -> Self {
        Self::Artifact(artifact.clone())
    }
    pub fn matches(&self, artifact: &Artifact) -> bool {
        matches!(self, Self::Artifact(approved) if approved == artifact)
    }
    pub fn matches_backend(&self, backend: &BackendArtifact) -> bool {
        matches!(self, Self::Backend(approved) if approved == backend)
    }
}

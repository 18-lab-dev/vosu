//! Frozen shapes of a tool's private backend (`docs/v2/tool-backends.md`
//! "Frozen host shapes"): what an approval binds, and what a loaded package
//! carries so that core can keep its actions private.
//!
//! [`load_backend`](super::load_backend) constructs a loaded backend; every
//! path that discovers a package or reads a catalog still refuses one.
use std::path::{Path, PathBuf};
use std::{collections::BTreeSet, sync::Arc};

use serde::{Deserialize, Serialize};
use vosu_plugin_api::manifest::{BackendDigest, BackendDigestError, BackendManifest};

use super::approval::{ApprovedRuntime, Sha256Digest};
use crate::identity::ToolPackageIdentity;

/// The digests of one backend, as `BackendManifest::digest` computed them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendDigests {
    pub backend_sha256: Sha256Digest,
    pub library_sha256: Sha256Digest,
}

impl From<BackendDigest> for BackendDigests {
    fn from(digest: BackendDigest) -> Self {
        Self {
            backend_sha256: Sha256Digest(digest.backend_sha256),
            library_sha256: Sha256Digest(digest.library_sha256),
        }
    }
}

/// Where an approved backend came from. It names no version and no package
/// hash: either would ask again after a page-only update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BackendOrigin {
    /// The exact catalog source.
    Installed {
        source: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        fixture: bool,
    },
    /// The canonical absolute package folder of a local package.
    Local { path: PathBuf },
}

/// The user's approval of one exact backend. Kept apart from the plugin
/// [`ApprovalRecord`](super::approval::ApprovalRecord), so neither can be read
/// as the other.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackendApproval {
    /// `tool.<tool id>`.
    pub id: String,
    pub runtime: ApprovedRuntime,
    pub backend_sha256: Sha256Digest,
    pub library_sha256: Sha256Digest,
    pub origin: BackendOrigin,
}

impl BackendDigests {
    /// The approval of `tool_id`'s backend from `origin` with these digests.
    pub fn approval(self, tool_id: &str, origin: BackendOrigin) -> BackendApproval {
        BackendApproval {
            id: vosu_plugin_api::manifest::backend_id(tool_id),
            runtime: ApprovedRuntime::Process,
            backend_sha256: self.backend_sha256,
            library_sha256: self.library_sha256,
            origin,
        }
    }
}

/// What makes a loaded package a tool's backend instead of a plugin.
#[derive(Debug, Clone)]
pub struct LoadedBackend {
    /// The discovered package whose page may call it.
    pub owner: ToolPackageIdentity,
    /// Full ids of the actions that page may call (`BackendHost::page_actions`).
    pub page_actions: Arc<BTreeSet<String>>,
}

/// What the check before every start needs: which files to digest again, and
/// what they were when the package was loaded.
#[derive(Debug, Clone, PartialEq)]
pub struct BackendPackage {
    folder: PathBuf,
    tool_id: String,
    manifest: BackendManifest,
    origin: BackendOrigin,
    loaded: BackendDigests,
}

impl BackendPackage {
    /// Digests the backend in the canonical tool package `folder`.
    pub(super) fn new(
        folder: PathBuf,
        tool_id: String,
        manifest: BackendManifest,
        origin: BackendOrigin,
    ) -> Result<Self, BackendDigestError> {
        let loaded = digest(&manifest, &folder, &tool_id)?;
        Ok(Self {
            folder,
            tool_id,
            manifest,
            origin,
            loaded,
        })
    }

    /// The canonical tool package folder, not the backend root inside it.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn tool_id(&self) -> &str {
        &self.tool_id
    }

    pub fn origin(&self) -> &BackendOrigin {
        &self.origin
    }

    /// The digests taken when the package was loaded. Reads no file.
    pub fn digests(&self) -> BackendDigests {
        self.loaded
    }

    pub fn linux_user_namespaces(&self) -> bool {
        self.manifest.linux_user_namespaces()
    }

    /// Hashes every backend file as it is now.
    pub(super) fn digest_now(&self) -> Result<BackendDigests, BackendDigestError> {
        digest(&self.manifest, &self.folder, &self.tool_id)
    }

    pub(super) fn rebase(&mut self, folder: PathBuf) {
        if let BackendOrigin::Local { path } = &mut self.origin {
            path.clone_from(&folder);
        }
        self.folder = folder;
    }
}

fn digest(
    manifest: &BackendManifest,
    folder: &Path,
    tool_id: &str,
) -> Result<BackendDigests, BackendDigestError> {
    manifest
        .digest(folder, tool_id, super::registry::current_target_triple())
        .map(BackendDigests::from)
}

/// What the catalog knows about one committed backend. The approval gate
/// decides from it; the catalog only reports.
#[derive(Debug, Clone)]
pub(crate) struct RecordedBackend {
    pub origin: BackendOrigin,
    /// As verified at install.
    pub digests: BackendDigests,
    pub approval: Option<BackendApproval>,
    /// Whether current source policy trusts the source, official ones included.
    pub trusted: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn digests() -> BackendDigests {
        BackendDigests::from(BackendDigest {
            backend_sha256: [0xab; 32],
            library_sha256: [0xcd; 32],
        })
    }

    #[test]
    fn the_approval_record_is_frozen_and_binds_no_version() {
        let installed = |fixture| BackendOrigin::Installed {
            source: "acme/tools".into(),
            fixture,
        };
        let expected = |origin: serde_json::Value| {
            json!({"id":"tool.meter","runtime":"process","backend_sha256":"ab".repeat(32),
                "library_sha256":"cd".repeat(32),"origin":origin})
        };
        for (origin, wire) in [
            (
                installed(false),
                json!({"kind":"installed","source":"acme/tools"}),
            ),
            (
                installed(true),
                json!({"kind":"installed","source":"acme/tools","fixture":true}),
            ),
            (
                BackendOrigin::Local {
                    path: "/tools/meter".into(),
                },
                json!({"kind":"local","path":"/tools/meter"}),
            ),
        ] {
            let approval = digests().approval("meter", origin);
            let value = serde_json::to_value(&approval).unwrap();
            assert_eq!(value, expected(wire));
            assert_eq!(
                serde_json::from_value::<BackendApproval>(value).unwrap(),
                approval
            );
        }
    }

    #[test]
    fn a_plugin_record_or_an_unknown_member_is_no_backend_approval() {
        use crate::plugin::approval::{ApprovalRecord, Digests, Provenance};
        let approval = digests().approval("meter", BackendOrigin::Local { path: "/t".into() });
        let backend = serde_json::to_value(&approval).unwrap();
        let plugin = Digests {
            manifest_sha256: Sha256Digest([1; 32]),
            library_sha256: Sha256Digest([2; 32]),
        }
        .record("tool.meter", Provenance::Development { path: "/t".into() });
        let plugin = serde_json::to_value(plugin).unwrap();
        assert!(serde_json::from_value::<BackendApproval>(plugin).is_err());
        assert!(serde_json::from_value::<ApprovalRecord>(backend.clone()).is_err());
        for pointer in ["", "/origin"] {
            let mut extended = backend.clone();
            extended.pointer_mut(pointer).unwrap()["version"] = json!("1.0.0");
            assert!(
                serde_json::from_value::<BackendApproval>(extended).is_err(),
                "{pointer:?}"
            );
        }
    }
}

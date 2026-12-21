//! Loads a tool's private backend (`docs/v2/tool-backends.md`) through the
//! same package path as a process plugin, with the backend root as its folder.
//!
//! This is the one loader that accepts a tool with a `[backend]`. Discovery,
//! imports and catalogs still refuse such a package before they get here.
use std::path::Path;
use std::sync::Arc;

use vosu_plugin_api::manifest::files::{self, MAX_MANIFEST_BYTES};
use vosu_plugin_api::manifest::{HostSupport, PackageManifest};

use super::{Execution, HostError, LoadedPlugin, PackageOrigin, load_package};
use crate::identity::ToolPackageIdentity;
use crate::plugin::backend::{BackendOrigin, BackendPackage, LoadedBackend};

/// Who vouches for the package a backend is loaded from. The caller decides
/// this from its own records, never from the package.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendSource<'a> {
    /// A `--tool` folder, an imported ZIP or a local build. It never inherits
    /// anything from a catalog record with the same tool id.
    Local,
    /// The committed package of a catalog record from exactly `source`.
    Installed {
        source: &'a str,
        fixture: bool,
        official: bool,
    },
}

fn invalid(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> HostError {
    std::io::Error::new(std::io::ErrorKind::InvalidData, error).into()
}

/// Validates the backend of the tool package in `folder`, which `owner`
/// discovered, and digests it. Nothing is approved here and no library is
/// mapped: every start goes through the approval gate, which computes the
/// digest again and compares it with the one taken now.
pub fn load_backend(
    application_version: &semver::Version,
    snapshot: &crate::plugin::ValidationSnapshot,
    folder: &Path,
    owner: &ToolPackageIdentity,
    source: BackendSource<'_>,
) -> Result<LoadedPlugin, HostError> {
    let folder = folder.canonicalize()?;
    let text = files::read_file(&folder, "manifest.toml", MAX_MANIFEST_BYTES).map_err(invalid)?;
    let package = PackageManifest::parse_with_backends(&text)?;
    let (name, official, package_origin, origin) = match source {
        BackendSource::Local => (
            "development",
            false,
            PackageOrigin::Development,
            BackendOrigin::Local {
                path: folder.clone(),
            },
        ),
        BackendSource::Installed {
            source,
            fixture,
            official,
        } => (
            source,
            official,
            PackageOrigin::Installed { official },
            BackendOrigin::Installed {
                source: source.to_owned(),
                fixture,
            },
        ),
    };
    if snapshot.validate(&package, application_version, name, official)? != HostSupport::Supported {
        return Err(HostError::State(
            "tool manifest host range does not support this daemon".into(),
        ));
    }
    let PackageManifest::Tool(tool) = package else {
        return Err(HostError::State("only a tool can have a backend".into()));
    };
    if tool.shared.id != owner.tool_id() {
        return Err(HostError::State(
            "the tool package differs from its discovered identity".into(),
        ));
    }
    let (Some(host), Some(backend)) = (tool.backend_host(), tool.backend) else {
        return Err(HostError::State("the tool has no backend".into()));
    };
    let root = files::confined_dir(&folder, &backend.root).map_err(invalid)?;
    // Before any other backend file is read, so a file that changes meanwhile
    // makes the first start fail instead of running with unchecked schemas.
    let backend = BackendPackage::new(folder, tool.shared.id, backend, origin).map_err(invalid)?;
    let mut loaded = load_package(host.manifest, &text, &root, package_origin, None)?;
    let Execution::Process(process) = &mut loaded.execution else {
        return Err(HostError::ProcessRuntimeUnavailable);
    };
    process.attach_backend(backend);
    loaded.backend = Some(LoadedBackend {
        owner: owner.clone(),
        page_actions: Arc::new(host.page_actions),
    });
    Ok(loaded)
}

#[cfg(test)]
mod tests;

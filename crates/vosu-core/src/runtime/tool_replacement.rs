//! Publishing an imported tool in place of whatever used its id
//! (`docs/v2/tool-backends.md` "Local packages").
//!
//! The old package stops first and waits beside the new one. An import that
//! approves its backend counts only once that backend runs: otherwise the old
//! files come back together with their approval, trust and data owner.
//!
//! Every step before the new files become visible is safe to crash after. The
//! old package then returns at the next start ([`recover`]), at worst without
//! its trust. A new package that is visible without its owner or approval
//! stays stopped and asks for them.
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use vosu_plugin_api::manifest::{BackendDigest, PackageKind, ToolManifest};

use super::{
    imports::ImportError,
    package_swap::{self, REPLACED_PREFIX, backup_path, discard, restore, take_back},
};
use crate::{
    catalog::install::InstalledStore,
    tools::{
        ClearedImport, ToolRegistry,
        backend_owner::{BackendOwner, DataChoice},
    },
};

/// Where the catalog version waits while a local build replaces it. The name
/// alone says that its record still describes it.
const CATALOG_PREFIX: &str = ".catalog-";

pub(super) struct ToolImport<'a> {
    pub tool: &'a ToolManifest,
    pub source: &'a Path,
    pub destination: &'a Path,
    pub exists: bool,
    /// A catalog record describes the tool at `destination`.
    pub replaces_catalog: bool,
    /// Approve exactly this backend, trust the tool and start it.
    pub approve: bool,
    /// Give it the data that belongs to another origin.
    pub hand_over: bool,
}

pub(super) struct ToolImporter {
    pub tools: Arc<ToolRegistry>,
    pub installed: Option<Arc<InstalledStore>>,
}

/// A published tool and everything needed to put the old one back.
pub(super) struct ToolReplacement {
    id: String,
    destination: PathBuf,
    backup: Option<PathBuf>,
    /// The old files are the ones the catalog record describes.
    was_catalog: bool,
    cleared: ClearedImport,
    owner: Option<BackendOwner>,
    /// The import approved its backend, which must therefore start.
    must_start: bool,
    /// It must find everything it requires. A tool that cannot run is no use in
    /// place of one that can.
    must_fit: bool,
}

/// Settles tool imports a crash interrupted, before anything discovers tools.
pub(super) fn recover(tools: &Path, installed: Option<&InstalledStore>) {
    package_swap::settle_interrupted(tools, REPLACED_PREFIX, |_| Ok(()));
    package_swap::settle_interrupted(tools, CATALOG_PREFIX, |id| {
        let installed = installed.ok_or_else(|| io::Error::other("no installed records"))?;
        installed
            .set_local_build(id, false)
            .map_err(io::Error::other)
    });
}

impl ToolImporter {
    fn set_local_build(&self, id: &str, local: bool) -> io::Result<()> {
        self.installed
            .as_ref()
            .ok_or_else(|| io::Error::other("no installed records"))?
            .set_local_build(id, local)
            .map_err(io::Error::other)
    }

    /// Publishes a validated tool. The caller holds the catalog operation gate
    /// and the registry's import gate. Blocking.
    pub(super) fn publish(&self, import: ToolImport<'_>) -> Result<ToolReplacement, ImportError> {
        let ToolImport {
            tool,
            source,
            destination,
            exists,
            replaces_catalog,
            approve,
            hand_over,
        } = import;
        let id = tool.shared.id.as_str();
        // The whole backend must have a digest, or it could never be approved.
        let digests = tool
            .backend
            .as_ref()
            .map(|backend| backend.digest(source, id, super::catalog::catalog_target()))
            .transpose()
            .map_err(|error| ImportError::manifest(error.to_string()))?;
        let approved = digests.filter(|_| approve);
        let owner = self
            .tools
            .backend_owners()
            .owner(id)
            .map_err(ImportError::unavailable)?;
        // Nothing is replaced, yet an earlier local package left data here.
        let new_author = !exists && owner == Some(BackendOwner::Local {});
        if approved.is_some()
            && !hand_over
            && let Some(question) = if new_author {
                self.tools.new_local_data_question(id)
            } else {
                self.tools.local_data_question(id)
            }
            .map_err(ImportError::unavailable)?
        {
            return Err(ImportError::data_owner(question));
        }
        let was_catalog = replaces_catalog
            && self
                .installed
                .as_ref()
                .and_then(|store| {
                    store.map_record(PackageKind::Tool, id, |record| !record.local_build)
                })
                .unwrap_or(false);
        let prefix = if was_catalog {
            CATALOG_PREFIX
        } else {
            REPLACED_PREFIX
        };
        let backup = exists
            .then(|| backup_path(destination, prefix))
            .transpose()
            .map_err(ImportError::io)?;

        self.tools.hold_backend(id);
        let cleared = match self.tools.prepare_import(id, destination) {
            Ok(cleared) => cleared,
            Err(error) => {
                self.tools.release_backend(id);
                return Err(ImportError::io(error));
            }
        };
        let replacement = ToolReplacement {
            id: id.to_owned(),
            destination: destination.to_owned(),
            backup,
            was_catalog,
            cleared,
            owner,
            must_start: approved.is_some(),
            must_fit: approve || replaces_catalog,
        };
        let published =
            package_swap::publish(source, destination, replacement.backup.as_deref(), || {
                if was_catalog {
                    self.set_local_build(id, true)?;
                }
                if new_author {
                    let owners = self.tools.backend_owners();
                    owners.set(id, None).map_err(io::Error::other)?;
                }
                Ok(())
            });
        if let Err(error) = published {
            self.undo(replacement, false);
            return Err(if error.kind() == io::ErrorKind::AlreadyExists {
                ImportError::conflict(
                    "package_exists",
                    format!("A local folder already uses {id}"),
                )
            } else {
                ImportError::io(error)
            });
        }
        if approve && let Err(error) = self.accept(id, destination, approved, hand_over) {
            self.undo(replacement, true);
            return Err(ImportError::io(io::Error::other(error)));
        }
        self.tools.forget_backend(id);
        Ok(replacement)
    }

    /// The one confirmation: trust the tool, approve exactly this backend and
    /// hand the data over.
    fn accept(
        &self,
        id: &str,
        destination: &Path,
        backend: Option<BackendDigest>,
        hand_over: bool,
    ) -> Result<(), String> {
        let failed = |error: io::Error| error.to_string();
        if let Some(digest) = backend {
            self.tools
                .approve_import(id, destination, digest.into())
                .map_err(failed)?;
            if hand_over && let Some(question) = self.tools.local_data_question(id)? {
                self.tools.answer_data_question(
                    id,
                    question.from.as_ref(),
                    &question.to,
                    DataChoice::HandOver,
                )?;
            }
        }
        self.tools.set_trusted(id, true).map_err(failed)
    }

    /// Puts the old package back with everything that belonged to it. The
    /// record is right again before the old files are visible, and not while
    /// the new ones still are. Blocking.
    fn undo(&self, replacement: ToolReplacement, published: bool) {
        let ToolReplacement {
            id,
            destination,
            backup,
            was_catalog,
            cleared,
            owner,
            ..
        } = replacement;
        let backup = backup.as_deref();
        let reset_record = || match was_catalog {
            true => self.set_local_build(&id, false),
            false => Ok(()),
        };
        self.tools.hold_backend(&id);
        let restored = self
            .tools
            .backend_owners()
            .set(&id, owner)
            .map_err(io::Error::other)
            .and_then(|()| {
                if published {
                    restore(&destination, backup, reset_record)
                } else {
                    reset_record()?;
                    take_back(&destination, backup)
                }
            })
            .and_then(|()| self.tools.restore_import(cleared));
        if let Err(error) = restored {
            tracing::warn!(tool = %id, %error, "could not restore the replaced tool completely");
        }
        self.tools.forget_backend(&id);
    }

    /// Discovers the published tool and keeps it, or puts the old one back if
    /// it lacks something or its approved backend does not start.
    pub(super) async fn finish(self, replacement: ToolReplacement) -> Result<(), ImportError> {
        self.tools.rescan_installed().await;
        let id = &replacement.id;
        let failure = Some(id)
            .filter(|_| replacement.must_fit)
            .and_then(|id| self.tools.unmet_by(id))
            .or_else(|| {
                Some(id)
                    .filter(|_| replacement.must_start)
                    .and_then(|id| self.tools.backend_failure(id))
            });
        let Some(failure) = failure else {
            let backup = replacement.backup;
            let _ = tokio::task::spawn_blocking(move || discard(backup)).await;
            return Ok(());
        };
        let id = replacement.id.clone();
        let had_previous = replacement.backup.is_some();
        let tools = Arc::clone(&self.tools);
        let gate = tools.lock_import().await;
        let undone = tokio::task::spawn_blocking(move || self.undo(replacement, true)).await;
        drop(gate);
        tools.rescan_installed().await;
        undone.map_err(|error| ImportError::io(io::Error::other(error)))?;
        let outcome = if had_previous {
            "its previous version was restored"
        } else {
            "it was not installed"
        };
        Err(ImportError::conflict(
            "replacement_failed",
            format!("{id} did not start, so {outcome}: {failure}"),
        ))
    }
}

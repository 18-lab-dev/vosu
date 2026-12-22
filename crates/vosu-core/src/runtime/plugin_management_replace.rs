//! Replacing a plugin from a validated ZIP import while vosu runs.
//!
//! A process package is swapped in place: the instances that run the old
//! package (a local one at the destination, or the catalog-installed one a
//! local official build replaces) are stopped first, the new tree is
//! published with the old one kept beside it, and the new package starts
//! with the same plugin id, so it keeps the id's `<data>/plugins/<id>` data
//! directory and its core-stored settings. If it does not start, the old
//! tree is restored and the old instance runs again.
//!
//! Core never unloads a mapped in-process library, so an in-process package
//! is only staged: it runs from the next start, and the listing marks the
//! plugin `restart_required` until then.
use std::io;
use std::path::{Path, PathBuf};

use super::*;
use crate::catalog::install::RuntimeHandoff;
use crate::plugin::approval::RevokedApprovals;
use crate::plugin::process::control::StartupStage;
use crate::runtime::imports::ImportError;
use crate::runtime::package_swap::{
    self, REPLACED_PREFIX, backup_path, discard, restore, settle_interrupted, take_back,
};

/// What an import replaces a plugin with.
pub(in crate::runtime) enum Candidate {
    /// A validated process package, rebased onto its destination on publish.
    Process(Box<LoadedPlugin>),
    /// A validated in-process package of this version; it runs from the next
    /// start.
    InProcess { version: String },
}

/// What a replacement did beyond publishing the package.
#[derive(Debug, Default)]
pub(in crate::runtime) struct Replacement {
    /// Why the published package is not running yet.
    pub errors: Vec<String>,
    /// The package is staged and runs from the next start.
    pub restart_required: bool,
}

/// Settles replacements a crash interrupted.
pub(crate) fn recover_replaced_packages(root: &Path) {
    settle_interrupted(root, REPLACED_PREFIX, |_| Ok(()));
}

/// Publishes `source` at `destination`, moving an existing package to its
/// backup first, and returns that backup.
fn publish(source: &Path, destination: &Path, exists: bool) -> io::Result<Option<PathBuf>> {
    let backup = exists
        .then(|| backup_path(destination, REPLACED_PREFIX))
        .transpose()?;
    if let Err(error) = package_swap::publish(source, destination, backup.as_deref(), || Ok(())) {
        if let Err(restore) = take_back(destination, backup.as_deref()) {
            tracing::warn!(%restore, "could not restore the replaced plugin folder");
        }
        return Err(error);
    }
    Ok(backup)
}

impl PluginManagement {
    /// Publishes a validated import at `destination` and runs it in place of
    /// whatever ran `id` before; see the module docs. `approve` records the
    /// published package's exact digests as approved first; only a build
    /// with local official builds accepts it, for the dashboard's explicit
    /// replace action.
    pub(in crate::runtime) fn replace_package(
        &self,
        id: &str,
        source: &Path,
        destination: &Path,
        exists: bool,
        candidate: Candidate,
        approve: bool,
    ) -> Result<Replacement, ImportError> {
        let mut plugin = match candidate {
            Candidate::Process(plugin) => *plugin,
            Candidate::InProcess { version } => {
                return self.stage_in_process(id, source, destination, exists, version);
            }
        };
        let (retired, revoked) = self.prepare_import(destination, exists, &mut plugin)?;
        let catalog = match self.stop_catalog_process(id) {
            Ok(catalog) => catalog,
            Err(error) => {
                self.resume(id, &retired, None, revoked);
                return Err(ImportError::conflict("busy", error));
            }
        };
        let backup = match publish(source, destination, exists) {
            Ok(backup) => backup,
            Err(error) => {
                self.resume(id, &retired, catalog, revoked);
                return Err(ImportError::io(error));
            }
        };
        let previous = self.find(id).map(|entry| entry.instance());
        let started = if approve {
            self.approve_import(id, &plugin)
        } else {
            Ok(())
        }
        .and_then(|()| {
            self.register_import(id, destination.to_path_buf(), plugin)
                .map_err(|error| ImportError::conflict("replacement_failed", error))
        });
        match started {
            Ok(()) => {
                discard(backup);
                self.retire(id, &retired, previous);
                if catalog.is_some()
                    && let Some((_, handoff)) = &self.catalog
                {
                    handoff.forget_process(id);
                }
                self.staged.lock().remove(id);
                Ok(Replacement::default())
            }
            Err(error) => {
                if previous.is_none()
                    && let Some(failed) = self.find(id)
                {
                    self.drop_failed(&failed);
                }
                if let Err(restore) = restore(destination, backup.as_deref(), || Ok(())) {
                    tracing::warn!(plugin = id, %restore, "could not restore the replaced plugin");
                    return Err(ImportError::io(restore));
                }
                let others: Vec<_> = retired
                    .iter()
                    .copied()
                    .filter(|instance| Some(*instance) != previous)
                    .collect();
                if let Err(error) = self.store.restore_revoked(revoked) {
                    tracing::warn!(plugin = id, %error, "could not restore the replaced plugin's approvals");
                }
                if let Some(instance) = previous {
                    self.restart_previous(id, instance, destination);
                }
                self.resume(id, &others, catalog, RevokedApprovals::default());
                Err(ImportError::conflict(
                    "replacement_failed",
                    format!(
                        "{id} did not start, so its previous version was restored: {}",
                        error.detail()
                    ),
                ))
            }
        }
    }

    fn stage_in_process(
        &self,
        id: &str,
        source: &Path,
        destination: &Path,
        exists: bool,
        version: String,
    ) -> Result<Replacement, ImportError> {
        let runs_process_here = self.roster.read().0.iter().any(|entry| {
            entry.directory.as_deref() == Some(destination)
                && entry
                    .current_package()
                    .is_some_and(|package| package.process.is_some())
        });
        if runs_process_here {
            return Err(ImportError::conflict(
                "runtime_changed",
                format!(
                    "{id} runs as a process plugin; stop it before staging an in-process build"
                ),
            ));
        }
        let backup = publish(source, destination, exists).map_err(ImportError::io)?;
        discard(backup);
        self.staged.lock().insert(id.to_owned(), version);
        Ok(Replacement {
            errors: vec![format!(
                "{id} runs in-process, which vosu cannot unload safely; restart vosu to run the new build"
            )],
            restart_required: true,
        })
    }

    /// Stops the catalog-installed process instance of `id`, if one is
    /// registered; `Some(active)` says whether it was running.
    fn stop_catalog_process(&self, id: &str) -> Result<Option<bool>, String> {
        match &self.catalog {
            Some((_, handoff)) if handoff.process(id).is_some() => {
                handoff.stop_process(id).map(Some)
            }
            _ => Ok(None),
        }
    }

    fn approve_import(&self, id: &str, plugin: &LoadedPlugin) -> Result<(), ImportError> {
        if !self.local_official.enabled() {
            return Err(ImportError::manifest(
                "approve=true needs a build with local official builds",
            ));
        }
        let Execution::Process(process) = plugin.execution() else {
            return Err(ImportError::manifest(
                "only a process plugin needs approval",
            ));
        };
        let digests = Digests::of(process)
            .map_err(|failure| ImportError::conflict("approval_stale", failure.to_string()))?;
        self.store
            .approve(digests.record(id, Provenance::of(process)))
            .map_err(ImportError::io)
    }

    /// Forgets the instances a successful replacement retired.
    fn retire(&self, id: &str, retired: &[PluginInstanceId], kept: Option<PluginInstanceId>) {
        let retired: Vec<_> = retired
            .iter()
            .copied()
            .filter(|instance| Some(*instance) != kept)
            .collect();
        if retired.is_empty() {
            return;
        }
        self.roster
            .write()
            .0
            .retain(|entry| !retired.contains(&entry.instance));
        for instance in retired {
            tracing::debug!(
                plugin = id,
                ?instance,
                "retired the replaced plugin instance"
            );
            self.host.forget_stopped_process(instance);
        }
    }

    /// Restarts what a failed replacement stopped, after restoring the
    /// approvals it revoked: retired local instances and the catalog instance.
    fn resume(
        &self,
        id: &str,
        retired: &[PluginInstanceId],
        catalog: Option<bool>,
        revoked: RevokedApprovals,
    ) {
        if let Err(error) = self.store.restore_revoked(revoked) {
            tracing::warn!(plugin = id, %error, "could not restore the replaced plugin's approvals");
        }
        for instance in retired {
            if let Err(error) = self.host.restart_process_instance(*instance) {
                tracing::warn!(plugin = id, ?instance, %error, "could not restart the replaced plugin");
            }
        }
        if catalog == Some(true)
            && let Some((_, handoff)) = &self.catalog
        {
            handoff.resume_process(id);
        }
    }

    /// Runs the restored package again under the instance the failed one
    /// took over.
    fn restart_previous(&self, id: &str, instance: PluginInstanceId, destination: &Path) {
        let Some(entry) = self.find(id).filter(|entry| entry.instance == instance) else {
            return;
        };
        let mut snapshot = self.host.validation_snapshot();
        snapshot.providers.retain(|provider| provider.id != id);
        let restored = match crate::plugin::load_local(
            &self.version,
            &snapshot,
            destination,
            false,
            self.local_official,
        ) {
            Ok(restored) => restored,
            Err(error) => {
                tracing::warn!(plugin = id, %error, "could not reload the restored plugin");
                return;
            }
        };
        let generation = Self::generation(self.host.process_status(instance).as_ref());
        let package = Package::of(&restored);
        let (updated, started) = self
            .host
            .restart_process_generation_with_plugin(instance, generation, restored);
        if updated {
            entry.set_package(package);
        }
        match started {
            Ok(()) => {}
            Err(HostError::ProcessStartupFailed(failure))
                if failure.stage == StartupStage::Approval => {}
            Err(error) => {
                tracing::warn!(plugin = id, %error, "the restored plugin did not start");
            }
        }
    }

    /// Removes the instance a failed first start created.
    fn drop_failed(&self, failed: &ManagedPlugin) {
        match self.host.teardown_instance(failed.instance) {
            Ok(()) | Err(HostError::DestroyTimedOut | HostError::UnknownInstance) => {}
            Err(error) => tracing::warn!(%error, "could not stop the failed replacement"),
        }
        self.host.forget_stopped_process(failed.instance);
        self.roster
            .write()
            .0
            .retain(|entry| entry.instance != failed.instance);
    }

    /// The build staged for `id` that runs from the next start.
    pub(super) fn staged_version(&self, id: &str) -> Option<String> {
        self.staged.lock().get(id).cloned()
    }
}

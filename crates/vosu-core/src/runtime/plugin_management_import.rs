use std::{
    io,
    path::{Path, PathBuf},
};

use vosu_plugin_api::manifest::{
    HostSupport, PackageManifest, PluginManifest, files, settings::MAX_SETTINGS_SCHEMA_BYTES,
};

use super::replace::Candidate;
use super::{LoadedPlugin, PluginInstanceId, PluginManagement, Runtime, Trust};
use crate::plugin::approval::RevokedApprovals;
use crate::{
    plugin::{HostError, process::control::StartupStage},
    runtime::{catalog::catalog_target, imports::ImportError},
};

impl PluginManagement {
    pub(in crate::runtime) async fn lock_import(&self) -> tokio::sync::OwnedMutexGuard<()> {
        self.actions.clone().lock_owned().await
    }

    pub(in crate::runtime) fn import_root(&self) -> Result<&Path, ImportError> {
        self.local_plugins_dir
            .as_deref()
            .ok_or_else(|| ImportError::unavailable("The local plugins folder is not configured"))
    }

    pub(in crate::runtime) fn import_destination(&self, id: &str) -> Result<PathBuf, ImportError> {
        let root = self.import_root()?;
        if let Some(plugin) = self.find(id) {
            // A local official build may also be an in-process one, staged
            // for the next start.
            if (plugin.trust == Trust::User
                || (plugin.trust == Trust::Development && self.local_official.covers(id)))
                && let Some(dir) = &plugin.directory
                && dir.parent() == Some(root)
            {
                return Ok(dir.clone());
            }
            return Err(ImportError::conflict(
                "id_in_use",
                format!("Plugin id {id} is already in use outside the local plugin registry"),
            ));
        }
        Ok(root.join(id))
    }

    /// Validates an uploaded plugin package without mapping any library. A
    /// process package is loaded for its swap; an in-process one, which
    /// only a local official build may be, is staged for the next start.
    pub(in crate::runtime) fn validate_import(
        &self,
        root: &Path,
        manifest: &PluginManifest,
    ) -> Result<Candidate, ImportError> {
        let local_official = self.local_official.covers(&manifest.id);
        if manifest.runtime != Runtime::Process && !local_official {
            return Err(ImportError::manifest(
                "manifest.toml: imported native plugins must use runtime = 'process'",
            ));
        }
        let target = catalog_target();
        let library = manifest.targets.get(target).ok_or_else(|| {
            ImportError::manifest(format!("manifest.toml must declare a library for {target}"))
        })?;
        files::confined_file(root, &library.library)
            .map_err(|error| ImportError::manifest(error.to_string()))?;
        if let Some(path) = &manifest.settings_schema {
            files::read_file(root, path, MAX_SETTINGS_SCHEMA_BYTES)
                .map_err(|error| ImportError::manifest(error.to_string()))?;
        }
        let mut snapshot = self.host.validation_snapshot();
        snapshot
            .providers
            .retain(|provider| provider.id != manifest.id);
        if manifest.runtime == Runtime::InProcess {
            let package = PackageManifest::Plugin(manifest.clone());
            let support = snapshot
                .validate(&package, &self.version, "development", true)
                .map_err(|error| ImportError::manifest(error.to_string()))?;
            if support != HostSupport::Supported {
                return Err(ImportError::manifest(
                    "manifest.toml host range does not match this daemon",
                ));
            }
            return Ok(Candidate::InProcess {
                version: manifest.version.clone(),
            });
        }
        // Even a debug daemon must never load code from a dashboard upload.
        crate::plugin::load_local(&self.version, &snapshot, root, false, self.local_official)
            .map(|plugin| Candidate::Process(Box::new(plugin)))
            .map_err(|error| ImportError::manifest(error.to_string()))
    }

    /// Rebases `plugin` onto `destination`, revokes the directory's local
    /// approvals and stops every instance running from it. Returns those
    /// instances and the revoked approvals, which a failed replacement puts
    /// back.
    pub(in crate::runtime) fn prepare_import(
        &self,
        destination: &Path,
        exists: bool,
        plugin: &mut LoadedPlugin,
    ) -> Result<(Vec<PluginInstanceId>, RevokedApprovals), ImportError> {
        let path = if exists {
            destination.canonicalize().map_err(ImportError::io)?
        } else {
            let parent = self
                .import_root()?
                .canonicalize()
                .map_err(ImportError::io)?;
            parent.join(
                destination
                    .file_name()
                    .expect("package destination has one component"),
            )
        };
        plugin
            .rebase_process(path.clone())
            .map_err(|error| ImportError::io(io::Error::other(error)))?;
        let previous: Vec<_> = self
            .roster
            .read()
            .0
            .iter()
            .filter(|entry| {
                entry.directory.as_deref().is_some_and(|dir| {
                    dir == destination || dir.canonicalize().is_ok_and(|dir| dir == path)
                })
            })
            .cloned()
            .collect();
        if previous.iter().any(|entry| {
            entry
                .current_package()
                .is_some_and(|package| entry.trust != Trust::User || package.process.is_none())
        }) {
            return Err(ImportError::conflict(
                "id_in_use",
                "The destination is used by a plugin that cannot be unloaded safely",
            ));
        }
        // A prior digest or author folder grant must not implicitly approve a
        // newly uploaded archive, even after a crash between publish and load.
        let revoked = self
            .store
            .revoke_package_directory(&path)
            .map_err(ImportError::io)?;
        let mut stopped = Vec::with_capacity(previous.len());
        for entry in &previous {
            if entry.current_package().is_none() {
                continue;
            }
            // A live native library can hold the package open on Windows.
            match self.host.teardown_instance(entry.instance) {
                Ok(()) | Err(HostError::DestroyTimedOut) => stopped.push(entry.instance),
                Err(error) => {
                    for instance in stopped {
                        if let Err(error) = self.host.restart_process_instance(instance) {
                            tracing::warn!(?instance, %error, "could not restart a plugin after a refused import");
                        }
                    }
                    if let Err(error) = self.store.restore_revoked(revoked) {
                        tracing::warn!(%error, "could not restore approvals after a refused import");
                    }
                    return Err(ImportError::conflict("busy", error.to_string()));
                }
            }
        }
        Ok((
            previous.iter().map(|entry| entry.instance).collect(),
            revoked,
        ))
    }

    /// Starts the published package of `id` at `directory`: under the
    /// instance a same-id local plugin used, or as a new local instance.
    /// The caller retires the instances the import replaced once it started
    /// (or awaits approval), and restores them when it did not.
    pub(in crate::runtime) fn register_import(
        &self,
        id: &str,
        directory: PathBuf,
        plugin: LoadedPlugin,
    ) -> Result<(), String> {
        let previous = self.find(id);
        let instance = {
            let roster = self.roster.read();
            PluginInstanceId::new(roster.0.last().map_or(1, |last| last.instance.0 + 1))
        };
        let started = if let Some(previous) = previous {
            let generation = Self::generation(self.host.process_status(previous.instance).as_ref());
            let package = super::Package::of(&plugin);
            let (updated, started) = self.host.restart_process_generation_with_plugin(
                previous.instance,
                generation,
                plugin,
            );
            if updated {
                previous.set_package(package);
            }
            started
        } else {
            let data = directory
                .parent()
                .and_then(Path::parent)
                .expect("local plugin directory lies under the data root");
            let started = self.host.create_instance(
                instance,
                &plugin,
                data.join("plugins").join(id),
                self.local_pool.clone(),
            );
            let mut roster = self.roster.write();
            roster.loaded(
                instance,
                Trust::User,
                Some(directory),
                &plugin,
                started.as_ref().map(|_| ()).map_err(ToString::to_string),
            );
            started
        };
        match started {
            Ok(()) => Ok(()),
            Err(HostError::ProcessStartupFailed(failure))
                if failure.stage == StartupStage::Approval =>
            {
                Ok(())
            }
            Err(error) => Err(error.to_string()),
        }
    }
}

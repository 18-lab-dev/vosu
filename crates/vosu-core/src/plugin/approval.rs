//! Process-plugin approval (catalog-v2.md "Process-plugin approval and
//! management", A5.5; `docs/v2/plugin-abi.md` §7.1).
//!
//! Approval is the explicit user decision that lets a `user`-trust plugin
//! run native code under `runtime = "process"`. An [`ApprovalRecord`] binds
//! the exact manifest and target library digests to the package's provenance.
//! Local authors may instead approve a canonical folder, plugin id, runtime,
//! and capability ceiling. Catalog approvals never use this exception.
//!
//! Every load and restart goes through [`ApprovalGate`]. Even for a trusted
//! folder the launcher passes the freshly checked library digest to the child,
//! which verifies the object it opens before running any code.

mod backends;

pub(crate) use backends::BackendConsent;
pub use backends::{BACKEND_CHANGED, BACKEND_UNVERIFIED};

use std::fmt;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use vosu_plugin_api::{Capability, PluginManifest};
use vosu_sys::platform::{atomic_replace, read_published};

use super::backend::{BackendApproval, BackendOrigin, RecordedBackend};
use super::error::HostError;
use super::execution::{ProcessEndpoint, ProcessLaunch, ProcessLauncher, ProcessPackage};
use super::process::control::{StartupFailure, StartupStage};
use super::process::launcher::{ProcessHostLauncher, library_digest};

/// The approval store, relative to the configuration root (which is
/// already the `prerelease/` subdirectory in a prerelease build, D21).
pub const APPROVALS_FILE: &str = "plugins/approvals.json";

/// [`APPROVALS_FILE`] as it was before it first held a tool backend's approval,
/// beside it. A vosu from before backends refuses the newer file whole.
const BEFORE_BACKENDS_FILE: &str = "approvals.before-tool-backends.json";

/// The only `version` of [`APPROVALS_FILE`] this build reads or writes.
const FILE_VERSION: u32 = 1;

/// A SHA-256 digest, written as 64 lowercase hexadecimal digits.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Sha256Digest(pub [u8; 32]);

impl Sha256Digest {
    /// Parses exactly 64 lowercase hexadecimal digits.
    pub fn parse_hex(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        if bytes.len() != 64 {
            return None;
        }
        let digit = |byte: u8| match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            _ => None,
        };
        let mut digest = [0_u8; 32];
        for (index, pair) in bytes.chunks_exact(2).enumerate() {
            digest[index] = (digit(pair[0])? << 4) | digit(pair[1])?;
        }
        Some(Self(digest))
    }
}

impl fmt::Display for Sha256Digest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0
            .iter()
            .try_for_each(|byte| write!(formatter, "{byte:02x}"))
    }
}

impl fmt::Debug for Sha256Digest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Sha256Digest({self})")
    }
}

impl Serialize for Sha256Digest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Sha256Digest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse_hex(&text).ok_or_else(|| {
            serde::de::Error::custom("a SHA-256 digest is 64 lowercase hexadecimal digits")
        })
    }
}

/// Where an approved package came from. M5's `--plugin` packages are
/// `development`; M6b writes `installed` records of the same shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Provenance {
    /// A `--plugin <dir>` package: its canonical absolute directory.
    Development { path: PathBuf },
    /// A catalog-installed package (M6b).
    Installed {
        source: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        fixture: bool,
        version: String,
        package_sha256: Sha256Digest,
    },
}

impl Provenance {
    pub fn of(package: &ProcessPackage) -> Self {
        package
            .installed_provenance()
            .cloned()
            .unwrap_or_else(|| Self::Development {
                path: package.folder().to_owned(),
            })
    }
}

/// The runtime an approval grants: always `process`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovedRuntime {
    Process,
}

/// One explicit approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalRecord {
    pub id: String,
    pub runtime: ApprovedRuntime,
    pub manifest_sha256: Sha256Digest,
    pub library_sha256: Sha256Digest,
    pub provenance: Provenance,
}

/// The digests a package would be approved under right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Digests {
    pub manifest_sha256: Sha256Digest,
    pub library_sha256: Sha256Digest,
}

impl Digests {
    /// Hashes the library now, and rereads the manifest for installed
    /// packages. Development packages use their loaded manifest snapshot.
    pub fn of(package: &ProcessPackage) -> Result<Self, StartupFailure> {
        let manifest_sha256 = if package.installed_provenance().is_some() {
            Self::installed_manifest(package.root())?
        } else {
            Sha256Digest(*package.manifest_sha256())
        };
        Self::files(manifest_sha256, package.library())
    }

    pub(crate) fn installed_manifest(root: &Path) -> Result<Sha256Digest, StartupFailure> {
        use sha2::{Digest as _, Sha256};
        use vosu_plugin_api::manifest::files::{MAX_MANIFEST_BYTES, read_file};

        let text = read_file(root, "manifest.toml", MAX_MANIFEST_BYTES)
            .map_err(|error| approval_failure("approval_changed", error.to_string()))?;
        Ok(Sha256Digest(Sha256::digest(text.as_bytes()).into()))
    }

    pub(crate) fn files(
        manifest_sha256: Sha256Digest,
        library: &Path,
    ) -> Result<Self, StartupFailure> {
        Ok(Self {
            manifest_sha256,
            library_sha256: Sha256Digest(library_digest(library)?),
        })
    }

    /// The record approving `id` from `provenance` with these digests.
    pub fn record(self, id: &str, provenance: Provenance) -> ApprovalRecord {
        ApprovalRecord {
            id: id.to_owned(),
            runtime: ApprovedRuntime::Process,
            manifest_sha256: self.manifest_sha256,
            library_sha256: self.library_sha256,
            provenance,
        }
    }
}

/// The authority a folder grant may carry across rebuilds. Treat a changed
/// version requirement as new authority rather than guessing semver containment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FolderCapabilities {
    provides: Vec<(String, String)>,
    requires: Vec<(String, String)>,
    optional: Vec<(String, String)>,
    covers: Vec<String>,
    linux_user_namespaces: bool,
}

impl FolderCapabilities {
    pub(crate) fn of(manifest: &PluginManifest) -> Self {
        fn identities(list: &[Capability]) -> Vec<(String, String)> {
            list.iter()
                .map(|c| (c.id.clone(), c.version.clone()))
                .collect()
        }
        Self {
            provides: identities(&manifest.provides),
            requires: identities(&manifest.requires),
            optional: identities(&manifest.optional),
            covers: manifest.covers.clone(),
            linux_user_namespaces: manifest.linux_user_namespaces(),
        }
    }

    fn allows(&self, requested: &Self) -> bool {
        fn subset<T: Eq>(requested: &[T], approved: &[T]) -> bool {
            requested.iter().all(|entry| approved.contains(entry))
        }
        subset(&requested.provides, &self.provides)
            && subset(&requested.requires, &self.requires)
            && subset(&requested.optional, &self.optional)
            && subset(&requested.covers, &self.covers)
            && (!requested.linux_user_namespaces || self.linux_user_namespaces)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FolderGrant {
    id: String,
    path: PathBuf,
    runtime: ApprovedRuntime,
    capabilities: FolderCapabilities,
}

impl FolderGrant {
    fn matches(&self, id: &str, provenance: &Provenance) -> bool {
        matches!(provenance, Provenance::Development { path } if self.is_for(id, path))
    }

    fn is_for(&self, id: &str, folder: &Path) -> bool {
        self.runtime == ApprovedRuntime::Process && self.id == id && self.path == folder
    }

    /// Whether `package` still asks for no more than was granted, from the
    /// same real folder.
    fn covers(&self, package: &ProcessPackage) -> bool {
        package
            .folder_capabilities()
            .is_some_and(|requested| self.capabilities.allows(requested))
            && folder_is_current(package)
    }
}

#[derive(Clone, Default)]
struct Records {
    approvals: Vec<ApprovalRecord>,
    /// Local tools' backends, at most one per tool.
    backends: Vec<BackendApproval>,
    folders: Vec<FolderGrant>,
}

/// Approvals and folder grants one package directory lost to a replacement.
#[derive(Debug, Default)]
pub(crate) struct RevokedApprovals {
    approvals: Vec<ApprovalRecord>,
    backends: Vec<BackendApproval>,
    folders: Vec<FolderGrant>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApprovalsFile {
    version: u32,
    approvals: Vec<ApprovalRecord>,
    #[serde(default)]
    backends: Vec<BackendApproval>,
    #[serde(default)]
    folders: Vec<FolderGrant>,
}

pub(crate) trait InstalledApprovals: Send + Sync {
    fn check(
        &self,
        id: &str,
        provenance: &Provenance,
        digests: Digests,
    ) -> Result<(), StartupFailure>;

    /// The current record of `tool_id`'s committed backend. An error refuses
    /// the start.
    fn backend(&self, tool_id: &str) -> Result<RecordedBackend, StartupFailure>;
}

pub(crate) fn approval_failure(code: &str, message: impl Into<String>) -> StartupFailure {
    StartupFailure::new(StartupStage::Approval, code, message)
}

/// The development approval store, [`APPROVALS_FILE`]. An unreadable file
/// refuses development approvals and is not overwritten. Installed checks
/// are delegated to the catalog's own transaction authority.
pub struct ApprovalStore {
    path: PathBuf,
    records: Mutex<Result<Records, String>>,
    installed: std::sync::OnceLock<std::sync::Weak<dyn InstalledApprovals>>,
}

impl fmt::Debug for ApprovalStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ApprovalStore")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl ApprovalStore {
    /// Reads `<config_root>/plugins/approvals.json`. A missing file is an
    /// empty store.
    pub fn open(config_root: &Path) -> Self {
        let path = config_root.join(APPROVALS_FILE);
        let records = read(&path).map_err(|error| {
            let message = format!("{} is unreadable: {error}", path.display());
            tracing::warn!("{message}; development process plugins stay unloaded");
            message
        });
        Self {
            path,
            records: Mutex::new(records),
            installed: std::sync::OnceLock::new(),
        }
    }

    pub(crate) fn attach_catalog(&self, installed: std::sync::Weak<dyn InstalledApprovals>) {
        assert!(
            self.installed.set(installed).is_ok(),
            "catalog approval authority already attached"
        );
    }

    fn installed_authority(&self) -> Result<Arc<dyn InstalledApprovals>, StartupFailure> {
        self.installed
            .get()
            .and_then(std::sync::Weak::upgrade)
            .ok_or_else(|| {
                approval_failure(
                    "approvals_unreadable",
                    "catalog approval authority is unavailable",
                )
            })
    }

    /// Plugins only: these digests do not cover a tool backend's files.
    pub(crate) fn check_digests(
        &self,
        id: &str,
        package: &ProcessPackage,
        digests: Digests,
    ) -> Result<(), StartupFailure> {
        if package.backend().is_some() {
            return Err(approval_failure(
                "approval_required",
                "a plugin approval cannot start a tool's backend",
            ));
        }
        if digests.manifest_sha256.0 != *package.manifest_sha256() {
            return Err(approval_failure(
                "approval_changed",
                "the installed manifest changed since it was validated",
            ));
        }
        if let Some(provenance) = package.installed_provenance() {
            return self.installed_authority()?.check(id, provenance, digests);
        }
        let provenance = Provenance::of(package);
        let records = self.lock();
        let records = records
            .as_ref()
            .map_err(|error| approval_failure("approvals_unreadable", error.clone()))?;
        let changed = if let Some(grant) = records
            .folders
            .iter()
            .find(|grant| grant.matches(id, &provenance))
        {
            if grant.covers(package) {
                return Ok(());
            }
            "the trusted folder or its requested capabilities changed; review it again"
        } else if let Some(record) = records
            .approvals
            .iter()
            .find(|record| record.id == id && record.provenance == provenance)
        {
            if record.runtime == ApprovedRuntime::Process
                && record.manifest_sha256 == digests.manifest_sha256
                && record.library_sha256 == digests.library_sha256
            {
                return Ok(());
            }
            "the manifest or library changed since it was approved"
        } else {
            return Err(approval_failure(
                "approval_required",
                format!("{id} has no approval for this package"),
            ));
        };
        Err(approval_failure(
            "approval_changed",
            format!("{id}: {changed}"),
        ))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn lock(&self) -> MutexGuard<'_, Result<Records, String>> {
        self.records.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The record for `(id, provenance)`. `Err` when the store failed to
    /// load.
    pub fn record(
        &self,
        id: &str,
        provenance: &Provenance,
    ) -> Result<Option<ApprovalRecord>, String> {
        let records = self.lock();
        let records = records.as_ref().map_err(Clone::clone)?;
        Ok(records
            .approvals
            .iter()
            .find(|record| record.id == id && &record.provenance == provenance)
            .cloned())
    }

    /// Whether this exact local identity has a folder grant, even if its
    /// current capability request is no longer covered.
    pub(crate) fn has_folder_grant(&self, id: &str, provenance: &Provenance) -> bool {
        self.lock().as_ref().is_ok_and(|records| {
            records
                .folders
                .iter()
                .any(|grant| grant.matches(id, provenance))
        })
    }

    /// Persists `record`, replacing the one for the same `(id, provenance)`.
    /// The file is replaced atomically in its own directory before the
    /// in-memory store changes.
    pub fn approve(&self, record: ApprovalRecord) -> io::Result<()> {
        self.update(|next| {
            next.remove(&record.id, &record.provenance);
            next.approvals.push(record);
            true
        })
        .map(|_| ())
    }

    pub(crate) fn approve_folder(&self, id: &str, package: &ProcessPackage) -> io::Result<()> {
        let Some(capabilities) = package
            .folder_capabilities()
            .filter(|_| folder_is_current(package))
        else {
            return Err(io::Error::other(
                "only the current canonical local package folder can be trusted",
            ));
        };
        self.update(|next| {
            if package.backend().is_some() {
                next.remove_backend(id);
            } else {
                next.remove(id, &Provenance::of(package));
            }
            next.folders.push(FolderGrant {
                id: id.to_owned(),
                path: package.folder().to_owned(),
                runtime: ApprovedRuntime::Process,
                capabilities: capabilities.clone(),
            });
            true
        })
        .map(|_| ())
    }

    /// Removes either form of approval for `(id, provenance)`.
    pub fn revoke(&self, id: &str, provenance: &Provenance) -> io::Result<bool> {
        self.update(|next| next.remove(id, provenance))
    }

    /// A ZIP replaces the bytes at this exact directory, not an author
    /// rebuild. Remove all local grants for it, even for another or former id.
    pub(crate) fn revoke_package_directory(&self, path: &Path) -> io::Result<RevokedApprovals> {
        let mut revoked = RevokedApprovals::default();
        self.update(|next| {
            let (gone, kept) = std::mem::take(&mut next.approvals).into_iter().partition(|record| {
                matches!(&record.provenance, Provenance::Development { path: stored } if stored == path)
            });
            next.approvals = kept;
            revoked.approvals = gone;
            let (gone, kept) = std::mem::take(&mut next.backends).into_iter().partition(
                |record| matches!(&record.origin, BackendOrigin::Local { path: stored } if stored == path),
            );
            next.backends = kept;
            revoked.backends = gone;
            let (gone, kept) = std::mem::take(&mut next.folders)
                .into_iter()
                .partition(|grant| grant.path == path);
            next.folders = kept;
            revoked.folders = gone;
            !revoked.is_empty()
        })?;
        Ok(revoked)
    }

    /// Puts back what [`Self::revoke_package_directory`] removed, when the
    /// package it guarded is restored after a failed replacement.
    pub(crate) fn restore_revoked(&self, revoked: RevokedApprovals) -> io::Result<()> {
        if revoked.is_empty() {
            return Ok(());
        }
        self.update(|next| {
            // The failed replacement may have approved its own digests for
            // the same identity; the restored records supersede them.
            next.approvals.retain(|record| {
                !revoked
                    .approvals
                    .iter()
                    .any(|old| old.id == record.id && old.provenance == record.provenance)
            });
            next.folders.retain(|grant| {
                !revoked
                    .folders
                    .iter()
                    .any(|old| old.id == grant.id && old.path == grant.path)
            });
            next.backends
                .retain(|record| !revoked.backends.iter().any(|old| old.id == record.id));
            next.approvals.extend(revoked.approvals);
            next.backends.extend(revoked.backends);
            next.folders.extend(revoked.folders);
            true
        })
        .map(|_| ())
    }

    fn update(&self, change: impl FnOnce(&mut Records) -> bool) -> io::Result<bool> {
        let mut records = self.lock();
        let mut next = records
            .as_ref()
            .map_err(|error| io::Error::other(error.clone()))?
            .clone();
        if !change(&mut next) {
            return Ok(false);
        }
        if let Ok(current) = records.as_ref()
            && current.backends.is_empty()
            && !next.backends.is_empty()
        {
            write(&self.path.with_file_name(BEFORE_BACKENDS_FILE), current)?;
        }
        write(&self.path, &next)?;
        *records = Ok(next);
        Ok(true)
    }

    /// Whether `id`'s `package` may start now: its library is hashed now
    /// and every bound value must equal the record. Returns the approved
    /// library digest the child must find.
    pub fn check(
        &self,
        id: &str,
        package: &ProcessPackage,
    ) -> Result<Sha256Digest, StartupFailure> {
        if let Some(backend) = package.backend() {
            return self.check_backend(package, backend);
        }
        let digests = Digests::of(package)?;
        self.check_digests(id, package, digests)?;
        Ok(digests.library_sha256)
    }
}

impl RevokedApprovals {
    fn is_empty(&self) -> bool {
        self.approvals.is_empty() && self.backends.is_empty() && self.folders.is_empty()
    }
}

impl Records {
    fn remove(&mut self, id: &str, provenance: &Provenance) -> bool {
        let before = self.approvals.len() + self.folders.len();
        self.approvals
            .retain(|record| !(record.id == id && &record.provenance == provenance));
        self.folders.retain(|grant| !grant.matches(id, provenance));
        before != self.approvals.len() + self.folders.len()
    }
}

fn folder_is_current(package: &ProcessPackage) -> bool {
    package
        .root()
        .canonicalize()
        .is_ok_and(|root| root == package.root())
        && package
            .library()
            .canonicalize()
            .is_ok_and(|library| library.starts_with(package.root()))
}

fn read(path: &Path) -> io::Result<Records> {
    let bytes = match read_published(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Records::default()),
        Err(error) => return Err(error),
    };
    let file: ApprovalsFile = serde_json::from_slice(&bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if file.version != FILE_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unsupported version {}", file.version),
        ));
    }
    let records = Records {
        approvals: file.approvals,
        backends: file.backends,
        folders: file.folders,
    };
    for (index, record) in records.approvals.iter().enumerate() {
        if records.approvals[..index]
            .iter()
            .any(|earlier| earlier.id == record.id && earlier.provenance == record.provenance)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("two records for {}", record.id),
            ));
        }
    }
    for (index, record) in records.backends.iter().enumerate() {
        if !backends::is_local(record)
            || records.backends[..index]
                .iter()
                .any(|earlier| earlier.id == record.id)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid or duplicate tool backend approval",
            ));
        }
    }
    for (index, grant) in records.folders.iter().enumerate() {
        if !grant.path.is_absolute()
            || records.folders[..index]
                .iter()
                .any(|earlier| earlier.id == grant.id && earlier.path == grant.path)
            || records
                .approvals
                .iter()
                .any(|record| grant.matches(&record.id, &record.provenance))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid or duplicate folder grant",
            ));
        }
    }
    Ok(records)
}

fn write(path: &Path, records: &Records) -> io::Result<()> {
    #[derive(Serialize)]
    struct Published<'a> {
        version: u32,
        approvals: &'a [ApprovalRecord],
        #[serde(skip_serializing_if = "<[BackendApproval]>::is_empty")]
        backends: &'a [BackendApproval],
        #[serde(skip_serializing_if = "<[FolderGrant]>::is_empty")]
        folders: &'a [FolderGrant],
    }
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("approval store needs a parent directory"))?;
    std::fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(
        &mut temporary,
        &Published {
            version: FILE_VERSION,
            approvals: &records.approvals,
            backends: &records.backends,
            folders: &records.folders,
        },
    )?;
    temporary.write_all(b"\n")?;
    temporary.as_file().sync_all()?;
    let temporary = temporary.into_temp_path();
    atomic_replace(&temporary, path)?;
    #[cfg(unix)]
    std::fs::File::open(parent)?.sync_all()?;
    Ok(())
}

/// Starts a process child given the approved library digest.
pub trait ApprovedLaunch: Send + Sync {
    fn launch_approved(
        &self,
        launch: ProcessLaunch<'_>,
        library_sha256: [u8; 32],
    ) -> Result<Arc<dyn ProcessEndpoint>, HostError>;
}

impl ApprovedLaunch for ProcessHostLauncher {
    fn launch_approved(
        &self,
        launch: ProcessLaunch<'_>,
        library_sha256: [u8; 32],
    ) -> Result<Arc<dyn ProcessEndpoint>, HostError> {
        ProcessHostLauncher::launch_approved(self, launch, library_sha256)
    }
}

/// The production [`ProcessLauncher`]: a launch whose package has no
/// matching approval record never reaches the inner launcher.
pub struct ApprovalGate<L: ApprovedLaunch = ProcessHostLauncher> {
    store: Arc<ApprovalStore>,
    launcher: L,
}

impl<L: ApprovedLaunch> ApprovalGate<L> {
    pub fn new(store: Arc<ApprovalStore>, launcher: L) -> Self {
        Self { store, launcher }
    }
}

impl<L: ApprovedLaunch> ProcessLauncher for ApprovalGate<L> {
    fn launch(&self, launch: ProcessLaunch<'_>) -> Result<Arc<dyn ProcessEndpoint>, HostError> {
        match self.store.check(&launch.manifest.id, launch.package) {
            Ok(approved) => self.launcher.launch_approved(launch, approved.0),
            Err(failure) => {
                // One WARN per load attempt (A5.5 "Noninteractive starts").
                if let Some(backend) = launch.package.backend() {
                    tracing::warn!(tool = %backend.tool_id(), %failure, "tool backend did not start");
                } else if failure.stage == StartupStage::Approval {
                    tracing::warn!(
                        plugin = %launch.manifest.id,
                        %failure,
                        "plugin {} is not loaded: it needs approval, which only the vosu dashboard can give",
                        launch.manifest.id
                    );
                } else {
                    tracing::warn!(plugin = %launch.manifest.id, %failure, "plugin host did not start");
                }
                Err(HostError::ProcessStartupFailed(failure))
            }
        }
    }
}

#[cfg(test)]
mod tests;

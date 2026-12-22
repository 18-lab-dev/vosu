//! Durable installed-graph records: exact provenance, artifact hash, runtime
//! approval binding and requested/dependency origin. Never a reference count,
//! credential or saved trust tier: load authority is recomputed from current
//! source policy (T0) every time.
use super::{InstallError, InstallLayout};
use crate::catalog::{approvals::Artifact, plans::Reason, sources::SourceIdentity};
use crate::plugin::approval::{ApprovalRecord, Digests, Provenance, Sha256Digest};
use crate::plugin::backend::{BackendApproval, BackendDigests, BackendOrigin};
use serde::{Deserialize, Serialize};
use std::{io::Write as _, path::Path};
use vosu_plugin_api::manifest::{PackageKind, PackageManifest, Runtime, backend_id};

pub const RECORDS_FILE: &str = "catalog-installed.json";
pub const MAX_RECORDS: usize = 1024;
pub const MAX_RECORDS_BYTES: u64 = 4 * 1024 * 1024;
const FORMAT: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstalledFor {
    Requested,
    Dependency,
}
impl InstalledFor {
    /// The first install decides why a package is there. Any later plan that
    /// replaces it is an update and keeps that; only the explicit promotion
    /// (`installed::origin`) turns a dependency into a requested package.
    pub fn merge(previous: Option<Self>, reason: Reason) -> Self {
        previous.unwrap_or(match reason {
            Reason::Requested => Self::Requested,
            Reason::Dependency | Reason::Update | Reason::Optional => Self::Dependency,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstalledKind {
    Plugin,
    Tool,
    Overlay,
}
impl From<PackageKind> for InstalledKind {
    fn from(kind: PackageKind) -> Self {
        match kind {
            PackageKind::Plugin => Self::Plugin,
            PackageKind::Tool => Self::Tool,
            PackageKind::Overlay => Self::Overlay,
        }
    }
}
impl From<InstalledKind> for PackageKind {
    fn from(kind: InstalledKind) -> Self {
        match kind {
            InstalledKind::Plugin => Self::Plugin,
            InstalledKind::Tool => Self::Tool,
            InstalledKind::Overlay => Self::Overlay,
        }
    }
}

/// The native backend of one committed tool, as verified at install. Its
/// digest must match again before every start, also when no approval is needed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledBackend {
    pub backend_sha256: Sha256Digest,
    pub library_sha256: Sha256Digest,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub linux_user_namespaces: bool,
    /// At most one: approving another backend replaces it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<BackendApproval>,
}
impl InstalledBackend {
    pub fn digests(&self) -> BackendDigests {
        BackendDigests {
            backend_sha256: self.backend_sha256,
            library_sha256: self.library_sha256,
        }
    }
    /// Whether the user approved exactly this backend. For a tool from an
    /// untrusted source, that one review is also what trusts its page.
    pub fn is_approved(&self) -> bool {
        self.approval.as_ref().is_some_and(|approval| {
            approval.backend_sha256 == self.backend_sha256
                && approval.library_sha256 == self.library_sha256
        })
    }
}

/// One committed package. `artifact` is present exactly for plugins and binds
/// the exact id/source/version/hash/runtime an `approval` may cover. A tool's
/// native code is in `backend` instead, with its own approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledRecord {
    pub kind: InstalledKind,
    pub id: String,
    pub version: String,
    pub source: SourceIdentity,
    /// Durable evidence, never load authority.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fixture: bool,
    pub target: String,
    pub sha256: String,
    pub artifact: Option<Artifact>,
    /// Original executable digests from the verified archive, even when the
    /// current source policy does not require explicit approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_digests: Option<Digests>,
    #[serde(default, deserialize_with = "read_approval")]
    pub approval: Option<ApprovalRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<InstalledBackend>,
    /// A local build has replaced this tool's files. The record then vouches
    /// for nothing on disk; the next catalog install writes one without it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local_build: bool,
    pub installed_for: InstalledFor,
}

fn read_approval<'de, D: serde::Deserializer<'de>>(
    decoder: D,
) -> Result<Option<ApprovalRecord>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged, deny_unknown_fields)]
    enum DiskApproval {
        Current(ApprovalRecord),
        Legacy {
            #[serde(rename = "artifact")]
            _artifact: Artifact,
        },
    }
    // Early prerelease records never contained the installed manifest/library
    // digests. Keep the package installed, but never promote that record to
    // authority for the bytes now on disk.
    Ok(match Option::<DiskApproval>::deserialize(decoder)? {
        Some(DiskApproval::Current(record)) => Some(record),
        _ => None,
    })
}

impl InstalledRecord {
    pub fn package_kind(&self) -> PackageKind {
        self.kind.into()
    }

    pub(crate) fn matches_fixture_source(&self) -> bool {
        self.fixture == self.source.is_official_fixture()
    }

    pub(crate) fn provenance(&self) -> Option<Provenance> {
        Some(Provenance::Installed {
            source: self.source.as_str().to_owned(),
            fixture: self.fixture,
            version: self.version.clone(),
            package_sha256: Sha256Digest(self.artifact.as_ref()?.sha256),
        })
    }

    /// The approval a user gives this tool's recorded backend.
    pub(super) fn backend_approval(&self) -> Option<BackendApproval> {
        let origin = BackendOrigin::Installed {
            source: self.source.as_str().to_owned(),
            fixture: self.fixture,
        };
        Some(self.backend.as_ref()?.digests().approval(&self.id, origin))
    }

    /// A `backend` belongs to a tool built for one native target, and its
    /// approval to exactly this tool from exactly this source.
    fn backend_is_consistent(&self) -> bool {
        let (Some(backend), Some(expected)) = (&self.backend, self.backend_approval()) else {
            return true;
        };
        self.kind == InstalledKind::Tool
            && vosu_plugin_api::manifest::valid_native_target(&self.target)
            && backend.approval.as_ref().is_none_or(|approval| {
                approval.id == expected.id && approval.origin == expected.origin
            })
    }

    /// The host identity of the separate process this package may run: a
    /// process plugin's id, or a tool's backend id.
    pub(in crate::catalog) fn process_id(&self) -> Option<String> {
        match (&self.artifact, &self.backend) {
            (Some(artifact), _) if artifact.runtime == Runtime::Process => Some(self.id.clone()),
            (None, Some(_)) => Some(backend_id(&self.id)),
            // A local build may have a backend that this record does not know.
            (None, None) if self.local_build => Some(backend_id(&self.id)),
            _ => None,
        }
    }

    /// Removes this package's stored approval, a tool's from its backend.
    fn clear_approval(&mut self) -> bool {
        let backend = self.backend.as_mut().and_then(|b| b.approval.take());
        self.approval.take().is_some() || backend.is_some()
    }

    pub(crate) fn matches_approval(&self, digests: Digests) -> bool {
        self.approval.as_ref().is_some_and(|approval| {
            self.provenance()
                .is_some_and(|provenance| *approval == digests.record(&self.id, provenance))
        })
    }
}

/// Published installed graph. `generation` increases on every durable commit
/// and lets recovery decide roll-forward versus roll-back from the journal.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledDocument {
    pub format: u32,
    pub generation: u64,
    pub records: Vec<InstalledRecord>,
}
impl InstalledDocument {
    pub fn record(&self, kind: PackageKind, id: &str) -> Option<&InstalledRecord> {
        let kind = InstalledKind::from(kind);
        self.records.iter().find(|r| r.kind == kind && r.id == id)
    }
    fn validate(&self) -> Result<(), InstallError> {
        if self.format != FORMAT || self.records.len() > MAX_RECORDS {
            return Err(InstallError::RecordsInvalid);
        }
        for (index, record) in self.records.iter().enumerate() {
            let duplicate = self.records[..index]
                .iter()
                .any(|other| other.kind == record.kind && other.id == record.id);
            let artifact_matches = match (&record.artifact, record.kind) {
                (Some(artifact), InstalledKind::Plugin) => {
                    artifact.id == record.id
                        && artifact.source == record.source
                        && artifact.version == record.version
                        && hex(&artifact.sha256) == record.sha256
                }
                (None, InstalledKind::Tool | InstalledKind::Overlay) => {
                    record.approval.is_none() && record.process_digests.is_none()
                }
                _ => false,
            };
            if duplicate
                || (record.local_build && record.kind != InstalledKind::Tool)
                || !artifact_matches
                || !record.backend_is_consistent()
                || !vosu_plugin_api::manifest::files::portable_component(&record.id)
                || record.id.contains(['/', '\\'])
            {
                return Err(InstallError::RecordsInvalid);
            }
        }
        Ok(())
    }
}

pub(super) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(DIGITS[usize::from(byte >> 4)] as char);
        text.push(DIGITS[usize::from(byte & 15)] as char);
    }
    text
}

/// Missing means an empty graph. Unreadable/malformed input is a typed refusal,
/// never rewritten: discovery/load stop until an explicit repair.
pub(super) fn read_records(layout: &InstallLayout) -> Result<InstalledDocument, InstallError> {
    let path = layout.state.join(RECORDS_FILE);
    match std::fs::metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(InstalledDocument {
                format: FORMAT,
                ..InstalledDocument::default()
            });
        }
        Ok(meta) if meta.len() <= MAX_RECORDS_BYTES => (),
        _ => return Err(InstallError::RecordsInvalid),
    }
    let bytes = vosu_sys::platform::read_published(&path).map_err(InstallError::io)?;
    if bytes.len() as u64 > MAX_RECORDS_BYTES {
        return Err(InstallError::RecordsInvalid);
    }
    let document: InstalledDocument =
        serde_json::from_slice(&bytes).map_err(|_| InstallError::RecordsInvalid)?;
    document.validate()?;
    Ok(document)
}

/// Same-directory temp, flush/sync, close the replacement handle, then the
/// shared `atomic_replace` (Windows inherits the directory ACL).
pub(super) fn publish_json(path: &Path, value: &impl Serialize) -> Result<(), InstallError> {
    let bytes = serde_json::to_vec(value).map_err(|_| InstallError::RecordsInvalid)?;
    if bytes.len() as u64 > MAX_RECORDS_BYTES {
        return Err(InstallError::RecordsInvalid);
    }
    let parent = path.parent().ok_or(InstallError::RecordsInvalid)?;
    std::fs::create_dir_all(parent).map_err(InstallError::io)?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(InstallError::io)?;
    file.write_all(&bytes)
        .and_then(|()| file.flush())
        .and_then(|()| file.as_file().sync_all())
        .map_err(InstallError::io)?;
    let temp = file.into_temp_path();
    vosu_sys::platform::atomic_replace(&temp, path).map_err(InstallError::io)
}

pub(in crate::catalog) fn publish_records(
    layout: &InstallLayout,
    document: &InstalledDocument,
) -> Result<(), InstallError> {
    document.validate()?;
    publish_json(&layout.state.join(RECORDS_FILE), document)
}

/// The current SDK-validated manifest of one committed package, read through
/// the same confined, bounded asset reader preparation used. It must still be
/// the recorded kind/id/version; anything else is a refusal, never a guess. A
/// local build has its own version.
pub(crate) fn read_manifest(
    layout: &InstallLayout,
    record: &InstalledRecord,
) -> Result<PackageManifest, InstallError> {
    let mismatch = || InstallError::InstalledManifest(record.id.clone());
    let root = layout.destination(record.package_kind(), &record.id)?;
    let text = super::preflight::read_asset(
        &root,
        "manifest.toml",
        vosu_plugin_api::manifest::files::MAX_MANIFEST_BYTES,
    )
    .map_err(|_| mismatch())?;
    let manifest = PackageManifest::parse(&text).map_err(|_| mismatch())?;
    let fields = manifest.fields();
    if manifest.kind() != record.package_kind()
        || fields.id != record.id
        || (fields.version != record.version && !record.local_build)
    {
        return Err(mismatch());
    }
    Ok(manifest)
}

/// Published installed graph for discovery/load. `open` runs crash recovery
/// first, so no loader can observe a partially published graph; registry
/// discovery must obtain installed packages only through an opened store.
pub struct InstalledStore {
    layout: InstallLayout,
    document: std::sync::Mutex<InstalledDocument>,
}
impl InstalledStore {
    pub fn open(layout: InstallLayout) -> Result<Self, InstallError> {
        super::recovery::recover(&layout)?;
        let document = read_records(&layout)?;
        Ok(Self {
            layout,
            document: std::sync::Mutex::new(document),
        })
    }
    pub fn layout(&self) -> &InstallLayout {
        &self.layout
    }
    /// Coherent in-memory snapshot; never performs I/O.
    pub fn snapshot(&self) -> InstalledDocument {
        self.document
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
    pub(crate) fn map_record<T>(
        &self,
        kind: PackageKind,
        id: &str,
        project: impl FnOnce(&InstalledRecord) -> T,
    ) -> Option<T> {
        self.document
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .record(kind, id)
            .map(project)
    }
    pub(crate) fn plugin(&self, id: &str) -> Option<InstalledRecord> {
        self.map_record(PackageKind::Plugin, id, Clone::clone)
    }

    /// Approves the recorded backend of one tool, for example again after its
    /// source lost its trust. `reviewed` is the digest the user was shown;
    /// anything but the recorded backend is refused. The caller holds the
    /// catalog operation gate, as with `clear_approvals`.
    pub fn approve_backend(&self, tool: &str, reviewed: Sha256Digest) -> Result<(), InstallError> {
        let mut document = self.snapshot();
        let record = document
            .records
            .iter_mut()
            .find(|record| record.kind == InstalledKind::Tool && record.id == tool)
            .ok_or(InstallError::RecordsInvalid)?;
        let approval = record
            .backend_approval()
            .filter(|approval| approval.backend_sha256 == reviewed)
            .ok_or_else(|| InstallError::BackendChanged(tool.to_owned()))?;
        if let Some(backend) = &mut record.backend
            && !backend.is_approved()
        {
            backend.approval = Some(approval);
            self.publish_next(document)?;
        }
        Ok(())
    }

    /// Records whether a local build has replaced the files of `tool`. The
    /// caller holds the catalog operation gate, as with `clear_approvals`.
    pub(crate) fn set_local_build(&self, tool: &str, local: bool) -> Result<(), InstallError> {
        let mut document = self.snapshot();
        let record = document
            .records
            .iter_mut()
            .find(|record| record.kind == InstalledKind::Tool && record.id == tool)
            .ok_or(InstallError::RecordsInvalid)?;
        if record.local_build != local {
            record.local_build = local;
            self.publish_next(document)?;
        }
        Ok(())
    }

    /// The caller holds the catalog operation gate, as with `clear_approvals`.
    pub(crate) fn approve_process(&self, id: &str, digests: Digests) -> Result<(), InstallError> {
        let mut document = self.snapshot();
        let record = document
            .records
            .iter_mut()
            .find(|record| record.kind == InstalledKind::Plugin && record.id == id)
            .ok_or(InstallError::RecordsInvalid)?;
        let provenance = record.provenance().ok_or(InstallError::RecordsInvalid)?;
        if !record.matches_approval(digests) {
            record.approval = Some(digests.record(id, provenance));
            self.publish_next(document)?;
        }
        Ok(())
    }
    pub fn generation(&self) -> u64 {
        self.document
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .generation
    }
    /// Publish in memory only after the durable commit point succeeded.
    pub(in crate::catalog) fn published(&self, document: InstalledDocument) {
        *self
            .document
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = document;
    }
    /// T0/A6b.7 revocation persistence: durably clear the approvals of the
    /// named installed native packages before any later load or restart can
    /// observe them, advancing the generation (plans pinned to the old one go
    /// stale). `hosts` are host identities: a plugin's id, or `tool.<tool id>`
    /// for a tool's backend, which no plugin id can equal.
    /// The caller holds the shared catalog operation gate. Returns the
    /// published generation; nothing to clear publishes nothing.
    pub fn clear_approvals(&self, hosts: &[&str]) -> Result<u64, InstallError> {
        let mut document = self.snapshot();
        let mut changed = false;
        for record in &mut document.records {
            let named = match record.kind {
                InstalledKind::Plugin => hosts.contains(&record.id.as_str()),
                InstalledKind::Tool => hosts.contains(&backend_id(&record.id).as_str()),
                InstalledKind::Overlay => false,
            };
            changed |= named && record.clear_approval();
        }
        if !changed {
            return Ok(document.generation);
        }
        self.publish_next(document)
    }

    fn publish_next(&self, mut document: InstalledDocument) -> Result<u64, InstallError> {
        document.generation = document
            .generation
            .checked_add(1)
            .ok_or(InstallError::RecordsInvalid)?;
        publish_records(&self.layout, &document)?;
        let generation = document.generation;
        self.published(document);
        Ok(generation)
    }
}

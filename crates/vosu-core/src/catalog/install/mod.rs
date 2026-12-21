//! M6b I0: verified package staging, transactional graph install and runtime handoff.
//!
//! `InstallExecutor` implements P0's `CatalogExecutor`. `start` only spawns the
//! owned operation onto the executor's runtime; nothing installs on the caller
//! thread. The worker, holding the operation gate for its whole lifetime:
//! 1. resolves any interrupted commit journal (`recovery`);
//! 2. prepares **every** pinned add before publishing anything: public-only,
//!    credential-free download (`download`), exact size + SHA-256 from the
//!    retained handle, staged ZIP preflight on the destination filesystem
//!    (`preflight`), confined assets and SDK manifest/schema/catalog mirror
//!    equality, a tool backend's digest and target library/UI checks
//!    (`prepare`);
//! 3. journals and commits the dependency-first graph all-or-rollback, with
//!    provenance, approvals and `installed_for` records (`commit`);
//! 4. only then hands committed packages to the runtime under the **current**
//!    T0 policy: native plugins through `RuntimeHandoff`, web packages through
//!    the existing host rescan.
//!
//! Cancellation is honoured until publication starts; publication always runs
//! to commit or rollback, and the operation is finished only afterwards.
//! `shutdown` cancels and joins the worker. No lock is held across network,
//! filesystem, plugin or handoff work.
mod commit;
mod download;
mod installed;
mod preflight;
mod prepare;
mod recovery;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_backend;
#[cfg(test)]
mod tests_commit;
#[cfg(test)]
mod tests_migration;
#[cfg(test)]
mod tests_prepare;

#[cfg(test)]
pub(in crate::catalog) use commit::FaultPoint;
pub(in crate::catalog) use commit::{Faults, commit_removal};
pub use download::{DownloadFuture, PackageTransport, PublicPackageTransport};
pub(in crate::catalog) use installed::publish_records;
pub(crate) use installed::read_manifest;
pub use installed::{
    InstalledBackend, InstalledDocument, InstalledFor, InstalledKind, InstalledRecord,
    InstalledStore, MAX_RECORDS, RECORDS_FILE,
};
pub use preflight::MAX_PACKAGE_ENTRIES;
pub use recovery::{JOURNAL_FILE, Resolution, recover};

use crate::catalog::{
    approvals::Approval,
    data_owner::DataQuestion,
    plans::{CatalogExecutor, CatalogOperation, DataAnswer, PinnedPlan},
    sources::{SourceGeneration, SourceIdentity, SourceRecord, SourceSnapshot},
    trust::{CurrentPolicy, InstalledPolicy, PolicyError, Requirement},
};
use std::{
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
};
use tokio_util::sync::CancellationToken;
use vosu_plugin_api::manifest::{PackageKind, PackageManifest, Runtime, ValidationError};

/// Every staged, installed, imported and discovered manifest is read here.
/// vosu refuses a tool with a native backend for now; only this crate's unit
/// tests read the full format, so that they can install and run such a tool.
pub(crate) fn parse_package(text: &str) -> Result<PackageManifest, ValidationError> {
    if cfg!(test) {
        PackageManifest::parse_with_backends(text)
    } else {
        PackageManifest::parse(text)
    }
}

/// Distinct package roots plus records/journal state and private downloads.
/// Each kind root holds its own staging and backups, so every publication
/// rename stays on the destination's filesystem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallLayout {
    pub state: PathBuf,
    pub plugins: PathBuf,
    pub tools: PathBuf,
    pub overlays: PathBuf,
    pub downloads: PathBuf,
}
impl InstallLayout {
    pub fn new(
        state: PathBuf,
        plugins: PathBuf,
        tools: PathBuf,
        overlays: PathBuf,
        downloads: PathBuf,
    ) -> Result<Self, InstallError> {
        let roots = [&plugins, &tools, &overlays];
        let distinct = roots
            .iter()
            .enumerate()
            .all(|(i, a)| roots[..i].iter().all(|b| a != b));
        if !distinct
            || roots
                .iter()
                .chain([&&state, &&downloads])
                .any(|path| !path.is_absolute())
        {
            return Err(InstallError::Layout);
        }
        Ok(Self {
            state,
            plugins,
            tools,
            overlays,
            downloads,
        })
    }
    pub fn root(&self, kind: PackageKind) -> &Path {
        match kind {
            PackageKind::Plugin => &self.plugins,
            PackageKind::Tool => &self.tools,
            PackageKind::Overlay => &self.overlays,
        }
    }
    /// One portable path component per package id; never a traversal.
    pub fn destination(&self, kind: PackageKind, id: &str) -> Result<PathBuf, InstallError> {
        if id.is_empty()
            || id.starts_with('.')
            || id.contains(['/', '\\', ':', '\0'])
            || !vosu_plugin_api::manifest::files::portable_component(id)
        {
            return Err(InstallError::Unsupported(id.to_owned()));
        }
        Ok(self.root(kind).join(id))
    }
}

/// Redacted local diagnostics: never URLs, response bodies or credentials.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InstallError {
    #[error("catalog install cancelled")]
    Cancelled,
    #[error("catalog executor is shut down")]
    Shutdown,
    #[error("confirmed plan missing")]
    NoPlan,
    #[error("package download failed")]
    Download,
    #[error("package size mismatch")]
    SizeMismatch,
    #[error("package SHA-256 mismatch")]
    HashMismatch,
    #[error("{0} is too large to install; raise the package limit in Settings")]
    TooLarge(String),
    #[error("{0} is not installable on this host")]
    Unsupported(String),
    #[error("unsafe package archive: {0}")]
    UnsafeArchive(String),
    #[error("package asset escapes or is missing: {0}")]
    AssetEscapes(String),
    #[error("invalid package asset: {0}")]
    InvalidAsset(String),
    #[error("package differs from its catalog entry: {0}")]
    Manifest(String),
    #[error("package has no library for this host target")]
    MissingTarget,
    #[error("invalid tool backend: {0}")]
    Backend(String),
    #[error("the native backend of {0} is not the reviewed one; review it again")]
    BackendChanged(String),
    #[error("{0} appears twice in one plan")]
    DuplicateAdd(String),
    #[error("{0} exists but is not managed by the catalog; it is never overwritten")]
    Unmanaged(String),
    #[error("{0} is installed from a different source")]
    DifferentSource(String),
    #[error(
        "{0} is installed and named in replaces; data-preserving replacement is not performed by catalog install"
    )]
    ReplacementMigration(String),
    #[error("installed catalog records are unreadable or invalid")]
    RecordsInvalid,
    #[error("installed package {0} is missing or differs from its record")]
    InstalledManifest(String),
    #[error("catalog install recovery required")]
    RecoveryRequired,
    #[error("invalid install layout")]
    Layout,
    #[error("install worker failed")]
    Worker,
    #[error("installed native code did not stop: {0}")]
    Stop(String),
    #[error("filesystem operation failed: {0}")]
    Io(String),
    #[error("{0}")]
    Migration(String),
    #[error("the official migration intent changed; refresh the catalogs and review a new plan")]
    MigrationIntentChanged,
    #[error("official replacement recovery for {id}: {message}")]
    MigrationRecovery {
        kind: InstalledKind,
        id: String,
        message: String,
    },
    #[cfg(test)]
    #[error("simulated crash")]
    SimulatedCrash,
}
impl InstallError {
    /// Keep only the error kind; OS messages are fixed text without paths.
    pub(super) fn io(error: std::io::Error) -> Self {
        Self::Io(error.kind().to_string())
    }
}

/// Post-commit runtime outcome per package; installation itself succeeded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadStatus {
    Loaded,
    /// Served by the existing web host after its rescan (until M7).
    WebRescanned,
    ApprovalRequired,
    /// Current source policy/approval refuses execution (T0 §7.1).
    Refused(PolicyError),
    Failed(String),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadReport {
    pub kind: InstalledKind,
    pub id: String,
    pub status: LoadStatus,
}

/// Exact committed package and its current-policy runtime requirement.
pub struct LoadRequest {
    pub record: InstalledRecord,
    pub directory: PathBuf,
    pub requirement: Requirement,
}

pub type HandoffFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub struct IntentRequest {
    pub intent_id: String,
    pub kind: PackageKind,
    pub target: String,
    pub source: SourceIdentity,
    pub plugin: Option<String>,
}

pub struct LegacyReplacement {
    pub intent_id: String,
    pub kind: PackageKind,
    pub legacy: String,
    pub target: String,
    pub source: SourceIdentity,
}

impl LegacyReplacement {
    pub(crate) fn matches(&self, record: &InstalledRecord, old: &str) -> bool {
        record.package_kind() == self.kind
            && record.source == self.source
            && record.id == self.target
            && old == self.legacy
    }
}

/// Normal-root journal work, serialized by the catalog operation lease.
pub trait MigrationHandoff: Send + Sync {
    fn resolve(&self, snapshots: &[SourceSnapshot]) -> Result<(), InstallError>;
    fn request(&self, id: &str) -> Result<IntentRequest, InstallError>;
    fn replacements(
        &self,
        plan: &PinnedPlan,
    ) -> Result<(Option<LegacyReplacement>, Vec<LegacyReplacement>), InstallError>;
    fn prepare(&self, replacement: &LegacyReplacement, generation: u64)
    -> Result<(), InstallError>;
    fn recover(
        &self,
        layout: &InstallLayout,
        installed: &InstalledDocument,
    ) -> Result<(), InstallError>;
    fn transfer(
        &self,
        layout: &InstallLayout,
        record: &InstalledRecord,
    ) -> Result<(), InstallError>;
}

/// Root composition seam. Called only after the complete graph committed.
pub trait RuntimeHandoff: Send + Sync {
    fn migration(&self) -> Option<&dyn MigrationHandoff> {
        None
    }
    fn load_plugin(self: Arc<Self>, request: LoadRequest) -> HandoffFuture<'static, LoadStatus>;
    /// Blocking, called before directories move or on source revocation. `id`
    /// is a process plugin's id, or `tool.<tool id>` for a tool's backend; the
    /// same holds for the two calls below.
    /// Returns whether the old generation should resume if publication fails.
    fn stop_process(&self, _id: &str) -> Result<bool, String> {
        Ok(false)
    }
    /// Stops what the current source policy no longer allows. Nothing resumes
    /// it: it starts again only once it has the authority.
    fn revoke_process(&self, id: &str) -> Result<(), String> {
        self.stop_process(id).map(|_| ())
    }
    fn resume_process(&self, _id: &str) {}
    fn forget_process(&self, _id: &str) {}
    /// What must be asked before `tool`'s backend from `source` may use the
    /// data already stored under that id. Blocking.
    fn data_question(
        &self,
        _tool: &str,
        _source: &SourceIdentity,
    ) -> Result<Option<DataQuestion>, String> {
        Ok(None)
    }
    /// Applies one answer while the tool's backend is stopped. `false`: the
    /// question changed and nothing was applied. Blocking.
    fn answer_data_question(&self, _answer: &DataAnswer) -> Result<bool, String> {
        Ok(false)
    }
    fn rescan_web(&self) -> HandoffFuture<'_, ()>;
    /// The installed graph durably published a new generation (before any
    /// load). Composition refreshes generation-pinned consumers such as G0
    /// game offers here. Must stay synchronous and bounded (no I/O).
    fn installed_changed(&self) {}
}

/// Fresh S0 source policy at the load boundary; `None` refuses every load.
pub trait PolicySource: Send + Sync {
    fn current(&self) -> Option<(SourceGeneration, Vec<SourceRecord>)>;
    /// A6b.7 daemon-lifetime marker: in-process code of this installed
    /// plugin id was revoked while running and stays in the address space,
    /// so every later load is refused until the daemon restarts.
    fn pending_restart(&self, _plugin: &str) -> bool {
        false
    }
}
impl<F> PolicySource for F
where
    F: Fn() -> Option<(SourceGeneration, Vec<SourceRecord>)> + Send + Sync,
{
    fn current(&self) -> Option<(SourceGeneration, Vec<SourceRecord>)> {
        self()
    }
}

struct Shared {
    store: Arc<InstalledStore>,
    transport: Arc<dyn PackageTransport>,
    handoff: Arc<dyn RuntimeHandoff>,
    policy: Arc<dyn PolicySource>,
    cancel: CancellationToken,
    reports: Mutex<Vec<LoadReport>>,
    faults: Mutex<commit::Faults>,
}

/// Bounded single-worker executor: P0 admits one running operation.
pub struct InstallExecutor {
    shared: Arc<Shared>,
    worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
    runtime: tokio::runtime::Handle,
}
impl InstallExecutor {
    pub fn new(
        store: Arc<InstalledStore>,
        transport: Arc<dyn PackageTransport>,
        handoff: Arc<dyn RuntimeHandoff>,
        policy: Arc<dyn PolicySource>,
        runtime: tokio::runtime::Handle,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                store,
                transport,
                handoff,
                policy,
                cancel: CancellationToken::new(),
                reports: Mutex::new(Vec::new()),
                faults: Mutex::new(commit::Faults::default()),
            }),
            worker: Mutex::new(None),
            runtime,
        }
    }
    /// Per-package load outcomes across startup and committed operations.
    pub fn load_reports(&self) -> Vec<LoadReport> {
        self.shared
            .reports
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn update_plugin_report(&self, id: &str, status: Option<LoadStatus>) {
        self.update_report(InstalledKind::Plugin, id, status);
    }

    pub(crate) fn update_report(&self, kind: InstalledKind, id: &str, status: Option<LoadStatus>) {
        let mut reports = self
            .shared
            .reports
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let matching = reports
            .iter()
            .position(|report| report.kind == kind && report.id == id);
        match (matching, status) {
            (Some(index), Some(status)) => reports[index].status = status,
            (Some(index), None) => {
                reports.remove(index);
            }
            (None, Some(status)) => reports.push(LoadReport {
                kind,
                id: id.to_owned(),
                status,
            }),
            (None, None) => {}
        }
    }

    /// Startup load of the already committed graph (the store's `open` ran
    /// recovery first) through the same current-policy handoff as a fresh
    /// install, dependency-first in record order. Composition calls it once,
    /// before discovery starts and before any catalog operation can run.
    pub async fn load_committed(&self) -> Vec<LoadReport> {
        let layout = self.shared.store.layout().clone();
        let installed = Arc::new(self.shared.store.snapshot());
        let recovery = if self.shared.handoff.migration().is_some() {
            let handoff = Arc::clone(&self.shared.handoff);
            let layout = layout.clone();
            let installed = Arc::clone(&installed);
            tokio::task::spawn_blocking(move || {
                handoff
                    .migration()
                    .map_or(Ok(()), |migration| migration.recover(&layout, &installed))
            })
            .await
            .unwrap_or(Err(InstallError::Worker))
        } else {
            Ok(())
        };
        let reports = hand_off(
            &self.shared,
            &layout,
            &installed.records,
            recovery.as_ref().err(),
        )
        .await;
        self.shared
            .reports
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone_from(&reports);
        reports
    }
    /// Await the current operation without cancelling it (its job is
    /// finished, committed or rolled back, when this returns).
    pub async fn wait_idle(&self) {
        let worker = self
            .worker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(worker) = worker {
            let _ = worker.await;
        }
    }
    /// Cancel and join the owned worker. Publication already in progress
    /// finishes its commit or rollback first; the job is then finished.
    pub async fn shutdown(&self) {
        self.shared.cancel.cancel();
        let worker = self
            .worker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(worker) = worker {
            let _ = worker.await;
        }
    }
    #[cfg(test)]
    fn inject(&self, faults: commit::Faults) {
        *self.shared.faults.lock().unwrap() = faults;
    }
}
impl Drop for InstallExecutor {
    fn drop(&mut self) {
        // An unjoined worker still rolls back and finishes its job.
        self.shared.cancel.cancel();
    }
}
impl CatalogExecutor for InstallExecutor {
    fn start(&self, operation: CatalogOperation) -> Result<(), String> {
        if self.shared.cancel.is_cancelled() {
            return Err(InstallError::Shutdown.to_string());
        }
        let mut worker = self.worker.lock().unwrap_or_else(PoisonError::into_inner);
        if worker.as_ref().is_some_and(|handle| !handle.is_finished()) {
            return Err("catalog executor busy".into());
        }
        let shared = Arc::clone(&self.shared);
        *worker = Some(self.runtime.spawn(run(shared, operation)));
        Ok(())
    }
}

async fn run(shared: Arc<Shared>, operation: CatalogOperation) {
    let confirmed = operation
        .confirmed()
        .map(|c| (Arc::clone(&c.plan), c.approvals.clone(), c.data.clone()));
    let result = match confirmed {
        Some((plan, approvals, data)) => execute(&shared, &operation, plan, approvals, data).await,
        None => Err(InstallError::NoPlan),
    };
    operation.finish(result.map_err(|error| error.to_string()));
}

async fn execute(
    shared: &Arc<Shared>,
    operation: &CatalogOperation,
    plan: Arc<PinnedPlan>,
    approvals: Vec<Approval>,
    data: Vec<DataAnswer>,
) -> Result<(), InstallError> {
    let layout = shared.store.layout().clone();
    let recovered = layout.clone();
    let shared_for_recovery = Arc::clone(shared);
    tokio::task::spawn_blocking(move || {
        recover(&recovered)?;
        if let Some(migration) = shared_for_recovery.handoff.migration() {
            migration.recover(&recovered, &shared_for_recovery.store.snapshot())?;
        }
        Ok::<_, InstallError>(())
    })
    .await
    .map_err(|_| InstallError::Worker)??;
    let common_defs = Arc::new(
        crate::state::schema::SchemaRegistry::with_core()
            .map_err(|_| InstallError::Worker)?
            .common_defs()
            .clone(),
    );
    let context = prepare::PrepareContext {
        layout: &layout,
        transport: shared.transport.as_ref(),
        common_defs: &common_defs,
        cancel: &shared.cancel,
    };
    let mut prepared = Vec::with_capacity(plan.adds().len());
    for add in plan.adds() {
        if shared.cancel.is_cancelled() {
            return Err(InstallError::Cancelled);
        }
        operation.progress("downloading", &add.entry.id);
        prepared.push(prepare::prepare(&context, add).await?);
    }
    if shared.cancel.is_cancelled() {
        return Err(InstallError::Cancelled);
    }
    operation.progress("installing", "");
    let store = Arc::clone(&shared.store);
    let faults = *shared.faults.lock().unwrap_or_else(PoisonError::into_inner);
    let handoff = Arc::clone(&shared.handoff);
    let (committed, migration_result) = tokio::task::spawn_blocking(move || {
        let migration = handoff.migration();
        let (replacement, completed) = match migration {
            Some(migration) => migration.replacements(&plan)?,
            None if plan.migration_intent().is_some() => {
                return Err(InstallError::MigrationIntentChanged);
            }
            None => (None, Vec::new()),
        };
        let current = store.snapshot();
        let mut stopped = Vec::new();
        let result = commit::commit(
            store.layout(),
            &current,
            prepared,
            &approvals,
            faults,
            |record, old| {
                replacement
                    .as_ref()
                    .is_some_and(|active| active.matches(record, old))
                    || completed.iter().any(|old_install| old_install.matches(record, old))
            },
            |next| {
                for record in next.iter().rev() {
                    if let Some(id) = current
                        .record(record.package_kind(), &record.id)
                        .and_then(InstalledRecord::process_id)
                    {
                        let resume = handoff.stop_process(&id).map_err(InstallError::Stop)?;
                        stopped.push((id, resume));
                    }
                }
                if let (Some(migration), Some(replacement)) = (migration, &replacement) {
                    migration.prepare(replacement, current.generation + 1)?;
                }
                Ok(())
            },
        );
        match result {
            Ok(committed) => {
                let migration_result = migration.map_or(Ok(()), |migration| {
                    migration.recover(store.layout(), &committed.document)
                });
                store.published(committed.document);
                // Only now, so a failed install changes nothing about the
                // data. Unanswered, the tool asks the same question itself.
                for answer in &data {
                    match handoff.answer_data_question(answer) {
                        Ok(true) => {}
                        Ok(false) => {
                            tracing::warn!(tool = %answer.tool, "the owner of its data changed; the choice was not applied");
                        }
                        Err(error) => {
                            tracing::warn!(tool = %answer.tool, %error, "the choice about its data was not applied");
                        }
                    }
                }
                for (id, _) in stopped {
                    handoff.forget_process(&id);
                }
                Ok((committed.records, migration_result))
            }
            Err(error) => {
                #[cfg(test)]
                if error == InstallError::SimulatedCrash {
                    return Err(error);
                }
                if !matches!(error, InstallError::RecoveryRequired) {
                    let recovery = migration.map_or(Ok(()), |migration| {
                        migration.recover(store.layout(), &current)
                    });
                    for (id, resume) in stopped.iter().rev() {
                        if *resume {
                            handoff.resume_process(id);
                        }
                    }
                    if let Err(recovery) = recovery {
                        tracing::warn!(%recovery, "could not recover the migration journal after install rollback");
                    }
                }
                Err(error)
            }
        }
    })
    .await
    .map_err(|_| InstallError::Worker)??;
    shared.handoff.installed_changed();
    operation.progress("loading", "");
    let reports = hand_off(shared, &layout, &committed, migration_result.as_ref().err()).await;
    merge_reports(
        &mut shared
            .reports
            .lock()
            .unwrap_or_else(PoisonError::into_inner),
        reports,
    );
    migration_result
}

fn merge_reports(existing: &mut Vec<LoadReport>, incoming: Vec<LoadReport>) {
    for report in incoming {
        if let Some(slot) = existing
            .iter_mut()
            .find(|entry| entry.kind == report.kind && entry.id == report.id)
        {
            slot.status = report.status;
        } else {
            existing.push(report);
        }
    }
}

struct PluginDeps {
    id: String,
    provides: Vec<String>,
    deps: Vec<String>,
}

fn capability_namespace_matches_plugin(capability_id: &str, plugin_id: &str) -> bool {
    let Some((prefix, suffix)) = capability_id.split_once(':') else {
        return false;
    };
    if !matches!(prefix, "field" | "resource" | "action") {
        return false;
    }
    suffix == plugin_id
        || suffix
            .strip_prefix(plugin_id)
            .is_some_and(|rest| rest.starts_with('.'))
}

fn plugin_depends_on(consumer: &PluginDeps, provider: &PluginDeps) -> bool {
    consumer.deps.iter().any(|cap_id| {
        provider
            .provides
            .iter()
            .any(|provided| vosu_plugin_api::covers(provided, cap_id))
            || capability_namespace_matches_plugin(cap_id, &provider.id)
    })
}

/// Topologically sort plugin entries so required and present optional providers
/// load before their consumers, preserving deterministic original order on ties
/// and cycles.
fn topological_plugin_order(entries: &[PluginDeps]) -> Vec<usize> {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;

    let n = entries.len();
    if n <= 1 {
        return (0..n).collect();
    }
    let mut in_degree = vec![0usize; n];
    let mut dependents = vec![Vec::<usize>::new(); n];
    for provider in 0..n {
        for consumer in 0..n {
            if provider != consumer && plugin_depends_on(&entries[consumer], &entries[provider]) {
                dependents[provider].push(consumer);
                in_degree[consumer] += 1;
            }
        }
    }
    let mut ready = BinaryHeap::new();
    for (index, &deg) in in_degree.iter().enumerate() {
        if deg == 0 {
            ready.push(Reverse(index));
        }
    }
    let mut order = Vec::with_capacity(n);
    let mut visited = vec![false; n];
    while let Some(Reverse(provider)) = ready.pop() {
        visited[provider] = true;
        order.push(provider);
        for &consumer in &dependents[provider] {
            in_degree[consumer] -= 1;
            if in_degree[consumer] == 0 {
                ready.push(Reverse(consumer));
            }
        }
    }
    if order.len() < n {
        for (index, &was_visited) in visited.iter().enumerate() {
            if !was_visited {
                order.push(index);
            }
        }
    }
    order
}

fn order_plugins(layout: &InstallLayout, plugins: &[InstalledRecord]) -> Vec<usize> {
    let entries: Vec<PluginDeps> = plugins
        .iter()
        .map(|record| {
            let (provides, deps) = read_manifest(layout, record)
                .ok()
                .map(|manifest| {
                    let fields = manifest.fields();
                    let provides = fields.provides.iter().map(|c| c.id.clone()).collect();
                    let deps = fields
                        .requires
                        .iter()
                        .chain(fields.optional.iter())
                        .map(|c| c.id.clone())
                        .collect();
                    (provides, deps)
                })
                .unwrap_or_default();
            PluginDeps {
                id: record.id.clone(),
                provides,
                deps,
            }
        })
        .collect();
    topological_plugin_order(&entries)
}

async fn transfer_before_load(
    shared: &Shared,
    layout: &InstallLayout,
    record: &InstalledRecord,
) -> Result<(), InstallError> {
    if shared.handoff.migration().is_none() || !record.source.is_allowlisted() {
        return Ok(());
    }
    let layout = layout.clone();
    let record = record.clone();
    let handoff = Arc::clone(&shared.handoff);
    tokio::task::spawn_blocking(move || {
        handoff
            .migration()
            .map_or(Ok(()), |migration| migration.transfer(&layout, &record))
    })
    .await
    .map_err(|_| InstallError::Worker)?
}

/// What the package's native half, a plugin or a tool's backend, can be set to.
pub(crate) fn installed_settings_schema(
    layout: &InstallLayout,
    record: &InstalledRecord,
) -> Result<Option<vosu_plugin_api::manifest::settings::SettingsSchema>, InstallError> {
    use vosu_plugin_api::manifest::settings::{MAX_SETTINGS_SCHEMA_BYTES, SettingsSchema};
    let path = match read_manifest(layout, record)? {
        PackageManifest::Plugin(plugin) => plugin.settings_schema,
        PackageManifest::Tool(tool) => tool.backend.and_then(|backend| {
            let path = backend.settings_schema?;
            Some(format!("{}/{path}", backend.root))
        }),
        PackageManifest::Overlay(_) => None,
    };
    let Some(path) = path else {
        return Ok(None);
    };
    let root = layout.destination(record.package_kind(), &record.id)?;
    let text = preflight::read_asset(&root, &path, MAX_SETTINGS_SCHEMA_BYTES)?;
    SettingsSchema::parse(&text)
        .map(Some)
        .map_err(|_| InstallError::InvalidAsset(path))
}

async fn hand_off(
    shared: &Shared,
    layout: &InstallLayout,
    records: &[InstalledRecord],
    recovery_error: Option<&InstallError>,
) -> Vec<LoadReport> {
    let current = shared.policy.current();
    let mut reports = Vec::with_capacity(records.len());
    let mut plugins = Vec::new();
    let mut web = Vec::new();
    if let Some(error) = recovery_error {
        tracing::warn!(%error, "catalog migration recovery did not complete");
    }
    for record in records {
        if let Some(error @ InstallError::MigrationRecovery { kind, id, .. }) = recovery_error
            && record.kind == *kind
            && record.id == *id
        {
            reports.push(LoadReport {
                kind: record.kind,
                id: record.id.clone(),
                status: LoadStatus::Failed(error.to_string()),
            });
            continue;
        }
        let matches_fixture = record.matches_fixture_source();
        if record.fixture {
            tracing::info!(
                id = %record.id,
                source = record.source.as_str(),
                trust = "official-fixture",
                fixture = true,
                selected = matches_fixture,
                "found installed catalog fixture"
            );
        }
        if record.package_kind() != PackageKind::Plugin {
            web.push(record);
        } else {
            plugins.push(record.clone());
        }
    }
    let plugin_order = if plugins.len() > 1 {
        let layout_for_sort = layout.clone();
        let plugins_for_sort = plugins.clone();
        tokio::task::spawn_blocking(move || order_plugins(&layout_for_sort, &plugins_for_sort))
            .await
            .unwrap_or_else(|_| (0..plugins.len()).collect())
    } else {
        (0..plugins.len()).collect()
    };
    for index in plugin_order {
        let record = &plugins[index];
        let kind = record.package_kind();
        let matches_fixture = record.matches_fixture_source();
        if !matches_fixture {
            reports.push(LoadReport {
                kind: record.kind,
                id: record.id.clone(),
                status: LoadStatus::Refused(PolicyError::FixtureSourceMismatch),
            });
            continue;
        }
        let status = match (
            transfer_before_load(shared, layout, record).await,
            &current,
            &record.artifact,
            layout.destination(kind, &record.id),
        ) {
            (Err(error), _, _, _) => LoadStatus::Failed(error.to_string()),
            (Ok(()), Some((generation, sources)), Some(artifact), Ok(directory)) => {
                let policy = CurrentPolicy {
                    generation: *generation,
                    sources,
                };
                let requirement = if artifact.runtime == Runtime::Process {
                    // Even an unapproved process package is registered. M5's
                    // approval gate is the only place it can acquire authority.
                    policy.requirement(artifact)
                } else {
                    policy.authorize_load(
                        &InstalledPolicy::new(artifact.clone(), None)
                            .with_pending_restart(shared.policy.pending_restart(&record.id)),
                    )
                };
                match requirement {
                    Err(error) => LoadStatus::Refused(error),
                    Ok(requirement) => {
                        Arc::clone(&shared.handoff)
                            .load_plugin(LoadRequest {
                                record: record.clone(),
                                directory,
                                requirement,
                            })
                            .await
                    }
                }
            }
            _ => LoadStatus::Refused(PolicyError::StalePolicy),
        };
        reports.push(LoadReport {
            kind: record.kind,
            id: record.id.clone(),
            status,
        });
    }
    if !web.is_empty() {
        for record in web {
            let status = match transfer_before_load(shared, layout, record).await {
                Ok(()) => LoadStatus::WebRescanned,
                Err(error) => LoadStatus::Failed(error.to_string()),
            };
            reports.push(LoadReport {
                kind: record.kind,
                id: record.id.clone(),
                status,
            });
        }
        shared.handoff.rescan_web().await;
    }
    reports
}

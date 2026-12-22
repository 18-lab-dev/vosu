//! Runs tools' private native backends (`docs/v2/tool-backends.md`
//! "Lifecycle and data"). A backend runs while its tool is enabled, trusted
//! and approved, owns its data and has what it requires.
//!
//! [`ToolRegistry::settle_backend`] brings one backend to where those facts
//! put it. It runs after every discovery, so nothing else has to remember to
//! start or stop one. Crashes are the plugin supervisor's: a backend that
//! failed there, or could not be read, stays down until the user restarts it.
//!
//! Lock order: catalog operation gate, registry gate, [`Slot::change`],
//! [`Slot::now`]. No file is hashed and no process started or stopped while
//! `now` is held, so a status read never waits for either.
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    sync::{
        Arc, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use parking_lot::Mutex;
use vosu_plugin_api::manifest::backend_id;

use super::{
    Entry, ToolRegistry,
    backend_owner::{BackendOwner, DataChoice, DataQuestion},
};
use crate::{
    catalog::{installed::StoredPath, runtime::CatalogRuntime, sources::SourceIdentity},
    identity::PluginInstanceId,
    plugin::{
        BackendSource, Execution, HostError, LoadedPlugin, PluginHost, ProcessPackage, WorkerPool,
        approval::{ApprovalStore, RevokedApprovals},
        backend::{BackendDigests, BackendOrigin, BackendPackage},
        load_backend,
        process::supervisor::ProcessStatus,
    },
};

mod routes;
mod view;

/// Backend instance ids start far above bundled, `--plugin` and catalog ones.
const FIRST_INSTANCE: u64 = 1 << 40;

/// How long a management action waits for a change already in progress.
const CHANGE_WAIT: Duration = Duration::from_secs(2);

/// What composition gives the registry so that it can run backends.
pub struct BackendParts {
    pub host: Arc<PluginHost>,
    pub approvals: Arc<ApprovalStore>,
    /// Holds the approvals of catalog tools and the catalog operation gate.
    pub catalog: Weak<CatalogRuntime>,
    pub pool: Arc<WorkerPool>,
    /// Whether 1.x data has yet to reach this tool from this origin.
    pub migrating: Migrating,
}

pub type Migrating = Box<dyn Fn(&str, &BackendOwner) -> Option<PendingTransfer> + Send + Sync>;

/// Why a tool's 1.x data is not there yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingTransfer {
    /// It comes as soon as the package is installed.
    Moving,
    /// It was tried and did not work. vosu tries again when it starts.
    Failed(String),
}

pub(super) struct Backends {
    parts: BackendParts,
    next_instance: AtomicU64,
    slots: Mutex<BTreeMap<String, Arc<Slot>>>,
}

/// One tool id's place in the plugin host. It is kept once made, so everyone
/// who changes this id takes the same locks.
struct Slot {
    instance: PluginInstanceId,
    /// One start, stop or management action at a time.
    change: Mutex<()>,
    now: Mutex<Now>,
}

#[derive(Default)]
struct Now {
    /// The catalog or an import is replacing the package: nothing starts.
    held: bool,
    entry: Option<Arc<Entry>>,
    plugin: Option<LoadedPlugin>,
    condition: Condition,
}

#[derive(Clone, Default)]
enum Condition {
    #[default]
    Stopped,
    /// Its files are being read, or it is about to start.
    Checking,
    Waiting(String),
    Migrating(PendingTransfer),
    ApprovalRequired {
        code: String,
        message: String,
    },
    DataOwner(DataQuestion),
    Failed {
        code: String,
        message: String,
    },
    /// Handed to the supervisor, which knows the rest.
    Created,
}

/// Whether a data question also says how large the data folder is. Measuring
/// walks the whole tree.
#[derive(Clone, Copy)]
enum Size<'a> {
    Measure,
    Skip,
    /// This question's, if it is still about the same data.
    Known(&'a DataQuestion),
}

impl Condition {
    fn failed(code: &str, message: impl std::fmt::Display) -> Self {
        Self::Failed {
            code: code.to_owned(),
            message: message.to_string(),
        }
    }
}

impl Backends {
    fn slot(&self, tool: &str) -> Arc<Slot> {
        let mut slots = self.slots.lock();
        let slot = slots.entry(tool.to_owned()).or_insert_with(|| {
            Arc::new(Slot {
                instance: PluginInstanceId::new(self.next_instance.fetch_add(1, Ordering::Relaxed)),
                change: Mutex::new(()),
                now: Mutex::default(),
            })
        });
        Arc::clone(slot)
    }

    /// Without an instance there is nothing to wait for or report.
    fn status(&self, slot: &Slot) -> Option<ProcessStatus> {
        self.parts.host.process_status(slot.instance)
    }

    /// Stops the process, if there is one, and says where that leaves it.
    fn stop(&self, slot: &Slot, condition: Condition) {
        if matches!(slot.now.lock().condition, Condition::Created) {
            match self.parts.host.teardown_instance(slot.instance) {
                // A process that outlived its grace is dead by now.
                Ok(()) | Err(HostError::DestroyTimedOut | HostError::UnknownInstance) => {}
                Err(error) => tracing::warn!(%error, "a tool's backend was slow to stop"),
            }
        }
        slot.now.lock().condition = condition;
    }

    /// Stops it and forgets the files it was read from.
    fn unload(&self, slot: &Slot, condition: Condition) {
        self.stop(slot, condition);
        slot.now.lock().plugin = None;
    }
}

/// The process package of a loaded backend.
fn package(plugin: &LoadedPlugin) -> (&ProcessPackage, &BackendPackage) {
    let Execution::Process(process) = plugin.execution() else {
        unreachable!("load_backend only returns process packages");
    };
    (
        process,
        process.backend().expect("load_backend attaches it"),
    )
}

impl Entry {
    pub(super) fn has_backend(&self) -> bool {
        self.manifest
            .as_ref()
            .is_some_and(|manifest| manifest.backend.is_some())
    }

    /// Whose data this package's backend may use.
    fn origin(&self) -> BackendOwner {
        match &self.catalog {
            Some(origin) => BackendOwner::Catalog {
                source: origin.source.clone(),
            },
            None => BackendOwner::Local {},
        }
    }
}

impl ToolRegistry {
    /// Attached once, before [`Self::activate`].
    pub fn attach_backends(&self, parts: BackendParts) {
        let attached = self.backends.set(Backends {
            parts,
            next_instance: AtomicU64::new(FIRST_INSTANCE),
            slots: Mutex::default(),
        });
        assert!(attached.is_ok(), "tool backends already attached");
    }

    fn backend_ids(&self) -> BTreeSet<String> {
        let Some(backends) = self.backends.get() else {
            return BTreeSet::new();
        };
        let mut ids: BTreeSet<_> = backends
            .slots
            .lock()
            .iter()
            .filter(|(_, slot)| slot.now.lock().entry.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        ids.extend(
            self.entries
                .lock()
                .values()
                .filter(|entry| entry.has_backend())
                .map(|entry| entry.id.clone()),
        );
        ids
    }

    /// Settles every backend and waits for the starts and stops that takes.
    pub(super) async fn settle_backends(self: &Arc<Self>) {
        let settling: Vec<_> = self
            .backend_ids()
            .into_iter()
            .map(|id| {
                let owner = Arc::clone(self);
                tokio::task::spawn_blocking(move || owner.settle_backend(&id))
            })
            .collect();
        for task in settling {
            let _ = task.await;
        }
    }

    /// Settles every backend that no one is changing, without waiting.
    pub(super) fn settle_idle_backends(self: &Arc<Self>) {
        for id in self.backend_ids() {
            let owner = Arc::clone(self);
            tokio::task::spawn_blocking(move || {
                let Some(backends) = owner.backends.get() else {
                    return;
                };
                let slot = backends.slot(&id);
                {
                    let Some(_change) = slot.change.try_lock() else {
                        return;
                    };
                    owner.settle(backends, &slot, &id);
                }
                owner.publish();
            });
        }
    }

    /// Starts, stops or reloads one tool's backend until it matches the tool.
    /// Blocking: it may hash files and wait for a process.
    pub(crate) fn settle_backend(&self, id: &str) {
        let Some(backends) = self.backends.get() else {
            return;
        };
        let slot = backends.slot(id);
        {
            let _change = slot.change.lock();
            self.settle(backends, &slot, id);
        }
        self.publish();
    }

    /// The caller holds `slot.change`.
    fn settle(&self, backends: &Backends, slot: &Slot, id: &str) {
        if slot.now.lock().held || self.stopping.load(Ordering::Acquire) {
            return;
        }
        let entry = self
            .entry(id)
            .ok()
            .filter(|entry| entry.has_backend() && entry.error.is_none());
        let Some(entry) = entry.filter(|entry| entry.package.is_live()) else {
            backends.unload(slot, Condition::Stopped);
            slot.now.lock().entry = None;
            backends.parts.host.forget_stopped_process(slot.instance);
            return;
        };
        let known = slot.now.lock().entry.clone();
        if !known.is_some_and(|known| Arc::ptr_eq(&known, &entry)) {
            // Another package, even under the same id: its page must never
            // reach the old backend.
            backends.unload(slot, Condition::Stopped);
            slot.now.lock().entry = Some(Arc::clone(&entry));
        }
        if !self.enabled(&entry) {
            return backends.unload(slot, Condition::Stopped);
        }
        if let Some(reason) = self.unmet_by_backend(&entry) {
            return backends.unload(slot, Condition::Waiting(reason));
        }
        let created = matches!(slot.now.lock().condition, Condition::Created);
        if !created && let Some(transfer) = (backends.parts.migrating)(id, &entry.origin()) {
            return backends.unload(slot, Condition::Migrating(transfer));
        }
        let Some(plugin) = self.loaded(backends, slot, &entry) else {
            return;
        };
        let (process, backend) = package(&plugin);
        if let Err(failure) = backends.parts.approvals.authorize_backend(process, backend) {
            let (code, message) = (failure.code, failure.message);
            return backends.stop(
                slot,
                if code.starts_with("approval_") {
                    Condition::ApprovalRequired { code, message }
                } else {
                    Condition::Failed { code, message }
                },
            );
        }
        if !self.trusted(&entry) {
            return backends.stop(
                slot,
                Condition::ApprovalRequired {
                    code: "approval_required".to_owned(),
                    message: "the tool is not trusted yet".to_owned(),
                },
            );
        }
        if created {
            return;
        }
        // Before anything creates its folder or reads its settings.
        let asked = match &slot.now.lock().condition {
            Condition::DataOwner(question) => Some(question.clone()),
            _ => None,
        };
        let origin = entry.origin();
        let size = asked.as_ref().map_or(Size::Measure, Size::Known);
        match self.data_question(id, &origin, size) {
            Ok(None) => {}
            Ok(Some(question)) => {
                slot.now.lock().condition = Condition::DataOwner(question);
                return;
            }
            Err(error) => {
                slot.now.lock().condition = Condition::failed("data_owner_unreadable", error);
                return;
            }
        }
        if let Err(error) = self.owners.set(id, Some(origin)) {
            slot.now.lock().condition = Condition::failed("not_saved", error);
            return;
        }
        slot.now.lock().condition = Condition::Created;
        if let Err(error) = backends.parts.host.create_instance(
            slot.instance,
            &plugin,
            self.tool_data(id),
            Some(Arc::clone(&backends.parts.pool)),
        ) {
            tracing::warn!(tool = id, %error, "tool backend did not start");
        }
    }

    /// The backend as it was last read, reading it now if nothing was. A
    /// package that could not be read is not read again until it changes or
    /// the user restarts it.
    fn loaded(&self, backends: &Backends, slot: &Slot, entry: &Entry) -> Option<LoadedPlugin> {
        {
            let mut now = slot.now.lock();
            if let Some(plugin) = &now.plugin {
                return Some(plugin.clone());
            }
            if matches!(now.condition, Condition::Failed { .. }) {
                return None;
            }
            now.condition = Condition::Checking;
        }
        match self.read_backend(backends, entry) {
            Ok(plugin) => {
                slot.now.lock().plugin = Some(plugin.clone());
                Some(plugin)
            }
            Err(error) => {
                tracing::warn!(tool = %entry.id, %error, "tool backend cannot be loaded");
                slot.now.lock().condition =
                    Condition::failed(crate::plugin::approval::BACKEND_UNVERIFIED, error);
                None
            }
        }
    }

    fn read_backend(&self, backends: &Backends, entry: &Entry) -> Result<LoadedPlugin, HostError> {
        let source = match &entry.catalog {
            Some(origin) => BackendSource::Installed {
                source: origin.source.as_str(),
                fixture: origin.fixture,
                official: origin.source.is_official(),
            },
            None => BackendSource::Local,
        };
        load_backend(
            &self.version,
            &backends.parts.host.validation_snapshot(),
            &entry.root,
            &entry.identity,
            source,
        )
    }

    /// The question to ask before `origin` may use what is stored for `tool`,
    /// or `None` if it may.
    fn data_question(
        &self,
        tool: &str,
        origin: &BackendOwner,
        size: Size<'_>,
    ) -> Result<Option<DataQuestion>, String> {
        self.question_from(tool, self.owners.owner(tool)?, origin, size)
    }

    fn question_from(
        &self,
        tool: &str,
        from: Option<BackendOwner>,
        origin: &BackendOwner,
        size: Size<'_>,
    ) -> Result<Option<DataQuestion>, String> {
        if from.as_ref() == Some(origin) {
            return Ok(None);
        }
        let folder = self.tool_data(tool);
        let stored = self.backend_settings(tool)?;
        let exists = match std::fs::symlink_metadata(&folder) {
            Ok(_) => true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(format!("the data folder: {error}")),
        };
        // An owner with nothing stored protects nothing.
        if !exists && stored.is_empty() {
            return Ok(None);
        }
        let paths = match size {
            Size::Known(asked)
                if asked.asks(from.as_ref(), origin) && asked.paths.is_empty() != exists =>
            {
                asked.paths.clone()
            }
            Size::Skip => StoredPath::unmeasured(&folder).into_iter().collect(),
            _ => StoredPath::read(&folder).into_iter().collect(),
        };
        Ok(Some(DataQuestion {
            from,
            to: origin.clone(),
            paths,
            settings: stored.len(),
            secrets: stored
                .values()
                .any(|value| value.as_str().is_some_and(|text| !text.is_empty())),
        }))
    }

    fn backend_settings(
        &self,
        tool: &str,
    ) -> Result<serde_json::Map<String, serde_json::Value>, String> {
        let Some(backends) = self.backends.get() else {
            return Err("vosu is still starting".to_owned());
        };
        backends
            .parts
            .host
            .settings()
            .stored_overrides(&backend_id(tool))
            .map_err(|error| error.to_string())
    }

    /// What installing `tool` from `source` would have to ask first.
    pub(crate) fn install_data_question(
        &self,
        tool: &str,
        source: &SourceIdentity,
    ) -> Result<Option<DataQuestion>, String> {
        let source = source.clone();
        self.data_question(tool, &BackendOwner::Catalog { source }, Size::Measure)
    }

    /// What a new local package must ask: vosu cannot tell whether the one that
    /// left the data here had the same author, so its owner counts as unknown.
    pub(crate) fn new_local_data_question(
        &self,
        tool: &str,
    ) -> Result<Option<DataQuestion>, String> {
        self.question_from(tool, None, &BackendOwner::Local {}, Size::Measure)
    }

    /// What replacing `tool` with a local package would have to ask first.
    pub(crate) fn local_data_question(&self, tool: &str) -> Result<Option<DataQuestion>, String> {
        self.data_question(tool, &BackendOwner::Local {}, Size::Measure)
    }

    /// The same for the tool list, which is read every few seconds: no size.
    pub(super) fn listed_local_data_question(&self, tool: &str) -> Option<DataQuestion> {
        let question = self.data_question(tool, &BackendOwner::Local {}, Size::Skip);
        question.ok().flatten()
    }

    /// Applies the answer to a data question, unless it is no longer the
    /// question. Refuses while a backend with this id runs, whoever's it is:
    /// it would keep using what is deleted or given away. The owner changes
    /// last: a crash while deleting leaves the rest with its old owner.
    pub(crate) fn answer_data_question(
        &self,
        tool: &str,
        from: Option<&BackendOwner>,
        to: &BackendOwner,
        choice: DataChoice,
    ) -> Result<bool, String> {
        let current = self.data_question(tool, to, Size::Skip)?;
        if !current.is_some_and(|question| question.asks(from, to)) {
            return Ok(false);
        }
        if self.backends.get().is_some_and(|backends| {
            let slot = backends.slot(tool);
            let now = slot.now.lock();
            matches!(now.condition, Condition::Created)
        }) {
            return Err("a backend is still using it".to_owned());
        }
        if choice == DataChoice::Delete {
            match std::fs::remove_dir_all(self.tool_data(tool)) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    return Err(format!("the data folder: {error}"));
                }
                _ => {}
            }
            self.remove_backend_settings(tool)
                .map_err(|error| error.to_string())?;
        }
        self.owners.set(tool, Some(to.clone()))?;
        Ok(true)
    }

    /// Whether a `vosu --tool` folder uses this id, and so its data, now.
    pub(crate) fn developed(&self, tool: &str) -> bool {
        self.entry(tool)
            .is_ok_and(|entry| entry.source == "dev" && entry.has_backend())
    }

    pub(super) fn remove_backend_settings(&self, tool: &str) -> io::Result<()> {
        match self.backends.get() {
            Some(backends) => backends
                .parts
                .host
                .settings()
                .delete_overrides(&backend_id(tool))
                .map_err(io::Error::other),
            None => Ok(()),
        }
    }

    /// Forgets who owned the data once neither data nor settings are left.
    pub(super) fn forget_empty_owner(&self, tool: &str) -> io::Result<()> {
        if self.backends.get().is_none()
            || self.tool_data(tool).symlink_metadata().is_ok()
            || !self
                .backend_settings(tool)
                .map_err(io::Error::other)?
                .is_empty()
        {
            return Ok(());
        }
        self.owners.set(tool, None).map_err(io::Error::other)
    }

    /// Stops `tool`'s backend and keeps it down until [`Self::release_backend`]
    /// or [`Self::forget_backend`]: its package is about to be replaced.
    /// Blocking. Returns whether there is something to release.
    pub(crate) fn hold_backend(&self, tool: &str) -> bool {
        let Some(backends) = self.backends.get() else {
            return false;
        };
        let slot = backends.slot(tool);
        {
            let _change = slot.change.lock();
            slot.now.lock().held = true;
            backends.unload(&slot, Condition::Stopped);
        }
        self.publish();
        true
    }

    /// The package was not replaced after all.
    pub(crate) fn release_backend(&self, tool: &str) {
        self.forget_backend(tool);
        self.settle_backend(tool);
    }

    /// The package was replaced or removed. The next discovery settles it.
    pub(crate) fn forget_backend(&self, tool: &str) {
        if let Some(backends) = self.backends.get() {
            backends.slot(tool).now.lock().held = false;
        }
    }

    /// Removes every approval of the local package in `folder`.
    pub(super) fn revoke_local_approvals(&self, folder: &Path) -> io::Result<RevokedApprovals> {
        let Some(backends) = self.backends.get() else {
            return Ok(RevokedApprovals::default());
        };
        // Approvals name the canonical folder, which may be gone by now.
        let folder = match (folder.parent(), folder.file_name()) {
            (Some(parent), Some(name)) => parent.canonicalize()?.join(name),
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        };
        backends.parts.approvals.revoke_package_directory(&folder)
    }

    pub(super) fn restore_local_approvals(&self, revoked: RevokedApprovals) -> io::Result<()> {
        match self.backends.get() {
            Some(backends) => backends.parts.approvals.restore_revoked(revoked),
            None => Ok(()),
        }
    }

    /// Approves exactly the backend of the tool just imported to `folder`.
    pub(crate) fn approve_import(
        &self,
        tool: &str,
        folder: &Path,
        digests: BackendDigests,
    ) -> io::Result<()> {
        let backends = self
            .backends
            .get()
            .ok_or_else(|| io::Error::other("vosu is still starting"))?;
        let path = folder.canonicalize()?;
        let approval = digests.approval(tool, BackendOrigin::Local { path });
        backends.parts.approvals.approve_backend(approval)
    }

    /// What `tool` requires and does not find, for its page or its backend.
    pub(crate) fn unmet_by(&self, tool: &str) -> Option<String> {
        self.blocked_capabilities(self.entry(tool).ok()?.as_ref())
    }

    /// Why the backend of `tool` does not run although it should, once it was
    /// settled. A disabled tool's backend should not.
    pub(crate) fn backend_failure(&self, tool: &str) -> Option<String> {
        let entry = match self.entry(tool) {
            Ok(entry) => entry,
            Err(error) => return Some(error),
        };
        if let Some(error) = &entry.error {
            return Some(error.clone());
        }
        let seen = self.see_backend(&entry)?;
        (!matches!(seen.state, "running" | "stopped"))
            .then(|| seen.detail.unwrap_or_else(|| seen.state.to_owned()))
    }
}

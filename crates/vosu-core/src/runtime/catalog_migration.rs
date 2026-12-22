//! Catalog operation-gate extension for the normal-root migration journal.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};

use vosu_plugin_api::manifest::PackageKind;

use crate::catalog::{
    install::{
        InstallError, InstallLayout, InstalledDocument, InstalledKind, InstalledRecord,
        IntentRequest, LegacyReplacement, MigrationHandoff, installed_settings_schema,
        read_manifest,
    },
    plans::PinnedPlan,
    sources::{SourceIdentity, SourceSnapshot},
};
use crate::plugin::settings::PluginSettingsService;
use crate::tools::{
    self, PendingTransfer, ToolRegistry,
    backend_owner::{BackendOwner, BackendOwnerStore},
};

use crate::migration::{
    AF2_TRANSFER_MAP, Af2Owners, Af2Stores, Af2TransferOutcome, Af2TransferRow,
    CatalogSourceLookup, IntentKind, IntentStatus, MigrationError, MigrationJournal,
    MigrationSummary, PendingIntent, SharedSummary, af2_row_for, execute_af2_transfer,
    load_journal, load_migration_summary, resolve_intents, save_journal,
};

pub(crate) struct MigrationRuntime {
    config: PathBuf,
    pub(crate) summary: SharedSummary,
    tools: OnceLock<Weak<ToolRegistry>>,
    settings: Option<Arc<PluginSettingsService>>,
    refreshed: AtomicBool,
    /// Tools whose 1.x data has not arrived yet, or why the journal cannot say.
    awaiting_data: parking_lot::RwLock<Result<BTreeSet<&'static str>, MigrationError>>,
    /// Why the last attempt to give a tool its 1.x data failed, by tool id.
    failed_transfers: parking_lot::RwLock<BTreeMap<String, String>>,
}

impl Af2Owners for BackendOwnerStore {
    fn owner(&self, tool: &str) -> Result<Option<BackendOwner>, MigrationError> {
        Self::owner(self, tool).map_err(|_| MigrationError::BackendOwnersFailed)
    }

    fn record(&self, tool: &str, owner: BackendOwner) -> Result<(), MigrationError> {
        self.set(tool, Some(owner))
            .map_err(|_| MigrationError::BackendOwnersFailed)
    }
}

/// The tools whose backends must not start before their 1.x data arrived.
fn awaiting_data(config: &Path) -> Result<BTreeSet<&'static str>, MigrationError> {
    let journal = load_journal(config)?;
    let intents = journal.map(|journal| journal.pending_intents);
    Ok(intents
        .iter()
        .flatten()
        .filter(|intent| {
            intent.kind == IntentKind::Af2CrossKindTransfer
                && !matches!(
                    intent.status,
                    IntentStatus::Completed | IntentStatus::Collision { .. }
                )
        })
        .filter_map(|intent| af2_row_for(&intent.legacy_id, &intent.official_source))
        .filter_map(Af2TransferRow::owned_tool)
        .collect())
}

impl LegacyReplacement {
    fn from_intent(row: &PendingIntent) -> Option<Self> {
        if row.kind == IntentKind::Af2CrossKindTransfer {
            return None;
        }
        let source = SourceIdentity::parse(&row.official_source).ok()?.identity;
        source.is_allowlisted().then_some(Self {
            intent_id: row.intent_id.clone(),
            kind: row.target_kind()?,
            legacy: row.legacy_id.clone(),
            target: row.resolved_target_id.clone()?,
            source,
        })
    }

    fn uses_af2(&self) -> bool {
        self.kind == PackageKind::Tool && af2_row_for(&self.legacy, self.source.as_str()).is_some()
    }
}

impl MigrationRuntime {
    pub(crate) fn open(config: &Path, settings: Option<Arc<PluginSettingsService>>) -> Self {
        Self {
            config: config.to_path_buf(),
            summary: Arc::new(parking_lot::RwLock::new(
                load_migration_summary(config).map(MigrationSummary::hide_unverified_targets),
            )),
            tools: OnceLock::new(),
            settings,
            refreshed: AtomicBool::new(false),
            awaiting_data: parking_lot::RwLock::new(awaiting_data(config)),
            failed_transfers: parking_lot::RwLock::default(),
        }
    }

    pub(crate) fn attach_tools(&self, registry: &Arc<ToolRegistry>) {
        let _ = self.tools.set(Arc::downgrade(registry));
    }

    /// 1.x overlays whose replacement is not finished: it still has to move
    /// their settings. `None` when the journal cannot be read.
    pub(super) fn unfinished_overlays(&self) -> Option<Vec<String>> {
        let journal = load_journal(&self.config).ok()?;
        let intents = journal.map(|journal| journal.pending_intents);
        Some(
            intents
                .into_iter()
                .flatten()
                .filter(|intent| {
                    intent.kind == IntentKind::OfficialOverlayReplacement
                        && intent.status != IntentStatus::Completed
                })
                .map(|intent| intent.legacy_id)
                .collect(),
        )
    }

    /// 1.x tools whose data or settings the migration may still copy. `None`
    /// when the journal cannot be read.
    pub(super) fn unfinished_tools(&self) -> Option<Vec<String>> {
        let journal = load_journal(&self.config).ok()?;
        let intents = journal.map(|journal| journal.pending_intents);
        Some(
            intents
                .into_iter()
                .flatten()
                .filter(|intent| {
                    intent.kind != IntentKind::OfficialOverlayReplacement
                        && intent.status != IntentStatus::Completed
                })
                .map(|intent| intent.legacy_id)
                .collect(),
        )
    }

    /// Why the backend of `tool` from `origin` must wait, if it must: its first
    /// start would create the data folder that its 1.x data has yet to be
    /// copied to. Only the row's official package gets that data. Reads no
    /// file.
    pub(crate) fn pending_transfer(
        &self,
        tool: &str,
        origin: &BackendOwner,
    ) -> Option<PendingTransfer> {
        let BackendOwner::Catalog { source } = origin else {
            return None;
        };
        let mut rows = AF2_TRANSFER_MAP.iter();
        rows.find(|row| row.owned_tool() == Some(tool) && row.official_source == source.as_str())?;
        match self.awaiting_data.read().as_ref() {
            Ok(tools) if !tools.contains(tool) => None,
            Ok(_) => {
                let failed = self.failed_transfers.read().get(tool).cloned();
                Some(failed.map_or(PendingTransfer::Moving, PendingTransfer::Failed))
            }
            Err(error) => Some(PendingTransfer::Failed(error.to_string())),
        }
    }

    fn tools(&self) -> Option<Arc<ToolRegistry>> {
        self.tools.get()?.upgrade()
    }

    fn load(&self) -> Result<Option<MigrationJournal>, MigrationError> {
        Ok(load_journal(&self.config)?.filter(|journal| journal.local_conversion_complete))
    }

    fn publish(&self, journal: &mut MigrationJournal) -> Result<(), MigrationError> {
        save_journal(&self.config, journal)?;
        self.refresh_summary();
        Ok(())
    }

    fn refresh_summary(&self) {
        let mut summary = load_migration_summary(&self.config);
        if !self.refreshed.load(Ordering::Relaxed) {
            summary = summary.map(MigrationSummary::hide_unverified_targets);
        }
        *self.summary.write() = summary;
        *self.awaiting_data.write() = awaiting_data(&self.config);
    }
}

impl From<MigrationError> for InstallError {
    fn from(error: MigrationError) -> Self {
        if error == MigrationError::IntentChanged {
            Self::MigrationIntentChanged
        } else {
            Self::Migration(error.to_string())
        }
    }
}

impl MigrationHandoff for MigrationRuntime {
    fn resolve(&self, snapshots: &[SourceSnapshot]) -> Result<(), InstallError> {
        let Some(mut journal) = self.load()? else {
            return Ok(());
        };
        if journal.pending_intents.is_empty() {
            return Ok(());
        }
        let previous = journal.pending_intents.clone();
        resolve_intents(
            &mut journal,
            &CatalogSourceLookup::from_source_snapshots(snapshots),
        );
        for source in snapshots {
            let Some((kind, legacy)) = source.rejected_replace_claim() else {
                continue;
            };
            for intent in &mut journal.pending_intents {
                if intent.kind != IntentKind::Af2CrossKindTransfer
                    && intent.target_kind() == Some(kind)
                    && intent.legacy_id == legacy
                    && intent.official_source == source.source().identity.as_str()
                    && matches!(intent.status, IntentStatus::RetryableError { .. })
                {
                    intent.status = IntentStatus::Conflict {
                        candidates: Vec::new(),
                    };
                }
            }
        }
        if journal.pending_intents != previous {
            save_journal(&self.config, &mut journal)?;
        }
        self.refreshed.store(true, Ordering::Relaxed);
        self.refresh_summary();
        Ok(())
    }

    fn request(&self, id: &str) -> Result<IntentRequest, InstallError> {
        if !self.refreshed.load(Ordering::Relaxed) {
            return Err(MigrationError::IntentChanged.into());
        }
        let journal = self.load()?.ok_or(MigrationError::IntentChanged)?;
        let resolved = |row: &&PendingIntent| {
            row.status == IntentStatus::Pending && row.resolved_target_id.is_some()
        };
        let same_legacy = |left: &PendingIntent, right: &PendingIntent| {
            left.legacy_id == right.legacy_id && left.official_source == right.official_source
        };
        let mut row = journal
            .pending_intents
            .iter()
            .filter(resolved)
            .find(|row| row.intent_id == id)
            .ok_or(MigrationError::IntentChanged)?;
        if row.kind == IntentKind::Af2CrossKindTransfer
            && row.target_kind() == Some(PackageKind::Tool)
        {
            row = journal
                .pending_intents
                .iter()
                .filter(resolved)
                .find(|other| {
                    other.kind == IntentKind::OfficialToolReplacement && same_legacy(row, other)
                })
                .ok_or(MigrationError::IntentChanged)?;
        }
        let source = SourceIdentity::parse(&row.official_source)
            .ok()
            .map(|parsed| parsed.identity)
            .filter(SourceIdentity::is_allowlisted)
            .ok_or(MigrationError::IntentChanged)?;
        let plugin = (row.kind == IntentKind::OfficialToolReplacement)
            .then(|| {
                journal
                    .pending_intents
                    .iter()
                    .filter(resolved)
                    .find(|other| {
                        other.kind == IntentKind::Af2CrossKindTransfer
                            && other.target_kind() == Some(PackageKind::Plugin)
                            && same_legacy(row, other)
                    })
                    .and_then(|other| other.resolved_target_id.clone())
            })
            .flatten();
        Ok(IntentRequest {
            intent_id: row.intent_id.clone(),
            kind: row.target_kind().ok_or(MigrationError::IntentChanged)?,
            target: row
                .resolved_target_id
                .clone()
                .ok_or(MigrationError::IntentChanged)?,
            source,
            plugin,
        })
    }

    fn replacements(
        &self,
        plan: &PinnedPlan,
    ) -> Result<(Option<LegacyReplacement>, Vec<LegacyReplacement>), InstallError> {
        let journal = self.load()?;
        let rows = journal
            .as_ref()
            .map_or(&[][..], |journal| journal.pending_intents.as_slice());
        let mut active = None;
        if let Some(id) = plan.migration_intent() {
            let row = rows
                .iter()
                .find(|row| row.intent_id == id && row.status == IntentStatus::Pending)
                .ok_or(MigrationError::IntentChanged)?;
            let target = row
                .resolved_target_id
                .as_deref()
                .ok_or(MigrationError::IntentChanged)?;
            if !plan.adds().iter().any(|add| {
                row.target_kind() == Some(add.kind)
                    && add.entry.id == target
                    && add.source.is_allowlisted()
                    && add.source.as_str() == row.official_source
                    && (row.kind == IntentKind::Af2CrossKindTransfer
                        || add.entry.replaces.contains(&row.legacy_id))
            }) {
                return Err(MigrationError::IntentChanged.into());
            }
            active = LegacyReplacement::from_intent(row);
        }
        let completed = rows
            .iter()
            .filter(|row| row.status == IntentStatus::Completed)
            .filter_map(LegacyReplacement::from_intent)
            .collect();
        Ok((active, completed))
    }

    fn prepare(
        &self,
        replacement: &LegacyReplacement,
        generation: u64,
    ) -> Result<(), InstallError> {
        let mut journal = self.load()?.ok_or(MigrationError::IntentChanged)?;
        let row = journal
            .pending_intents
            .iter_mut()
            .find(|row| {
                row.intent_id == replacement.intent_id && row.status == IntentStatus::Pending
            })
            .ok_or(MigrationError::IntentChanged)?;
        let registry = self.tools();
        let _guard = registry.as_ref().map(|tools| tools.migration_guard());
        tools::validate_legacy_replacement(
            &self.config,
            replacement.kind,
            &replacement.legacy,
            &replacement.target,
            replacement.uses_af2(),
        )
        .map_err(|_| MigrationError::ReplacementRecovery)?;
        row.status = IntentStatus::Installing { generation };
        self.publish(&mut journal).map_err(InstallError::from)
    }

    fn recover(
        &self,
        layout: &InstallLayout,
        installed: &InstalledDocument,
    ) -> Result<(), InstallError> {
        let result = self.recover_replacement(layout, installed);
        // The transfer to this tool is then not even tried.
        if let Err(InstallError::MigrationRecovery {
            kind: InstalledKind::Tool,
            id,
            message,
        }) = &result
        {
            self.failed_transfers
                .write()
                .insert(id.clone(), message.clone());
        }
        result
    }

    fn transfer(
        &self,
        layout: &InstallLayout,
        record: &InstalledRecord,
    ) -> Result<(), InstallError> {
        let result = self.transfer_data(layout, record);
        if record.kind == InstalledKind::Tool {
            let mut failed = self.failed_transfers.write();
            match &result {
                Ok(()) => failed.remove(&record.id),
                Err(error) => failed.insert(record.id.clone(), error.to_string()),
            };
        }
        result
    }
}

impl MigrationRuntime {
    fn recover_replacement(
        &self,
        layout: &InstallLayout,
        installed: &InstalledDocument,
    ) -> Result<(), InstallError> {
        let Some(mut journal) = self.load()? else {
            return Ok(());
        };
        let Some(row_index) = journal
            .pending_intents
            .iter()
            .position(|row| matches!(row.status, IntentStatus::Installing { .. }))
        else {
            return Ok(());
        };
        let row = &journal.pending_intents[row_index];
        let IntentStatus::Installing { generation } = row.status else {
            unreachable!()
        };
        let replacement =
            LegacyReplacement::from_intent(row).ok_or(MigrationError::JournalCorrupt)?;
        let target_error = |message: String| InstallError::MigrationRecovery {
            kind: replacement.kind.into(),
            id: replacement.target.clone(),
            message,
        };
        let committed = if installed.generation >= generation
            && let Some(record) = installed.record(replacement.kind, &replacement.target)
            && replacement.matches(record, &replacement.legacy)
        {
            read_manifest(layout, record)
                .map_err(|error| target_error(error.to_string()))?
                .fields()
                .replaces
                .contains(&replacement.legacy)
        } else {
            false
        };
        if committed {
            let keep_legacy_record = replacement.uses_af2()
                && journal.pending_intents.iter().any(|transfer| {
                    transfer.kind == IntentKind::Af2CrossKindTransfer
                        && transfer.legacy_id == replacement.legacy
                        && transfer.official_source == replacement.source.as_str()
                        && transfer.status != IntentStatus::Completed
                });
            let registry = self.tools();
            let _guard = registry.as_ref().map(|tools| tools.migration_guard());
            tools::finish_legacy_replacement(
                &self.config,
                registry.as_deref(),
                replacement.kind,
                &replacement.legacy,
                &replacement.target,
                replacement.uses_af2(),
                keep_legacy_record,
            )
            .map_err(|_| target_error(MigrationError::ReplacementRecovery.to_string()))?;
            journal.pending_intents[row_index].status = IntentStatus::Completed;
            self.publish(&mut journal)
                .map_err(|error| target_error(error.to_string()))
        } else {
            journal.pending_intents[row_index].status = IntentStatus::Pending;
            self.publish(&mut journal).map_err(InstallError::from)
        }
    }

    fn transfer_data(
        &self,
        layout: &InstallLayout,
        record: &InstalledRecord,
    ) -> Result<(), InstallError> {
        let Some(target) = AF2_TRANSFER_MAP.iter().find(|row| {
            row.official_source == record.source.as_str()
                && match record.package_kind() {
                    PackageKind::Plugin => row.target_plugin == Some(record.id.as_str()),
                    PackageKind::Tool => {
                        row.target_plugin.is_none()
                            && row.target_web_tool == Some(record.id.as_str())
                    }
                    PackageKind::Overlay => false,
                }
        }) else {
            return Ok(());
        };
        let Some(mut journal) = self.load()? else {
            return Ok(());
        };
        let Some(row) = journal.pending_intents.iter().find(|row| {
            row.kind == IntentKind::Af2CrossKindTransfer
                && row.official_source == target.official_source
                && row.legacy_id == target.legacy_tool_id
        }) else {
            return Ok(());
        };
        if matches!(row.status, IntentStatus::Collision { .. }) {
            return Ok(());
        }
        // The data of a tool's backend waits for the official package that has
        // the backend, not for a local build or a page without one.
        if target.owned_tool().is_some() && (record.local_build || record.backend.is_none()) {
            return Ok(());
        }
        let old = row.legacy_id.clone();
        let has_web_successor = target.target_web_tool.is_some();
        let registry = self.tools();
        let _guard = registry.as_ref().map(|tools| tools.migration_guard());
        if row.status != IntentStatus::Completed {
            let intent_id = row.intent_id.clone();
            let schema = installed_settings_schema(layout, record)?;
            let data = layout.tools.parent().ok_or(InstallError::Layout)?;
            let fallback;
            let settings = if let Some(settings) = &self.settings {
                settings.as_ref()
            } else {
                fallback = PluginSettingsService::new(Arc::new(
                    crate::plugin::settings::PluginSettingsStore::open(&self.config),
                ));
                &fallback
            };
            // The registry answers from memory, so it must see the new owner.
            let own_store;
            let owners = if let Some(registry) = &registry {
                registry.backend_owners()
            } else {
                own_store = BackendOwnerStore::open(&self.config.join("tools"));
                &own_store
            };
            let result = execute_af2_transfer(
                &self.config,
                data,
                &mut journal,
                &intent_id,
                Af2Stores { settings, owners },
                schema.as_ref(),
            );
            self.refresh_summary();
            if !matches!(result?, Af2TransferOutcome::Completed { .. }) {
                return Ok(());
            }
        }
        let web_replaced = journal.pending_intents.iter().any(|intent| {
            intent.kind == IntentKind::OfficialToolReplacement
                && intent.legacy_id == old
                && intent.official_source == target.official_source
                && intent.status == IntentStatus::Completed
        });
        tools::retire_legacy_tool(
            &self.config,
            registry.as_deref(),
            &old,
            has_web_successor && !web_replaced,
        )
        .map_err(|_| MigrationError::ReplacementRecovery)?;
        Ok(())
    }
}

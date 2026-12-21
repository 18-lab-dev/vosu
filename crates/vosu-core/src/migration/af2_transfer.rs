//! Crash-recoverable, copy-only AF.2 data and settings transfer
//! (`docs/v2/ecosystem-release-matrix.md` §5).
//!
//! A row writes up to three independent destinations:
//! 1. Durable data (`<data>/tool-data/<id>/` -> `<data>/plugins/<plugin_id>/`,
//!    or `<data>/tool-data/<tool_id>/` for a tool with its own backend), staged
//!    in a hidden same-parent directory and published atomically.
//! 2. Native settings (`<config>/plugins/settings.json`, including secrets),
//!    under the plugin's id or `tool.<tool_id>`.
//! 3. Web tool settings (`<config>/tools/settings/<web_tool_id>.json`).
//!
//! Before 1 and 2 may write anything for a tool's backend, its official source
//! is recorded as the owner of that data (`docs/v2/tool-backends.md` "Who owns
//! the data"). Stored data of another or an unknown owner is a collision.
//!
//! Each substep persists its durable progress receipt (`data_copied`,
//! `plugin_settings_imported`, `web_settings_copied`) to
//! `<config>/migration-v2-journal.json` immediately after committing, so retry
//! after an interruption skips already-committed substeps instead of mistaking
//! its own partial output for a collision, while still failing closed with
//! `IntentStatus::Collision` on any genuine pre-existing collision on an
//! uncommitted substep.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use vosu_plugin_api::manifest::settings::SettingsSchema;

use crate::catalog::{data_owner::BackendOwner, sources::SourceIdentity};
use crate::plugin::settings::{PluginSettingsService, PluginSettingsStore, SettingsStorage};

use super::MigrationError;
use super::intents::af2_row_for;
use super::journal::{
    Af2TransferSpec, Af2Write, IntentKind, IntentStatus, MigrationJournal, atomic_publish_bytes,
    read_published_bounded, reject_target_symlink, save_journal, sync_parent_dir,
};

/// Settings authority used by the offline store and the live daemon.
pub trait Af2Settings {
    fn existing(&self, id: &str) -> Result<Map<String, Value>, MigrationError>;
    fn import(
        &self,
        id: &str,
        schema: &SettingsSchema,
        values: &Map<String, Value>,
    ) -> Result<Vec<String>, MigrationError>;
}

/// The recorded owners of tool backends' data. `record` is durable when it
/// returns.
pub trait Af2Owners {
    fn owner(&self, tool: &str) -> Result<Option<BackendOwner>, MigrationError>;
    fn record(&self, tool: &str, owner: BackendOwner) -> Result<(), MigrationError>;
}

/// The stores a transfer writes through, because the live daemon caches them.
#[derive(Clone, Copy)]
pub struct Af2Stores<'a> {
    pub settings: &'a dyn Af2Settings,
    pub owners: &'a dyn Af2Owners,
}

impl Af2Settings for PluginSettingsStore {
    fn existing(&self, id: &str) -> Result<Map<String, Value>, MigrationError> {
        self.load(id)
            .map_err(|_| MigrationError::PluginSettingsStoreFailed)
    }

    fn import(
        &self,
        id: &str,
        schema: &SettingsSchema,
        values: &Map<String, Value>,
    ) -> Result<Vec<String>, MigrationError> {
        self.import_missing_overrides(id, schema, values)
            .map(|result| result.imported_keys)
            .map_err(|_| MigrationError::PluginSettingsStoreFailed)
    }
}

impl Af2Settings for PluginSettingsService {
    fn existing(&self, id: &str) -> Result<Map<String, Value>, MigrationError> {
        self.stored_overrides(id)
            .map_err(|_| MigrationError::PluginSettingsStoreFailed)
    }

    fn import(
        &self,
        id: &str,
        schema: &SettingsSchema,
        values: &Map<String, Value>,
    ) -> Result<Vec<String>, MigrationError> {
        self.import_missing_overrides(id, schema, values)
            .map(|result| result.imported_keys)
            .map_err(|_| MigrationError::PluginSettingsStoreFailed)
    }
}

/// Size cap on a single 1.x tool settings JSON file (1 MiB).
const MAX_LEGACY_TOOL_SETTINGS_BYTES: u64 = 1024 * 1024;
/// Hard bound on recursive file copies during one AF.2 transfer.
const MAX_AF2_COPY_FILES: usize = 100_000;
/// Hard bound on total bytes copied during one AF.2 durable-data transfer
/// (32 GiB). A target that cannot get its data never starts, and practice alone
/// keeps up to 2,000 beatmap archives.
const MAX_AF2_COPY_BYTES: u64 = 32 * 1024 * 1024 * 1024;

/// Result of executing one AF.2 copy-only cross-kind data/settings transfer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Af2TransferOutcome {
    AlreadyCompleted,
    Collision {
        path_hint: String,
    },
    Completed {
        copied_data_files: usize,
        imported_plugin_keys: Vec<String>,
        imported_web_tool_keys: Vec<String>,
    },
}

/// Test-only crash-injection points inside [`execute_af2_transfer`] covering
/// every durable substep receipt boundary.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Af2CrashPoint {
    AfterOwnerRecorded,
    AfterFirstFileStaged,
    DataStagedBeforePrepared,
    DataPreparedBeforePublish,
    PluginSettingsPreparedBeforePublish,
    WebSettingsPreparedBeforePublish,
    AfterDataCopied,
    AfterPluginSettingsImported,
    AfterWebSettingsCopied,
    DataPublishedBeforeReceipt,
    PluginSettingsPublishedBeforeReceipt,
    WebSettingsPublishedBeforeReceipt,
}

#[cfg(test)]
impl Af2CrashPoint {
    /// Every boundary, in the order a transfer reaches them.
    pub const ALL: [Self; 12] = [
        Self::AfterOwnerRecorded,
        Self::AfterFirstFileStaged,
        Self::DataStagedBeforePrepared,
        Self::DataPreparedBeforePublish,
        Self::DataPublishedBeforeReceipt,
        Self::AfterDataCopied,
        Self::PluginSettingsPreparedBeforePublish,
        Self::PluginSettingsPublishedBeforeReceipt,
        Self::AfterPluginSettingsImported,
        Self::WebSettingsPreparedBeforePublish,
        Self::WebSettingsPublishedBeforeReceipt,
        Self::AfterWebSettingsCopied,
    ];

    fn reached(self, crash_at: Option<Self>) -> Result<(), MigrationError> {
        if crash_at == Some(self) {
            return Err(MigrationError::InjectedAf2Crash(self));
        }
        Ok(())
    }
}

/// Executes or resumes one closed AF.2 copy-only data and settings transfer row
/// (`docs/v2/ecosystem-release-matrix.md` §5):
/// - Never re-runs once `intent.status == IntentStatus::Completed`.
/// - Preflights ALL uncommitted destinations for collisions BEFORE writing any
///   uncommitted destination; any pre-existing destination data or 2.0 setting
///   records `IntentStatus::Collision { path_hint }` in the journal and leaves
///   both sides completely untouched.
/// - Persists per-substep durable receipts (`data_copied`,
///   `plugin_settings_imported`, `web_settings_copied`) to the journal after
///   each substep so crash replay resumes cleanly without false collisions.
/// - Copies 1.x durable data and allowlisted settings without ever moving,
///   modifying, or deleting 1.x files.
/// - Secrets (`secret_plugin_keys`) go ONLY into the native settings, never
///   into web tool settings or diagnostics.
/// - For a tool's backend, records the owner before the first native write.
#[cold]
#[inline(never)]
pub fn execute_af2_transfer(
    config_root: &Path,
    data_root: &Path,
    journal: &mut MigrationJournal,
    intent_id: &str,
    stores: Af2Stores<'_>,
    plugin_schema: Option<&SettingsSchema>,
) -> Result<Af2TransferOutcome, MigrationError> {
    execute_af2_transfer_inner(
        config_root,
        data_root,
        journal,
        intent_id,
        stores,
        plugin_schema,
        #[cfg(test)]
        None,
    )
}

/// Test-only entry point allowing deterministic crash injection at any AF.2
/// substep boundary in [`Af2CrashPoint`].
#[cfg(test)]
pub fn execute_af2_transfer_with_crash_hook(
    config_root: &Path,
    data_root: &Path,
    journal: &mut MigrationJournal,
    intent_id: &str,
    stores: Af2Stores<'_>,
    plugin_schema: Option<&SettingsSchema>,
    crash_at: Option<Af2CrashPoint>,
) -> Result<Af2TransferOutcome, MigrationError> {
    execute_af2_transfer_inner(
        config_root,
        data_root,
        journal,
        intent_id,
        stores,
        plugin_schema,
        crash_at,
    )
}

fn execute_af2_transfer_inner(
    config_root: &Path,
    data_root: &Path,
    journal: &mut MigrationJournal,
    intent_id: &str,
    stores: Af2Stores<'_>,
    plugin_schema: Option<&SettingsSchema>,
    #[cfg(test)] crash_at: Option<Af2CrashPoint>,
) -> Result<Af2TransferOutcome, MigrationError> {
    let index = journal
        .pending_intents
        .iter()
        .position(|intent| intent.intent_id == intent_id)
        .ok_or(MigrationError::IntentNotFound)?;

    if journal.pending_intents[index].kind != IntentKind::Af2CrossKindTransfer {
        return Err(MigrationError::InvalidIntentKind);
    }
    if journal.pending_intents[index].status == IntentStatus::Completed {
        return Ok(Af2TransferOutcome::AlreadyCompleted);
    }
    if let IntentStatus::Collision { path_hint } = &journal.pending_intents[index].status {
        return Ok(Af2TransferOutcome::Collision {
            path_hint: path_hint.clone(),
        });
    }

    let legacy_id = journal.pending_intents[index].legacy_id.clone();
    let official_source = journal.pending_intents[index].official_source.clone();
    let row = af2_row_for(&legacy_id, &official_source).ok_or(MigrationError::UnknownAf2Row)?;

    // Ensure `af2_transfer` progress metadata exists on the intent.
    if journal.pending_intents[index].af2_transfer.is_none() {
        journal.pending_intents[index].af2_transfer = Some(Af2TransferSpec {
            target_plugin: row.target_plugin.map(str::to_owned),
            target_web_tool: row.target_web_tool.map(str::to_owned),
            copy_durable_data: row.copy_durable_data,
            data_copied: false,
            plugin_settings_imported: false,
            web_settings_copied: false,
            prepared: None,
        });
    }
    let progress = journal.pending_intents[index]
        .af2_transfer
        .clone()
        .expect("initialized above");
    let prepare = |journal: &mut MigrationJournal, destination| {
        journal.pending_intents[index]
            .af2_transfer
            .as_mut()
            .unwrap()
            .prepared = Some(destination);
        save_journal(config_root, journal)
    };
    reject_target_symlink(&config_root.join("tools"), "tools")?;
    reject_target_symlink(&config_root.join("tools/settings"), "tools/settings")?;

    // 1. Read optional 1.x tool settings JSON (strictly bounded, fail-closed on corruption).
    let legacy_settings_path = config_root
        .join("tools")
        .join("settings")
        .join(format!("{legacy_id}.json"));
    let legacy_settings: Map<String, Value> = match read_published_bounded(
        &legacy_settings_path,
        MAX_LEGACY_TOOL_SETTINGS_BYTES,
        "tools/settings",
    )? {
        Some(bytes) => {
            serde_json::from_slice(&bytes).map_err(|_| MigrationError::MalformedInput {
                label: "tools/settings",
            })?
        }
        None => Map::new(),
    };

    // 2. Partition strictly allowlisted keys (unlisted keys are never migrated;
    //    secret keys belong exclusively to `plugin_settings_keys`).
    let mut plugin_overrides = Map::new();
    for key in row.plugin_settings_keys {
        if let Some(value) = legacy_settings.get(*key) {
            plugin_overrides.insert((*key).to_owned(), value.clone());
        }
    }
    let mut web_tool_overrides = Map::new();
    for key in row.web_tool_settings_keys {
        if row.secret_plugin_keys.contains(key) {
            continue;
        }
        if let Some(value) = legacy_settings.get(*key) {
            web_tool_overrides.insert((*key).to_owned(), value.clone());
        }
    }

    // 3. Preflight ALL uncommitted destinations for collisions & schema errors
    //    BEFORE mutating any uncommitted destination.
    let src_data_root = data_root.join("tool-data");
    let target = row
        .data_folder()
        .filter(|_| row.copy_durable_data)
        .map(|(parent, name)| DataTarget::new(data_root, parent, name));
    if let Some(target) = &target {
        reject_target_symlink(&src_data_root, "tool-data")?;
        reject_target_symlink(&target.parent, target.label)?;
    }
    let src_data_dir = src_data_root.join(&legacy_id);
    let collide = |journal: &mut MigrationJournal, path_hint| {
        // Nothing will publish a copy that is already staged.
        if let Some(target) = &target {
            target.discard_stage()?;
        }
        record_collision(config_root, journal, index, path_hint)
    };
    let data_prepared = progress.prepared == Some(Af2Write::Data);
    if data_prepared
        && let Some(target) = &target
        && path_exists(&target.stage, target.label)?
        && destination_has_data(&target.folder, target.label)?
    {
        return collide(journal, target.hint());
    }
    let mut files_to_copy = Vec::new();
    if !progress.data_copied
        && !data_prepared
        && let Some(target) = &target
        && path_exists(&src_data_dir, "tool-data")?
    {
        if destination_has_data(&target.folder, target.label)? {
            return collide(journal, target.hint());
        }
        let mut total_bytes = 0u64;
        collect_copy_plan(
            &src_data_dir,
            &src_data_dir,
            &mut files_to_copy,
            &mut total_bytes,
        )?;
    }

    // Whatever is already stored for a tool's backend must be this source's
    // own. Data nobody is recorded for may be anyone's: vosu asks the user.
    let writes_native = data_prepared
        || !files_to_copy.is_empty()
        || (!progress.plugin_settings_imported && !plugin_overrides.is_empty());
    let new_owner = match (row.owned_tool(), &target, row.native_id()) {
        (Some(tool), Some(target), Some(native_id)) if writes_native => {
            let owner = BackendOwner::Catalog {
                source: SourceIdentity::parse(official_source)
                    .map_err(|_| MigrationError::UnknownAf2Row)?
                    .identity,
            };
            if stores.owners.owner(tool)?.as_ref() != Some(&owner) {
                if entry_exists(&target.folder, target.label)? {
                    return collide(journal, target.hint());
                }
                if !stores.settings.existing(native_id)?.is_empty() {
                    return collide(journal, format!("plugins/settings.json:{native_id}"));
                }
            }
            Some((tool, owner))
        }
        _ => None,
    };

    let mut plugin_import_recovered = false;
    if !progress.plugin_settings_imported
        && let Some(plugin_id) = row.native_id()
        && !plugin_overrides.is_empty()
    {
        let existing = stores.settings.existing(plugin_id)?;
        plugin_import_recovered = write_was_published(
            progress.prepared,
            Af2Write::PluginSettings,
            &plugin_overrides,
            &existing,
        );
        if !plugin_import_recovered
            && plugin_overrides
                .keys()
                .any(|key| existing.contains_key(key))
        {
            return collide(journal, format!("plugins/settings.json:{plugin_id}"));
        }
        let schema = plugin_schema.ok_or(MigrationError::PluginSchemaRejected { plugin_id })?;
        if row
            .secret_plugin_keys
            .iter()
            .any(|key| plugin_overrides.contains_key(*key) && !schema.is_password(key))
        {
            return Err(MigrationError::PluginSchemaRejected { plugin_id });
        }
        schema
            .merge(&plugin_overrides)
            .map_err(|_| MigrationError::PluginSchemaRejected { plugin_id })?;
    }

    let mut existing_web_tool_settings = Map::new();
    let mut web_import_recovered = false;
    if !progress.web_settings_copied
        && let Some(web_tool_id) = row.target_web_tool
        && !web_tool_overrides.is_empty()
    {
        let dst_settings_path = config_root
            .join("tools")
            .join("settings")
            .join(format!("{web_tool_id}.json"));
        if let Some(bytes) = read_published_bounded(
            &dst_settings_path,
            MAX_LEGACY_TOOL_SETTINGS_BYTES,
            "tools/settings",
        )? {
            existing_web_tool_settings =
                serde_json::from_slice(&bytes).map_err(|_| MigrationError::MalformedInput {
                    label: "tools/settings",
                })?;
            web_import_recovered = write_was_published(
                progress.prepared,
                Af2Write::WebSettings,
                &web_tool_overrides,
                &existing_web_tool_settings,
            );
            if !web_import_recovered
                && web_tool_overrides
                    .keys()
                    .any(|key| existing_web_tool_settings.contains_key(key))
            {
                return collide(journal, format!("tools/settings/{web_tool_id}.json"));
            }
        }
    }

    // 4. The owner comes before the first native byte: a crash in between leaves
    //    an owner without data, never data without its owner.
    if let Some((tool, owner)) = new_owner {
        stores.owners.record(tool, owner)?;
        #[cfg(test)]
        Af2CrashPoint::AfterOwnerRecorded.reached(crash_at)?;
    }

    // 4a. Substep 1: copy durable data into a same-parent hidden staging dir,
    //     atomically rename it into place, then record `data_copied`.
    let mut copied_data_files = 0usize;
    if !progress.data_copied {
        if let Some(target) = &target {
            if !data_prepared && !files_to_copy.is_empty() {
                stage_data_dir(
                    &src_data_dir,
                    target,
                    &files_to_copy,
                    #[cfg(test)]
                    crash_at,
                )?;
                copied_data_files = files_to_copy.len();
                #[cfg(test)]
                Af2CrashPoint::DataStagedBeforePrepared.reached(crash_at)?;
                prepare(journal, Af2Write::Data)?;
                #[cfg(test)]
                Af2CrashPoint::DataPreparedBeforePublish.reached(crash_at)?;
            }
            if data_prepared || copied_data_files != 0 {
                if path_exists(&target.stage, target.label)? {
                    target.publish()?;
                } else if !path_exists(&target.folder, target.label)? {
                    return Err(MigrationError::ReplacementRecovery);
                }
                #[cfg(test)]
                Af2CrashPoint::DataPublishedBeforeReceipt.reached(crash_at)?;
            }
        }
        if let Some(spec) = journal.pending_intents[index].af2_transfer.as_mut() {
            spec.data_copied = true;
            spec.prepared = None;
        }
        save_journal(config_root, journal)?;

        #[cfg(test)]
        Af2CrashPoint::AfterDataCopied.reached(crash_at)?;
    }

    // 4b. Substep 2: import allowlisted plugin settings, then record `plugin_settings_imported`.
    let mut imported_plugin_keys = Vec::new();
    if !progress.plugin_settings_imported {
        if let Some(plugin_id) = row.native_id()
            && !plugin_overrides.is_empty()
            && !plugin_import_recovered
        {
            let schema = plugin_schema.ok_or(MigrationError::PluginSchemaRejected { plugin_id })?;
            prepare(journal, Af2Write::PluginSettings)?;
            #[cfg(test)]
            Af2CrashPoint::PluginSettingsPreparedBeforePublish.reached(crash_at)?;
            imported_plugin_keys = stores
                .settings
                .import(plugin_id, schema, &plugin_overrides)?;
            #[cfg(test)]
            Af2CrashPoint::PluginSettingsPublishedBeforeReceipt.reached(crash_at)?;
        }
        if let Some(spec) = journal.pending_intents[index].af2_transfer.as_mut() {
            spec.plugin_settings_imported = true;
            spec.prepared = None;
        }
        save_journal(config_root, journal)?;

        #[cfg(test)]
        Af2CrashPoint::AfterPluginSettingsImported.reached(crash_at)?;
    }

    // 4c. Substep 3: copy allowlisted web-tool presentation settings, then record `web_settings_copied`.
    let mut imported_web_tool_keys = Vec::new();
    if !progress.web_settings_copied {
        if let Some(web_tool_id) = row.target_web_tool
            && !web_tool_overrides.is_empty()
            && !web_import_recovered
        {
            let dst_settings_path = config_root
                .join("tools")
                .join("settings")
                .join(format!("{web_tool_id}.json"));
            for (key, value) in &web_tool_overrides {
                existing_web_tool_settings.insert(key.clone(), value.clone());
                imported_web_tool_keys.push(key.clone());
            }
            imported_web_tool_keys.sort();
            let mut bytes =
                serde_json::to_vec_pretty(&existing_web_tool_settings).map_err(|_| {
                    MigrationError::MalformedInput {
                        label: "tools/settings",
                    }
                })?;
            bytes.push(b'\n');
            prepare(journal, Af2Write::WebSettings)?;
            #[cfg(test)]
            Af2CrashPoint::WebSettingsPreparedBeforePublish.reached(crash_at)?;
            atomic_publish_bytes(&dst_settings_path, &bytes, "tools/settings")?;
            #[cfg(test)]
            Af2CrashPoint::WebSettingsPublishedBeforeReceipt.reached(crash_at)?;
        }
        if let Some(spec) = journal.pending_intents[index].af2_transfer.as_mut() {
            spec.web_settings_copied = true;
            spec.prepared = None;
        }
        save_journal(config_root, journal)?;

        #[cfg(test)]
        Af2CrashPoint::AfterWebSettingsCopied.reached(crash_at)?;
    }

    // 5. All substeps are durable; mark intent Completed.
    journal.pending_intents[index].status = IntentStatus::Completed;
    save_journal(config_root, journal)?;

    Ok(Af2TransferOutcome::Completed {
        copied_data_files,
        imported_plugin_keys,
        imported_web_tool_keys,
    })
}

fn record_collision(
    config_root: &Path,
    journal: &mut MigrationJournal,
    index: usize,
    path_hint: String,
) -> Result<Af2TransferOutcome, MigrationError> {
    journal.pending_intents[index].status = IntentStatus::Collision {
        path_hint: path_hint.clone(),
    };
    save_journal(config_root, journal)?;
    Ok(Af2TransferOutcome::Collision { path_hint })
}

fn write_was_published(
    prepared: Option<Af2Write>,
    destination: Af2Write,
    requested: &Map<String, Value>,
    existing: &Map<String, Value>,
) -> bool {
    prepared == Some(destination)
        && requested
            .iter()
            .all(|(key, value)| existing.get(key) == Some(value))
}

/// The native half's data folder and the hidden sibling it is staged in.
struct DataTarget {
    label: &'static str,
    parent: PathBuf,
    folder: PathBuf,
    stage: PathBuf,
}

impl DataTarget {
    fn new(data_root: &Path, label: &'static str, name: &str) -> Self {
        let parent = data_root.join(label);
        Self {
            label,
            folder: parent.join(name),
            stage: parent.join(format!(".af2-stage-{name}")),
            parent,
        }
    }

    fn hint(&self) -> String {
        let name = self.folder.file_name().unwrap_or_default();
        format!("{}/{}", self.label, name.to_string_lossy())
    }

    fn error(&self, error: &io::Error) -> MigrationError {
        MigrationError::Io {
            label: self.label,
            kind: error.kind(),
        }
    }

    fn discard_stage(&self) -> Result<(), MigrationError> {
        match fs::remove_dir_all(&self.stage) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(self.error(&error)),
            _ => Ok(()),
        }
    }

    fn publish(&self) -> Result<(), MigrationError> {
        // If an empty destination directory already existed (confirmed empty in preflight),
        // remove it before renaming so Windows and Unix directory rename behave identically.
        if entry_exists(&self.folder, self.label)? {
            fs::remove_dir(&self.folder).map_err(|error| self.error(&error))?;
        }
        vosu_net::streaming::rename_directory_no_replace(&self.stage, &self.folder)
            .map_err(|error| self.error(&error))?;
        sync_parent_dir(&self.parent, self.label)
    }
}

/// Copies `files` into a fresh staging folder, or leaves none behind: a full
/// disk must not stay full because of a copy nobody can use.
fn stage_data_dir(
    source: &Path,
    target: &DataTarget,
    files: &[PathBuf],
    #[cfg(test)] crash_at: Option<Af2CrashPoint>,
) -> Result<(), MigrationError> {
    target.discard_stage()?;
    for relative in files {
        if let Err(error) = copy_file(&source.join(relative), &target.stage.join(relative), target)
        {
            let _ = target.discard_stage();
            return Err(error);
        }
        #[cfg(test)]
        Af2CrashPoint::AfterFirstFileStaged.reached(crash_at)?;
    }
    sync_parent_dir(&target.parent, target.label)
}

fn copy_file(from: &Path, to: &Path, target: &DataTarget) -> Result<(), MigrationError> {
    let read = |error: io::Error| MigrationError::Io {
        label: "tool-data",
        kind: error.kind(),
    };
    let write = |error: io::Error| target.error(&error);
    reject_target_symlink(from, "tool-data")?;
    let mut source = fs::File::open(from).map_err(read)?;
    let folder = to.parent().ok_or(MigrationError::ReplacementRecovery)?;
    fs::create_dir_all(folder).map_err(write)?;
    let mut copy = tempfile::NamedTempFile::new_in(folder).map_err(write)?;
    io::copy(&mut source, copy.as_file_mut()).map_err(write)?;
    copy.as_file().sync_all().map_err(write)?;
    copy.persist_noclobber(to)
        .map_err(|error| write(error.error))?;
    sync_parent_dir(folder, target.label)
}

/// Whether anything is there, even an empty folder or a link.
fn entry_exists(path: &Path, label: &'static str) -> Result<bool, MigrationError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(MigrationError::Io {
            label,
            kind: error.kind(),
        }),
    }
}

fn path_exists(path: &Path, label: &'static str) -> Result<bool, MigrationError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(MigrationError::SymlinkTarget { label }),
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(MigrationError::Io {
            label,
            kind: error.kind(),
        }),
    }
}

fn destination_has_data(dir: &Path, label: &'static str) -> Result<bool, MigrationError> {
    match fs::symlink_metadata(dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(MigrationError::Io {
            label,
            kind: error.kind(),
        }),
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => Ok(true),
        Ok(_) => {
            let mut entries = fs::read_dir(dir).map_err(|error| MigrationError::Io {
                label,
                kind: error.kind(),
            })?;
            Ok(entries
                .next()
                .transpose()
                .map_err(|error| MigrationError::Io {
                    label,
                    kind: error.kind(),
                })?
                .is_some())
        }
    }
}

fn collect_copy_plan(
    root: &Path,
    current: &Path,
    out: &mut Vec<PathBuf>,
    total_bytes: &mut u64,
) -> Result<(), MigrationError> {
    let mut entries: Vec<_> = fs::read_dir(current)
        .map_err(|error| MigrationError::Io {
            label: "tool-data",
            kind: error.kind(),
        })?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| MigrationError::Io {
            label: "tool-data",
            kind: error.kind(),
        })?;
    entries.sort_by_key(|entry| entry.file_name());

    for entry in entries {
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|error| MigrationError::Io {
            label: "tool-data",
            kind: error.kind(),
        })?;
        if meta.file_type().is_symlink() {
            return Err(MigrationError::SymlinkTarget { label: "tool-data" });
        }
        if meta.is_dir() {
            collect_copy_plan(root, &path, out, total_bytes)?;
        } else if meta.is_file() {
            if out.len() >= MAX_AF2_COPY_FILES {
                return Err(MigrationError::InputOversized {
                    label: "tool-data",
                    max_bytes: MAX_AF2_COPY_BYTES,
                });
            }
            *total_bytes = total_bytes.saturating_add(meta.len());
            if *total_bytes > MAX_AF2_COPY_BYTES {
                return Err(MigrationError::InputOversized {
                    label: "tool-data",
                    max_bytes: MAX_AF2_COPY_BYTES,
                });
            }
            let relative = path
                .strip_prefix(root)
                .map_err(|_| MigrationError::MalformedInput { label: "tool-data" })?
                .to_path_buf();
            out.push(relative);
        }
    }
    Ok(())
}

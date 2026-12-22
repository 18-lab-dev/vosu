//! Core's tool registry (A7.1/A7.2): discovery of `kind = "tool"` packages,
//! per-tool enabled/trust/settings state, legacy detection, launch codes,
//! launch sessions and action authority, and the `ToolHostView` pushed to the
//! bundled `vosu.toolhost`. A tool's page is static files; its optional native
//! backend (ADR 0029) runs in a plugin host process, see `backends`. 1.x
//! `tool.toml` packages are listed as `needs-2.0-update`, never parsed,
//! executed or served, and their files stay untouched for M8.
pub mod action_authority;
#[cfg(test)]
#[path = "tests/action_authority.rs"]
mod action_authority_tests;
pub mod backend_owner;
mod backends;
pub use backends::{BackendParts, Migrating, PendingTransfer};
pub mod capabilities;
mod catalog;
mod lease;
mod manage;
mod manifest;
pub(crate) use manifest::format_manifest_error;
mod imports;
pub(crate) use imports::ClearedImport;
mod replaces;
mod settings;
#[cfg(test)]
mod tests;
pub(crate) mod vanished;
mod view;

use crate::catalog::install::InstalledStore;
use crate::catalog::resolver::{DependencyIndex, DependencySource};
use crate::identity::ToolPackageIdentity;
use crate::plugin::approval::Sha256Digest;
use manifest::ToolPackage;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq as _;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use vosu_plugin_api::manifest::PackageKind;

pub use catalog::is_source_trusted;
pub(crate) use replaces::{
    finish_legacy_replacement, recover_legacy_before_migration, retire_legacy_tool,
    validate_legacy_replacement,
};
pub use view::ToolHostViews;

#[cfg(test)]
const FIXTURE_VERSION: &str = "2.0.0-alpha.1";

/// Legacy-package diagnosis (`ToolView.status_detail`, A7.2).
const NEEDS_UPDATE: &str = "needs-2.0-update";
const FIXTURE_NOT_SELECTED: &str = "official fixture source is not selected";

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
struct Saved {
    enabled: Option<bool>,
    trusted: bool,
    #[serde(default)]
    official: bool,
    #[serde(default)]
    catalog_source: Option<String>,
    /// A 1.x service preference; never read, preserved for M8's migration.
    #[serde(default)]
    autostart: Option<bool>,
    /// Catalog-authorized prior identities, retained for 1.x replacement recovery.
    #[serde(default)]
    replaces: Vec<String>,
    /// The token of the tools folder a trusted tool was last seen in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folder: Option<String>,
}

struct Entry {
    id: String,
    /// What sessions and a private backend of this exact discovery share.
    identity: ToolPackageIdentity,
    root: PathBuf,
    source: &'static str,
    /// Who vouches for these files; `None` for every local package.
    catalog: Option<catalog::CatalogOrigin>,
    inactive_fixture: bool,
    /// The validated v2 package; `None` for legacy and unreadable packages.
    manifest: Option<ToolPackage>,
    /// A 1.x `tool.toml`-only package (`needs-2.0-update`).
    legacy: bool,
    /// Why discovery refused the package (`status: "invalid"`).
    error: Option<String>,
    settings: Option<settings::Schema>,
    /// What a review of this package was about; `None` without a manifest.
    manifest_sha256: Option<Sha256Digest>,
    fingerprint: Vec<u8>,
    package: lease::PackageRoot,
    /// Leaf cache of the `(tool_topology_gen, provider_topology_gen)` at which
    /// `manifest.validate_context` last succeeded for this immutable entry.
    validated_context: Mutex<Option<(u64, u64)>>,
}

impl Entry {
    pub(super) fn context_validated_at(&self, tool_gen: u64, provider_gen: u64) -> bool {
        *self.validated_context.lock() == Some((tool_gen, provider_gen))
    }

    pub(super) fn record_context_validated(&self, tool_gen: u64, provider_gen: u64) {
        *self.validated_context.lock() = Some((tool_gen, provider_gen));
    }
}

struct Code {
    tool: String,
    expires: Instant,
}

pub struct ToolRegistry {
    entries: Mutex<BTreeMap<String, Arc<Entry>>>,
    saved: Mutex<BTreeMap<String, Saved>>,
    codes: Mutex<HashMap<String, Code>>,
    sessions: Mutex<HashMap<String, action_authority::LaunchSession>>,
    action_providers: Mutex<action_authority::Providers>,
    /// Monotonic generation bumped under `entries` on rescan replacement and
    /// under `action_providers` when providers are swapped.
    topology_generation: AtomicU64,
    jobs: Mutex<Option<crate::actions::JobRegistry>>,
    config: PathBuf,
    data: PathBuf,
    cache: PathBuf,
    roots: Vec<(PathBuf, &'static str)>,
    catalog: Option<Arc<InstalledStore>>,
    overlay_url: String,
    dashboard_url: Option<String>,
    version: semver::Version,
    origins: Mutex<Option<Arc<crate::server::origins::Origins>>>,
    view: view::Publisher,
    /// Serializes discovery and every `state.json`/settings write.
    gate: tokio::sync::Mutex<()>,
    stopping: AtomicBool,
    cancel: CancellationToken,
    watcher: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// `ToolView.update_available` for a catalog-installed tool (M7 D1);
    /// unset (no update) until the catalog composition attaches it.
    updates: std::sync::OnceLock<UpdateSource>,
    dependencies: std::sync::OnceLock<DependencySource>,
    owners: backend_owner::BackendOwnerStore,
    missing: Mutex<vanished::Missing>,
    folder_token: Mutex<Option<String>>,
    /// Runs tools' native backends; unset until composition attaches it.
    backends: std::sync::OnceLock<backends::Backends>,
    /// Catalog source trust check, used to treat tools installed from a
    /// source the user already marked `trusted: true` as trusted automatically.
    trusted_sources: std::sync::OnceLock<TrustedSourceCheck>,
    /// System file manager opener for `POST /api/tools/open-root`.
    opener: Mutex<Arc<dyn crate::server::overlay_folders::FolderOpener>>,
    /// On in a `local-official-builds` build whose startup switch is on: an
    /// import may replace a tool installed from an official catalog source.
    local_official: AtomicBool,
}

/// Whether a newer installable version of the installed tool `id` is
/// listed by its own catalog source.
pub type UpdateSource = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Whether a catalog source identity is currently marked `trusted: true` in
/// the catalog source settings store.
pub type TrustedSourceCheck =
    Arc<dyn Fn(&crate::catalog::sources::SourceIdentity) -> bool + Send + Sync>;

pub fn secret() -> io::Result<String> {
    use std::fmt::Write as _;
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    let mut result = String::with_capacity(64);
    for byte in bytes {
        write!(result, "{byte:02x}").unwrap();
    }
    Ok(result)
}
fn equal(a: &str, b: &str) -> bool {
    bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}
/// Publishes via tempfile `persist` (`MoveFileExW` on Windows), not the
/// cross-directory `vosu_sys::platform::atomic_replace`: readers of files
/// this writes (tool settings, `state.json`, catalog sources,
/// `overlay-catalog-state.json`) are out of scope for
/// `vosu_sys::platform::read_published`'s measured guarantee; see its doc
/// comment's exclusion list.
fn atomic_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    fs::create_dir_all(path.parent().unwrap())?;
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    serde_json::to_writer_pretty(&mut temp, value)?;
    temp.write_all(b"\n")?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
    #[cfg(unix)]
    fs::File::open(path.parent().unwrap())?.sync_all()?;
    Ok(())
}
/// `--tool <dir>`: development packages, each loading only its `manifest.toml`.
pub fn development_roots(args: &[std::ffi::OsString]) -> io::Result<Vec<PathBuf>> {
    let mut result = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--tool" {
            result
                .push(PathBuf::from(iter.next().ok_or_else(|| {
                    io::Error::other("--tool requires a directory")
                })?));
        } else if let Some(value) = arg.to_str().and_then(|v| v.strip_prefix("--tool=")) {
            if value.is_empty() {
                return Err(io::Error::other("--tool requires a directory"));
            }
            result.push(value.into());
        }
    }
    result.into_iter().map(std::path::absolute).collect()
}
/// Tool roots ahead of the user root, in precedence order.
#[derive(Default)]
pub struct ExtraRoots {
    pub dev: Vec<PathBuf>,
    /// The recovered catalog store owning this registry's user root, if any.
    pub catalog: Option<Arc<InstalledStore>>,
}

/// What discovery found in one candidate directory.
struct Found {
    id: String,
    manifest: Option<ToolPackage>,
    legacy: bool,
    error: Option<String>,
    settings: Option<settings::Schema>,
    /// The manifest's own text comes first, `manifest_len` bytes of it.
    fingerprint: Vec<u8>,
    manifest_len: usize,
}

fn inspect(path: &Path, version: &semver::Version) -> Found {
    let fallback_id = || {
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    };
    let text = match fs::read_to_string(path.join("manifest.toml")) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // Legacy detection never parses `tool.toml`.
            let legacy = path.join("tool.toml").is_file();
            let looks_like_web = !legacy && path.join("index.html").is_file();
            let err = if legacy {
                None
            } else if looks_like_web {
                Some(
                    "Missing manifest.toml (add a manifest.toml for a web tool, or place overlays in the Overlays folder)"
                        .into(),
                )
            } else {
                Some("manifest.toml: not found".into())
            };
            return Found {
                id: fallback_id(),
                manifest: None,
                legacy,
                error: err,
                settings: None,
                fingerprint: if legacy {
                    b"legacy".to_vec()
                } else if looks_like_web {
                    b"missing-manifest-html".to_vec()
                } else {
                    Vec::new()
                },
                manifest_len: 0,
            };
        }
        Err(error) => {
            return Found {
                id: fallback_id(),
                manifest: None,
                legacy: false,
                error: Some(format!("manifest.toml: {error}")),
                settings: None,
                fingerprint: Vec::new(),
                manifest_len: 0,
            };
        }
    };
    let parsed = ToolPackage::parse(&text, version);
    let mut error = parsed.as_ref().err().cloned();
    let schema_bytes = match fs::read(path.join("settings.json")) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => {
            if error.is_none() {
                error = Some(format!("settings.json: {e}"));
            }
            None
        }
    };
    let settings = schema_bytes
        .as_deref()
        .and_then(|bytes| match settings::Schema::parse(bytes) {
            Ok(schema) => Some(schema),
            Err(e) => {
                if error.is_none() {
                    error = Some(format!("settings.json: {e}"));
                }
                None
            }
        });
    let mut fingerprint = text.into_bytes();
    let manifest_len = fingerprint.len();
    fingerprint.extend_from_slice(schema_bytes.as_deref().unwrap_or_default());
    if let Some(error) = &error {
        fingerprint.extend_from_slice(error.as_bytes());
    }
    Found {
        id: parsed
            .as_ref()
            .map_or_else(|_| fallback_id(), |m| m.tool.shared.id.clone()),
        manifest: parsed.ok(),
        legacy: false,
        error,
        settings,
        fingerprint,
        manifest_len,
    }
}

impl ToolRegistry {
    pub async fn new(
        config: PathBuf,
        data: PathBuf,
        cache: PathBuf,
        extra: ExtraRoots,
        overlay_url: String,
        dashboard_url: Option<String>,
        version: semver::Version,
    ) -> io::Result<Arc<Self>> {
        let ExtraRoots { dev, catalog } = extra;
        let user = data.clone();
        let catalog = catalog.filter(|store| store.layout().tools == user);
        fs::create_dir_all(&user)?;
        let mut roots = dev.into_iter().map(|p| (p, "dev")).collect::<Vec<_>>();
        roots.push((user, "user"));
        let mut saved: BTreeMap<String, Saved> = match fs::read(config.join("state.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e),
        };
        let mut migrated = false;
        for state in saved.values_mut() {
            if let Some(source) = state
                .catalog_source
                .as_deref()
                .and_then(catalog::migrated_source)
            {
                // Renaming the same catalog must preserve explicit user approval.
                let trusted = state.trusted;
                catalog::record_source(state, source);
                state.trusted |= trusted;
                migrated = true;
            }
        }
        if migrated {
            atomic_json(&config.join("state.json"), &saved)?;
        }
        let owners = backend_owner::BackendOwnerStore::open(&config);
        let registry = Arc::new(Self {
            owners,
            missing: Mutex::default(),
            folder_token: Mutex::default(),
            backends: std::sync::OnceLock::new(),
            entries: Mutex::new(BTreeMap::new()),
            saved: Mutex::new(saved),
            codes: Mutex::new(HashMap::new()),
            sessions: Mutex::new(HashMap::new()),
            action_providers: Mutex::new(action_authority::Providers::default()),
            topology_generation: AtomicU64::new(1),
            jobs: Mutex::new(None),
            config,
            data,
            cache,
            roots,
            catalog,
            view: view::Publisher::new(dashboard_url.clone()),
            overlay_url,
            dashboard_url,
            version,
            origins: Mutex::new(None),
            gate: tokio::sync::Mutex::new(()),
            stopping: AtomicBool::new(false),
            cancel: CancellationToken::new(),
            watcher: Mutex::new(None),
            updates: std::sync::OnceLock::new(),
            dependencies: std::sync::OnceLock::new(),
            trusted_sources: std::sync::OnceLock::new(),
            opener: Mutex::new(Arc::new(crate::server::overlay_folders::SystemOpener)),
            local_official: AtomicBool::new(false),
        });
        registry.recover_replacement().map_err(io::Error::other)?;
        registry.rescan().await;
        Ok(registry)
    }
    /// Replaces the file manager opener used by `POST /api/tools/open-root` (tests).
    pub fn set_opener(&self, opener: Arc<dyn crate::server::overlay_folders::FolderOpener>) {
        *self.opener.lock() = opener;
    }
    /// Attaches core's catalog update source once (M7 D1); a second call
    /// keeps the first source.
    pub fn set_update_source(&self, source: UpdateSource) {
        let _ = self.updates.set(source);
    }
    /// Attaches core's catalog source trust check so tools installed from a
    /// source the user already marked `trusted: true` are trusted automatically.
    pub fn set_trusted_source_check(&self, check: TrustedSourceCheck) {
        if self.trusted_sources.set(check).is_ok() {
            self.publish();
        }
    }
    pub(crate) fn migration_guard(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.gate.blocking_lock()
    }
    /// Whether the catalog vouches for `entry`'s page: its source is trusted,
    /// or the user approved its native backend, which trusts the whole tool.
    /// Never for a local package, even beside a record of the same id.
    fn vouched_by_catalog(&self, entry: &Entry) -> bool {
        let (Some(origin), Some(catalog)) = (&entry.catalog, &self.catalog) else {
            return false;
        };
        catalog
            .map_record(PackageKind::Tool, &entry.id, |record| {
                catalog::catalog_origin(record).as_ref() == Some(origin)
                    && record.matches_fixture_source()
                    && record.backend.as_ref().is_some_and(|b| b.is_approved())
            })
            .unwrap_or(false)
            || self.source_is_trusted(entry)
    }
    fn source_is_trusted(&self, entry: &Entry) -> bool {
        let (Some(origin), Some(check)) = (&entry.catalog, self.trusted_sources.get()) else {
            return false;
        };
        origin.fixture == origin.source.is_official_fixture() && check(&origin.source)
    }
    /// Who owns the data and settings of tools' backends.
    pub fn backend_owners(&self) -> &backend_owner::BackendOwnerStore {
        &self.owners
    }
    fn update_available(&self, id: &str) -> bool {
        self.updates.get().is_some_and(|source| source(id))
    }
    pub fn activate(self: &Arc<Self>, origins: Option<Arc<crate::server::origins::Origins>>) {
        *self.origins.lock() = origins;
        self.publish();
        let mut watcher = self.watcher.lock();
        if watcher.is_none() {
            let owner = self.clone();
            *watcher = Some(tokio::spawn(async move {
                owner.watch().await;
            }));
        }
    }
    fn overlay_url(&self) -> String {
        self.origins
            .lock()
            .as_ref()
            .map_or_else(|| self.overlay_url.clone(), |origins| origins.overlay())
    }
    /// The bridge's `dashboardUrl`: `None` while the dashboard is off (A7.3),
    /// since nothing serves its origin.
    fn dashboard_url(&self) -> Option<String> {
        match self.origins.lock().as_ref() {
            Some(origins) => origins.dashboard_enabled().then(|| origins.dashboard()),
            None => self.dashboard_url.clone(),
        }
    }
    fn enabled(&self, entry: &Entry) -> bool {
        !entry.legacy
            && self
                .saved
                .lock()
                .get(&entry.id)
                .and_then(|s| s.enabled)
                .unwrap_or(true)
    }
    fn trusted(&self, entry: &Entry) -> bool {
        !entry.inactive_fixture
            && (entry.source != "user"
                || self.saved.lock().get(&entry.id).is_some_and(|s| s.trusted)
                || self.vouched_by_catalog(entry))
    }
    fn enabled_and_trusted(&self, entry: &Entry) -> bool {
        if entry.legacy || entry.inactive_fixture {
            return false;
        }
        let (enabled, locally_trusted) = {
            let saved = self.saved.lock();
            let state = saved.get(&entry.id);
            (
                state.and_then(|s| s.enabled).unwrap_or(true),
                state.is_some_and(|s| s.trusted),
            )
        };
        let trusted = entry.source != "user" || locally_trusted || self.vouched_by_catalog(entry);
        enabled && trusted
    }
    fn entry(&self, id: &str) -> Result<Arc<Entry>, String> {
        self.entries
            .lock()
            .get(id)
            .cloned()
            .ok_or_else(|| "unknown tool".into())
    }
    fn tool_settings(&self, id: &str) -> PathBuf {
        self.config.join("settings").join(format!("{id}.json"))
    }
    /// Effective values (defaults plus stored); empty without a schema.
    fn settings(
        &self,
        entry: &Entry,
    ) -> Result<serde_json::Map<String, serde_json::Value>, String> {
        let stored = match fs::read(self.tool_settings(&entry.id)) {
            Ok(bytes) => Some(serde_json::from_slice(&bytes).map_err(|e| e.to_string())?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.to_string()),
        };
        Ok(entry
            .settings
            .as_ref()
            .map(|schema| schema.effective(stored))
            .unwrap_or_default())
    }
    /// `(status, status_detail)` of the 2.0 `ToolView`.
    fn status(&self, entry: &Entry) -> (&'static str, Option<String>) {
        if entry.legacy {
            return ("disabled", Some(NEEDS_UPDATE.into()));
        }
        if let Some(error) = &entry.error {
            return ("invalid", Some(error.clone()));
        }
        if entry.inactive_fixture {
            return ("untrusted", Some(FIXTURE_NOT_SELECTED.into()));
        }
        if !self.trusted(entry) {
            return ("untrusted", None);
        }
        if !self.enabled(entry) {
            return ("disabled", None);
        }
        if let Some(reason) = self.blocked_capabilities(entry) {
            return ("blocked", Some(reason));
        }
        if let Some(reason) = self.blocked_backend(entry) {
            return ("blocked", Some(reason));
        }
        ("running", None)
    }
    /// Launchable and servable: enabled, trusted, non-legacy, resolvable.
    fn servable(&self, entry: &Entry) -> bool {
        entry.package.is_live() && entry.manifest.is_some() && self.status(entry).0 == "running"
    }

    /// Ends every launch session and pending code matching `revoked`, and
    /// requests advisory cancellation of the jobs those sessions created.
    fn invalidate(&self, revoked: impl Fn(&str, &action_authority::LaunchSession) -> bool) {
        let owners: Vec<_> = {
            let mut sessions = self.sessions.lock();
            let mut owners = Vec::new();
            sessions.retain(|_, session| {
                let keep = !revoked(&session.tool, session);
                if !keep {
                    owners.push(session.owner());
                }
                keep
            });
            owners
        };
        let jobs = self.jobs.lock().clone();
        if let Some(jobs) = jobs {
            for owner in &owners {
                jobs.cancel_owner(owner);
            }
        }
    }
    fn invalidate_tool(&self, id: &str) {
        self.codes.lock().retain(|_, code| code.tool != id);
        self.invalidate(|tool, _| tool == id);
    }

    pub async fn shutdown(&self) {
        self.stopping.store(true, Ordering::Release);
        self.cancel.cancel();
        let watcher = self.watcher.lock().take();
        if let Some(task) = watcher {
            let _ = task.await;
        }
        self.codes.lock().clear();
        self.invalidate(|_, _| true);
    }
    /// Catalog v2 installation's web-package handoff (M6b I0/K0): v2 tools
    /// commit into this registry's user root and are presented after this
    /// rescan.
    pub async fn rescan_installed(self: &Arc<Self>) {
        self.rescan().await;
        self.settle_backends().await;
    }
    /// U0 removal (M6b H0): end the tool's launch sessions and codes before
    /// its package directory moves.
    pub async fn revoke_installed(&self, id: &str) {
        self.invalidate_tool(id);
        if let Some(entry) = self.entries.lock().get(id) {
            entry.package.revoke();
        }
        self.publish();
    }
    /// What [`Self::remove_installed_data`] deletes.
    pub(crate) fn installed_data_paths(&self, id: &str) -> [PathBuf; 2] {
        [self.tool_data(id), self.cache.join(id)]
    }
    /// U0 removal of a removed tool's durable data (user choice only). The
    /// owner stays recorded while the backend's settings are still there.
    pub async fn remove_installed_data(&self, id: &str) -> io::Result<()> {
        if !crate::server::ids::valid_id(id) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if self.developed(id) {
            return Err(io::ErrorKind::ResourceBusy.into());
        }
        let paths = self.installed_data_paths(id);
        tokio::task::spawn_blocking(move || {
            for path in paths {
                match fs::remove_dir_all(&path) {
                    Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                    _ => {}
                }
            }
            Ok(())
        })
        .await
        .map_err(io::Error::other)??;
        self.forget_empty_owner(id)
    }
    /// The removed tool's page settings, if it has any.
    pub(crate) fn installed_settings_file(&self, id: &str) -> Option<PathBuf> {
        let path = self.tool_settings(id);
        (crate::server::ids::valid_id(id) && path.is_file()).then_some(path)
    }
    /// U0 removal of a removed tool's saved settings, the page's and the
    /// backend's (user choice only).
    pub async fn remove_installed_settings(&self, id: &str) -> io::Result<()> {
        let _gate = self.gate.lock().await;
        if self.developed(id) {
            return Err(io::ErrorKind::ResourceBusy.into());
        }
        if let Some(path) = self.installed_settings_file(id) {
            tokio::fs::remove_file(path).await?;
        }
        self.remove_backend_settings(id)?;
        self.forget_empty_owner(id)
    }
    async fn rescan(self: &Arc<Self>) {
        let _gate = self.gate.lock().await;
        if let Err(error) = self.recover_replacement() {
            tracing::error!(%error, "tool discovery paused until replacement recovery succeeds");
            return;
        }
        struct Scanned {
            path: PathBuf,
            candidate: Found,
            source: &'static str,
            catalog: Option<catalog::CatalogOrigin>,
            inactive_fixture: bool,
            dir_matches_id: bool,
        }
        let mut found = BTreeMap::<String, Arc<Entry>>::new();
        for (root, root_source) in &self.roots {
            let paths = if *root_source == "dev" {
                vec![root.clone()]
            } else {
                let mut dirs: Vec<PathBuf> = fs::read_dir(root)
                    .into_iter()
                    .flatten()
                    .filter_map(Result::ok)
                    .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                    // Installer transaction directories (`.stage-*`, catalog
                    // `.vosu-backup-*`, legacy `.extract-*`) are never tools;
                    // a hidden name is never a valid tool id either.
                    .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
                    .map(|e| e.path())
                    .collect();
                dirs.sort();
                dirs
            };
            let mut scanned = Vec::with_capacity(paths.len());
            for path in paths {
                let mut candidate = inspect(&path, &self.version);
                // A user-root directory with neither manifest nor index.html is not a tool.
                if *root_source != "dev"
                    && candidate.manifest.is_none()
                    && !candidate.legacy
                    && candidate.error.as_deref() == Some("manifest.toml: not found")
                {
                    continue;
                }
                let id = candidate.id.clone();
                let dir_matches_id =
                    *root_source == "dev" || path.file_name().and_then(|v| v.to_str()) == Some(&id);
                let catalog_has_id = *root_source == "user"
                    && self.catalog.as_ref().is_some_and(|store| {
                        store
                            .map_record(PackageKind::Tool, &id, |_| true)
                            .unwrap_or(false)
                    });
                let recorded = self
                    .catalog
                    .as_ref()
                    .filter(|_| *root_source == "user" && dir_matches_id)
                    .and_then(|store| {
                        store.map_record(PackageKind::Tool, &id, |record| {
                            (
                                catalog::installed_source(record),
                                catalog::catalog_origin(record),
                            )
                        })
                    });
                let ((source, inactive_fixture), origin) = match recorded {
                    Some(recorded) => recorded,
                    None if *root_source == "user"
                        && dir_matches_id
                        && self.saved.lock().get(&id).is_some_and(|s| s.official) =>
                    {
                        (("official", false), None)
                    }
                    None => ((*root_source, false), None),
                };
                if catalog_has_id && !dir_matches_id && candidate.error.is_none() {
                    candidate.error = Some("directory name must equal manifest id".into());
                }
                scanned.push(Scanned {
                    path,
                    candidate,
                    source,
                    catalog: origin,
                    inactive_fixture,
                    dir_matches_id,
                });
            }
            // Prefer valid entries and canonical (`dir_name == manifest.id`)
            // folders so a drop-in folder sorting earlier alphabetically can
            // never shadow a catalog-managed or canonical tool of the same id.
            scanned.sort_by(|a, b| {
                (a.candidate.error.is_some(), !a.dir_matches_id, &a.path).cmp(&(
                    b.candidate.error.is_some(),
                    !b.dir_matches_id,
                    &b.path,
                ))
            });
            for Scanned {
                path,
                mut candidate,
                source,
                catalog,
                inactive_fixture,
                ..
            } in scanned
            {
                let id = candidate.id.clone();
                let mut key = id.clone();
                if let Some(prior) = found.get(&id) {
                    if prior.source == "dev" && source != "dev" {
                        continue;
                    }
                    if matches!(prior.source, "official" | "official-fixture") && source == "user" {
                        candidate.error = Some(format!("user tool duplicates official id {id}"));
                        key = format!("{id}:duplicate-user");
                    } else {
                        candidate.error = Some(format!("duplicate tool id {id}"));
                        key = format!("{id}:duplicate-{}", found.len());
                    }
                }
                if let Some(error) = &candidate.error {
                    candidate.fingerprint.extend_from_slice(error.as_bytes());
                }
                let old = self.entries.lock().get(&key).cloned();
                if let Some(old) = old
                    && old.root == path
                    && old.source == source
                    && old.catalog == catalog
                    && old.inactive_fixture == inactive_fixture
                    && old.fingerprint == candidate.fingerprint
                    // A revoked (uninstalling) package is rediscovered fresh.
                    && old.package.is_live()
                {
                    found.insert(key, old);
                    continue;
                }
                found.insert(
                    key,
                    Arc::new(Entry {
                        identity: ToolPackageIdentity::new(&id),
                        id,
                        package: lease::PackageRoot::new(path.clone()),
                        root: path,
                        source,
                        catalog,
                        inactive_fixture,
                        manifest_sha256: candidate.manifest.is_some().then(|| {
                            let text = &candidate.fingerprint[..candidate.manifest_len];
                            Sha256Digest(Sha256::digest(text).into())
                        }),
                        manifest: candidate.manifest,
                        legacy: candidate.legacy,
                        error: candidate.error,
                        settings: candidate.settings,
                        fingerprint: candidate.fingerprint,
                        validated_context: Mutex::new(None),
                    }),
                );
            }
        }
        let (replaced, current): (Vec<Arc<Entry>>, Vec<Arc<Entry>>) = {
            let mut entries = self.entries.lock();
            let replaced = entries
                .values()
                .filter(|entry| !found.values().any(|e| Arc::ptr_eq(e, entry)))
                .cloned()
                .collect();
            let current = found.values().cloned().collect();
            *entries = found;
            self.topology_generation.fetch_add(1, Ordering::AcqRel);
            (replaced, current)
        };
        for entry in &replaced {
            // A replaced or removed package's sessions, codes and lease die
            // with it; a later launch never inherits them.
            entry.package.revoke();
            self.codes.lock().retain(|_, code| code.tool != entry.id);
            self.invalidate(|_, session| session.is(entry));
        }
        for entry in &current {
            // Trust or enable state can change outside this entry's on-disk
            // fingerprint (for example revoking trust on its catalog source).
            if entry.error.is_none() && !self.enabled_and_trusted(entry) {
                self.invalidate_tool(&entry.id);
            }
        }
        self.forget_vanished(Instant::now());
        drop(_gate);
        self.publish();
    }
    async fn watch(self: Arc<Self>) {
        use notify::Watcher as _;
        let changed = Arc::new(Notify::new());
        let flag = changed.clone();
        let mut watcher = notify::recommended_watcher(move |_: notify::Result<notify::Event>| {
            flag.notify_one();
        })
        .ok();
        if let Some(watcher) = &mut watcher {
            for (root, _) in &self.roots {
                let _ = watcher.watch(root, notify::RecursiveMode::Recursive);
            }
        }
        let mut ticks = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                () = self.cancel.cancelled() => break,
                _ = ticks.tick() => {},
                () = changed.notified() => {
                    tokio::select! {
                        () = self.cancel.cancelled() => break,
                        () = tokio::time::sleep(Duration::from_millis(100)) => {},
                    }
                },
            }
            // The timer also follows provider, trust and settings changes
            // that no file event reports; unchanged views are not republished.
            self.rescan().await;
            // Never waits: a slow start must not hold up discovery.
            self.settle_idle_backends();
        }
    }
    fn tool_data(&self, id: &str) -> PathBuf {
        self.data
            .parent()
            .unwrap_or(&self.data)
            .join("tool-data")
            .join(id)
    }
}

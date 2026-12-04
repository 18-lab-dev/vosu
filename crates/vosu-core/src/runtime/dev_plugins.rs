//! Plugins loaded at startup: the explicit `plugins::BUNDLED` array (D13,
//! `docs/v2/plugin-abi.md` §2, §7.1 — granted `in-process` unconditionally)
//! and `--plugin <dir>` development plugins (§7.1, the `--tool <dir>`
//! analog `crate::tools::development_roots`) under catalog-v2.md A5.5's
//! build policy (`vosu_core::plugin::load_development`):
//!
//! - debug builds keep the documented in-process developer exception;
//! - release builds grant only user-trust process execution to `--plugin`
//!   packages; in-process requests are refused rather than downgraded.
//!
//! A process package from either origin starts only through the shared
//! approval gate (`vosu_core::plugin::approval::ApprovalGate`).
//! Every load and restart checks the package's approval record; without
//! one it stays unloaded until the dashboard approves it
//! (`plugin_management`). An optional plugin's failure is logged and never
//! fails startup; a required bundled plugin's failure does. Every instance
//! this module creates is destroyed with a grace period at shutdown
//! (`lifecycle::ProductionRuntime::shutdown`).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[cfg(not(windows))]
use crate::plugin::approval::ApprovedLaunch;
use crate::plugin::approval::{ApprovalGate, ApprovalStore};
use crate::plugin::process::control::StartupStage;
use crate::plugin::process::launcher::ProcessHostLauncher;
#[cfg(not(windows))]
use crate::plugin::process::logs::ProcessLogStore;
use crate::plugin::{
    self, DEFAULT_QUEUE_CAPACITY, HostError, PluginHost, PluginInstanceId, WorkerPool,
};
#[cfg(not(windows))]
use crate::plugin::{ProcessEndpoint, ProcessLaunch};
use vosu_plugin_api::manifest::PackageManifest;
use vosu_sys::platform::Paths;

use super::Bundle;
use super::plugin_management::{PluginManagement, Roster, Trust};

/// Matches the listener drain and the shutdown grace documented for plugin
/// `destroy` in `docs/v2/plugin-abi.md` §4.
pub(super) const PLUGIN_DESTROY_GRACE: Duration = Duration::from_secs(5);

/// Worker count for the shared `concurrent_dispatch` pool every loaded
/// instance that opts in shares (`docs/v2/plugin-abi.md` §4): a small
/// fixed-size pool, not one thread per concurrent instance, since sharing
/// it across instances is the whole point of `concurrent_dispatch`.
const PLUGIN_CONCURRENT_WORKERS: usize = 2;

const OFFICIAL_FIXTURE_ENV: &str = "VOSU_TEST_OFFICIAL_PLUGIN";

#[derive(Default)]
pub(super) struct StartupPlugins {
    development: Vec<PathBuf>,
    official_fixtures: Vec<(PathBuf, plugin::ProviderRegistration)>,
}

impl StartupPlugins {
    pub(super) fn parse(bundle: &Bundle, args: &[std::ffi::OsString]) -> std::io::Result<Self> {
        let paths = official_fixture_paths(
            std::env::var_os(OFFICIAL_FIXTURE_ENV),
            cfg!(debug_assertions),
        )?;
        let mut official_fixtures =
            Vec::<(_, plugin::ProviderRegistration)>::with_capacity(paths.len());
        for path in paths {
            let registration = fixture_registration(&path, bundle.plugin_ids)?;
            if official_fixtures
                .iter()
                .any(|(_, entry)| entry.id == registration.id)
            {
                return Err(std::io::Error::other(format!(
                    "duplicate fixture-official plugin `{}`",
                    registration.id
                )));
            }
            official_fixtures.push((path, registration));
        }
        Ok(Self {
            official_fixtures,
            development: plugin::development_roots(args)?,
        })
    }
}

fn official_fixture_paths(
    value: Option<std::ffi::OsString>,
    debug_build: bool,
) -> std::io::Result<Vec<PathBuf>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if !(debug_build && cfg!(feature = "test-harness")) {
        return Err(std::io::Error::other(format!(
            "{OFFICIAL_FIXTURE_ENV} requires a debug build with test-harness"
        )));
    }
    // Unlike a delimited list, JSON is unambiguous even for paths containing
    // ':' or ';'. A single native path still works without Unicode conversion.
    let paths = match value.to_str().filter(|value| value.starts_with('[')) {
        Some(list) => serde_json::from_str::<Vec<PathBuf>>(list)
            .map_err(|error| std::io::Error::other(format!("{OFFICIAL_FIXTURE_ENV}: {error}")))?,
        None => vec![PathBuf::from(value)],
    };
    if paths.is_empty() || paths.iter().any(|path| !path.is_absolute()) {
        return Err(std::io::Error::other(format!(
            "{OFFICIAL_FIXTURE_ENV} requires an absolute package directory or a nonempty JSON array of them"
        )));
    }
    Ok(paths)
}

fn fixture_registration(
    path: &std::path::Path,
    bundled_ids: &[&str],
) -> std::io::Result<plugin::ProviderRegistration> {
    use vosu_plugin_api::manifest::PackageManifest;
    let text = std::fs::read_to_string(path.join("manifest.toml"))?;
    let package = PackageManifest::parse(&text).map_err(std::io::Error::other)?;
    let PackageManifest::Plugin(manifest) = package else {
        return Err(std::io::Error::other(
            "fixture-official requires a plugin manifest",
        ));
    };
    if bundled_ids.contains(&manifest.id.as_str()) {
        return Err(std::io::Error::other(format!(
            "fixture-official cannot shadow bundled plugin `{}`",
            manifest.id
        )));
    }
    Ok(plugin::ProviderRegistration {
        id: manifest.id,
        official: true,
        builtin: false,
        replaces: manifest.replaces,
        // Only loaded/compiled schemas attest authoritative revisions.
        revision: None,
    })
}

/// Checks the complete ordered inventory before creating any instance and
/// returns the parsed manifests so callers never re-parse bundled TOML.
/// Array positions are stable even for the inactive dashboard.
pub(super) fn validate_bundled_ids(
    bundle: &Bundle,
    bundled: &[plugin::BundledPlugin<'_>],
) -> std::io::Result<Vec<PackageManifest>> {
    if bundled.len() != bundle.plugin_ids.len() {
        return Err(std::io::Error::other(format!(
            "bundled registry has {} entries; expected {} ({})",
            bundled.len(),
            bundle.plugin_ids.len(),
            bundle.plugin_ids.join(", ")
        )));
    }
    let mut manifests = Vec::with_capacity(bundled.len());
    for (index, (entry, &expected)) in bundled.iter().zip(bundle.plugin_ids).enumerate() {
        let package = PackageManifest::parse(entry.manifest)
            .and_then(PackageManifest::into_plugin)
            .map_err(|error| {
                std::io::Error::other(format!(
                    "required bundled plugin {expected} failed: {error}"
                ))
            })?;
        let id = package.id.clone();
        if bundle.plugin_ids[..index].contains(&id.as_str()) {
            return Err(std::io::Error::other(format!(
                "duplicate bundled plugin {id}"
            )));
        }
        if id != expected {
            return Err(std::io::Error::other(format!(
                "bundled plugin at index {index} is {id}; expected {expected}"
            )));
        }
        manifests.push(PackageManifest::Plugin(package));
    }
    Ok(manifests)
}

fn provider_registration(
    manifest: &vosu_plugin_api::PluginManifest,
    builtin: bool,
) -> plugin::ProviderRegistration {
    plugin::ProviderRegistration {
        id: manifest.id.clone(),
        official: builtin,
        builtin,
        replaces: manifest.replaces.clone(),
        // Only loaded/compiled schemas attest authoritative revisions.
        revision: None,
    }
}

fn development_provider_registrations(
    development_dirs: &[PathBuf],
) -> Vec<plugin::ProviderRegistration> {
    let mut providers = Vec::with_capacity(development_dirs.len());
    for directory in development_dirs {
        if let Ok(text) = std::fs::read_to_string(directory.join("manifest.toml"))
            && let Ok(PackageManifest::Plugin(manifest)) = PackageManifest::parse(&text)
        {
            providers.push(provider_registration(&manifest, false));
        }
    }
    providers
}

/// Loads exactly the executable's bundled inventory. A malformed manifest,
/// unexpected identity or load/create failure aborts startup, including for the
/// echo fixture when the executable includes it.
///
/// With `dashboard` false (A7.3), the dashboard host is validated and keeps
/// its position, so the registry still equals `BUNDLED`, but it is never
/// created: the roster lists it `inactive` with reason `dashboard_disabled`.
#[cfg(feature = "bench-harness")]
#[expect(
    clippy::too_many_arguments,
    reason = "explicit startup composition inputs; the dashboard switch is resolved once by run_cli"
)]
pub(super) fn load_bundled(
    bundle: &Bundle,
    host: &Arc<PluginHost>,
    paths: &Paths,
    logger: &crate::logging::Logger,
    pool: &Arc<WorkerPool>,
    bundled: &[plugin::BundledPlugin<'_>],
    development_dirs: &[PathBuf],
    roster: &mut Roster,
    dashboard: bool,
) -> std::io::Result<u64> {
    let dev_providers = development_provider_registrations(development_dirs);
    load_bundled_with_manifests(
        bundle,
        host,
        paths,
        logger,
        pool,
        bundled,
        &dev_providers,
        roster,
        dashboard,
    )
    .map(|(offset, _)| offset)
}

#[cfg(feature = "bench-harness")]
#[expect(
    clippy::too_many_arguments,
    reason = "explicit startup composition inputs; avoids re-parsing bundled and development manifests"
)]
fn load_bundled_with_manifests(
    bundle: &Bundle,
    host: &Arc<PluginHost>,
    paths: &Paths,
    logger: &crate::logging::Logger,
    pool: &Arc<WorkerPool>,
    bundled: &[plugin::BundledPlugin<'_>],
    dev_providers: &[plugin::ProviderRegistration],
    roster: &mut Roster,
    dashboard: bool,
) -> std::io::Result<(u64, Vec<PackageManifest>)> {
    let manifests = validate_bundled_ids(bundle, bundled)?;
    let static_providers = build_static_providers(&manifests, dev_providers);
    let indices: Vec<usize> = (0..bundled.len()).collect();
    let outcomes = load_bundled_subset(
        bundle,
        host,
        paths,
        pool,
        bundled,
        &manifests,
        &static_providers,
        &indices,
        dashboard,
    )
    .map_err(|(_, error)| error)?;
    record_bundled_outcomes(bundle, logger, roster, outcomes);
    Ok((bundled.len() as u64, manifests))
}

enum BundledOutcome {
    Loaded(plugin::LoadedPlugin),
    Inactive(plugin::LoadedPlugin),
}

fn build_static_providers(
    manifests: &[PackageManifest],
    dev_providers: &[plugin::ProviderRegistration],
) -> Vec<plugin::ProviderRegistration> {
    let mut static_providers = Vec::with_capacity(manifests.len() + dev_providers.len());
    for manifest in manifests {
        if let PackageManifest::Plugin(plugin) = manifest {
            static_providers.push(provider_registration(plugin, true));
        }
    }
    static_providers.extend(dev_providers.iter().cloned());
    static_providers
}

fn manifest_publishes_capabilities(manifest: &PackageManifest) -> bool {
    match manifest {
        PackageManifest::Plugin(plugin) => {
            !plugin.provides.is_empty()
                || !plugin.covers.is_empty()
                || !plugin.resource_kinds.is_empty()
        }
        PackageManifest::Tool(_) | PackageManifest::Overlay(_) => false,
    }
}

/// Partitions bundled indices into `(ordered, independent)` where `independent`
/// plugins declare no `[match]` table, no capability requirements, no state
/// schemas/resource kinds, and no capability referenced by any other bundled
/// plugin, so they can load and create concurrently with the primary/dependent
/// chain without affecting matcher install order or capability validation.
fn partition_bundled_indices(manifests: &[PackageManifest]) -> (Vec<usize>, Vec<usize>) {
    let required_ids: std::collections::HashSet<&str> = manifests
        .iter()
        .filter_map(|manifest| match manifest {
            PackageManifest::Plugin(plugin) => Some(plugin),
            PackageManifest::Tool(_) | PackageManifest::Overlay(_) => None,
        })
        .flat_map(|plugin| {
            plugin
                .requires
                .iter()
                .chain(plugin.optional.iter())
                .map(|cap| cap.id.as_str())
        })
        .collect();

    let mut ordered = Vec::with_capacity(manifests.len());
    let mut independent = Vec::with_capacity(manifests.len());
    for (index, manifest) in manifests.iter().enumerate() {
        let is_independent = match manifest {
            PackageManifest::Plugin(plugin) => {
                plugin.matcher.is_none()
                    && plugin.requires.is_empty()
                    && plugin.optional.is_empty()
                    && plugin.covers.is_empty()
                    && plugin.resource_kinds.is_empty()
                    && !plugin
                        .provides
                        .iter()
                        .any(|cap| cap.schema.is_some() || required_ids.contains(cap.id.as_str()))
            }
            PackageManifest::Tool(_) | PackageManifest::Overlay(_) => false,
        };
        if is_independent {
            independent.push(index);
        } else {
            ordered.push(index);
        }
    }
    (ordered, independent)
}

#[expect(
    clippy::too_many_arguments,
    reason = "explicit inputs for loading one partitioned subset of bundled plugins"
)]
fn load_bundled_subset(
    bundle: &Bundle,
    host: &Arc<PluginHost>,
    paths: &Paths,
    pool: &Arc<WorkerPool>,
    bundled: &[plugin::BundledPlugin<'_>],
    manifests: &[PackageManifest],
    static_providers: &[plugin::ProviderRegistration],
    indices: &[usize],
    dashboard: bool,
) -> Result<Vec<(usize, BundledOutcome)>, (usize, std::io::Error)> {
    let version = bundle.version();
    let mut outcomes = Vec::with_capacity(indices.len());
    let mut cached_snapshot: Option<plugin::ValidationSnapshot> = None;
    for &index in indices {
        let entry = &bundled[index];
        let expected = bundle.plugin_ids[index];
        let instance = PluginInstanceId::new(index as u64);
        let required_error = |error: HostError| {
            (
                index,
                std::io::Error::other(format!(
                    "required bundled plugin {expected} failed: {error}"
                )),
            )
        };
        let snapshot = cached_snapshot.get_or_insert_with(|| {
            let mut snapshot = host.validation_snapshot();
            snapshot.providers.extend(static_providers.iter().cloned());
            snapshot
        });
        let loaded = plugin::load_bundled(&version, snapshot, std::slice::from_ref(entry))
            .map_err(required_error)?
            .remove(0);
        if !dashboard && expected == bundle.dashboard {
            outcomes.push((index, BundledOutcome::Inactive(loaded)));
            continue;
        }
        host.create_instance(
            instance,
            &loaded,
            paths.bundled_plugin_data_dir(expected),
            Some(Arc::clone(pool)),
        )
        .map_err(required_error)?;
        if manifest_publishes_capabilities(&manifests[index]) {
            cached_snapshot = None;
        }
        outcomes.push((index, BundledOutcome::Loaded(loaded)));
    }
    Ok(outcomes)
}

fn record_bundled_outcomes(
    bundle: &Bundle,
    logger: &crate::logging::Logger,
    roster: &mut Roster,
    mut outcomes: Vec<(usize, BundledOutcome)>,
) {
    outcomes.sort_unstable_by_key(|(index, _)| *index);
    for (index, outcome) in outcomes {
        let instance = PluginInstanceId::new(index as u64);
        match outcome {
            BundledOutcome::Loaded(loaded) => {
                roster.loaded(instance, Trust::Bundled, None, &loaded, Ok(()));
            }
            BundledOutcome::Inactive(loaded) => {
                roster.inactive(
                    instance,
                    Trust::Bundled,
                    &loaded,
                    super::dashboard::DISABLED_REASON,
                );
                logger.info(format!(
                    "Dashboard is off: {} is inactive ({}); set ENABLE_DASHBOARD = true in vosu.toml, leave {} unset and restart vosu to turn it on",
                    bundle.dashboard,
                    super::dashboard::DISABLED_REASON,
                    super::dashboard::ENV,
                ));
            }
        }
    }
}

#[cfg(not(windows))]
struct LazyProcessHostLauncher {
    identity: String,
    logs: Arc<ProcessLogStore>,
    logger: crate::logging::Logger,
    inner: std::sync::Mutex<Option<Arc<ProcessHostLauncher>>>,
}

#[cfg(not(windows))]
impl ApprovedLaunch for LazyProcessHostLauncher {
    fn launch_approved(
        &self,
        launch: ProcessLaunch<'_>,
        library_sha256: [u8; 32],
    ) -> Result<Arc<dyn ProcessEndpoint>, HostError> {
        let launcher = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match guard.as_ref() {
                Some(existing) => Arc::clone(existing),
                None => {
                    let started = ProcessHostLauncher::start(&self.identity)
                        .map(|launcher| {
                            launcher.with_logs(Arc::clone(&self.logs), self.logger.clone())
                        })
                        .map_err(HostError::Io)?;
                    let started = Arc::new(started);
                    *guard = Some(Arc::clone(&started));
                    started
                }
            }
        };
        launcher.launch_approved(launch, library_sha256)
    }
}

/// Installs the shared approval-gated launcher for both plugin origins.
/// On Linux the dedicated `vosu-plugin-launcher` thread is started lazily on
/// the first approved process-plugin launch so bundled-only startups avoid an
/// unused OS thread while keeping the thread alive for the host's lifetime once
/// needed (`PR_SET_PDEATHSIG`).
fn install_gate(
    host: &PluginHost,
    store: &Arc<ApprovalStore>,
    logger: &crate::logging::Logger,
    identity: &str,
) {
    #[cfg(not(windows))]
    let installed = host.install_process_launcher(Arc::new(ApprovalGate::new(
        Arc::clone(store),
        LazyProcessHostLauncher {
            identity: identity.to_owned(),
            logs: host.process_log_store(),
            logger: logger.clone(),
            inner: std::sync::Mutex::new(None),
        },
    )));
    #[cfg(windows)]
    let installed = ProcessHostLauncher::start(identity)
        .map(|launcher| launcher.with_logs(host.process_log_store(), logger.clone()))
        .map_err(HostError::Io)
        .and_then(|launcher| {
            host.install_process_launcher(Arc::new(ApprovalGate::new(Arc::clone(store), launcher)))
        });
    if let Err(error) = &installed {
        logger.warn(format!("process plugins are unavailable: {error}"));
    }
}

/// Persistent drop-in local-plugins directory (`<data>/local-plugins/`), kept
/// distinct from `<data>/plugins/<id>/` (which holds plugin durable `data_dir`).
pub(crate) fn local_plugins_dir(paths: &Paths) -> PathBuf {
    paths.data().join("local-plugins")
}

/// Scans `root` for direct non-symlink subdirectories containing a regular
/// (non-symlink) `manifest.toml` file, returning sorted absolute paths.
pub(super) fn discover_local_plugins(root: &std::path::Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        // `symlink_metadata().file_type().is_dir()` is false for symlinks.
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_dir() {
            continue;
        }
        let manifest = path.join("manifest.toml");
        if std::fs::symlink_metadata(&manifest).is_ok_and(|m| m.file_type().is_file()) {
            dirs.push(std::path::absolute(&path).unwrap_or(path));
        }
    }
    dirs.sort();
    dirs
}

/// Loads and registers every `--plugin <dir>` and `<data>/local-plugins/*`
/// directory with `host`, in order, numbering instances starting at `id_offset`
/// (past whatever [`load_bundled`] already assigned) so the two groups' ids
/// never collide. A directory that fails to load or start is logged and listed,
/// never fatal: a local plugin must not take the daemon down.
#[expect(
    clippy::too_many_arguments,
    reason = "explicit startup composition inputs for CLI, local-plugins, and fixture packages"
)]
pub(super) fn load_development(
    bundle: &Bundle,
    host: &Arc<PluginHost>,
    inputs: StartupPlugins,
    local_dirs: Vec<PathBuf>,
    paths: &Paths,
    id_offset: u64,
    logger: &crate::logging::Logger,
    pool: &Arc<WorkerPool>,
    roster: &mut Roster,
) {
    let debug_build = cfg!(debug_assertions);
    let version = bundle.version();
    let plugin_data_root = paths.data().join("plugins");

    #[derive(Clone, Copy)]
    enum SourceKind {
        Cli,
        LocalDropIn,
        OfficialFixture,
    }

    let entries: Vec<(&PathBuf, SourceKind)> = inputs
        .development
        .iter()
        .map(|dir| (dir, SourceKind::Cli))
        .chain(local_dirs.iter().map(|dir| (dir, SourceKind::LocalDropIn)))
        .chain(
            inputs
                .official_fixtures
                .iter()
                .map(|(dir, _)| (dir, SourceKind::OfficialFixture)),
        )
        .collect();
    if entries.is_empty() {
        return;
    }

    let mut all_dirs = inputs.development.clone();
    all_dirs.extend(local_dirs.iter().cloned());
    let dev_providers = development_provider_registrations(&all_dirs);

    for (index, (dir, kind)) in entries.into_iter().enumerate() {
        let instance = PluginInstanceId::new(id_offset + index as u64);
        let mut snapshot = host.validation_snapshot();
        snapshot.providers.extend(dev_providers.iter().cloned());
        // Pending fixtures reserve namespace identities, not capabilities.
        snapshot.providers.extend(
            inputs
                .official_fixtures
                .iter()
                .map(|(_, registration)| registration.clone()),
        );
        let official = matches!(kind, SourceKind::OfficialFixture);
        let (label, trust, loaded) = if official {
            #[cfg(feature = "test-harness")]
            {
                (
                    "fixture-official",
                    Trust::FixtureOfficial,
                    plugin::load_official_test_fixture(&version, &snapshot, dir, debug_build),
                )
            }
            #[cfg(not(feature = "test-harness"))]
            unreachable!("the official fixture input is refused before startup")
        } else {
            let label = match kind {
                SourceKind::LocalDropIn => "local-plugins",
                SourceKind::Cli | SourceKind::OfficialFixture => "--plugin",
            };
            (
                label,
                Trust::User,
                plugin::load_development(&version, &snapshot, dir, debug_build),
            )
        };
        let loaded = match loaded {
            Ok(loaded) if roster.contains(&loaded.manifest().id) => {
                let error = format!("plugin id {} is already loaded", loaded.manifest().id);
                logger.warn(format!("{label} {}: {error}", dir.display()));
                roster.refused(instance, trust, Some(dir.clone()), error);
                continue;
            }
            Ok(loaded) => loaded,
            Err(error) => {
                logger.warn(format!("{label} {}: {error}", dir.display()));
                roster.refused(instance, trust, Some(dir.clone()), error.to_string());
                continue;
            }
        };
        // Persistent drop-in local-plugins use the standard `<data>/plugins/<id>`
        // durable data directory; explicit `--plugin <dir>` keeps its existing dir.
        let data_dir = match kind {
            SourceKind::LocalDropIn => plugin_data_root.join(&loaded.manifest().id),
            SourceKind::Cli | SourceKind::OfficialFixture => dir.clone(),
        };
        let created = host.create_instance(instance, &loaded, data_dir, Some(Arc::clone(pool)));
        match &created {
            // The gate already logged that approval needs the dashboard.
            Err(HostError::ProcessStartupFailed(failure))
                if failure.stage == StartupStage::Approval => {}
            Err(error) => logger.warn(format!("{label} {}: create failed: {error}", dir.display())),
            Ok(()) => {}
        }
        roster.loaded(
            instance,
            if official {
                trust
            } else {
                Trust::development(loaded.manifest().runtime)
            },
            Some(dir.clone()),
            &loaded,
            created.map_err(|error| error.to_string()),
        );
    }
}

/// Loads every bundled plugin, then every `--plugin <dir>` and
/// `<data>/local-plugins/*` local plugin, as one combined, uniquely-numbered
/// set registered with `host` (`lifecycle::ProductionRuntime::plugins`), and
/// returns the dashboard's management of that set. Approvals live under
/// `paths.config()`. `dashboard` is the A7.3 switch `run_cli` resolved for
/// this run.
fn discover_dev_inputs(
    paths: &Paths,
    development: &[PathBuf],
) -> (PathBuf, Vec<PathBuf>, Vec<plugin::ProviderRegistration>) {
    let local_root = local_plugins_dir(paths);
    let cli_canonical: Vec<PathBuf> = development
        .iter()
        .filter_map(|dir| std::fs::canonicalize(dir).ok())
        .collect();
    let local_dirs: Vec<PathBuf> = discover_local_plugins(&local_root)
        .into_iter()
        .filter(|dir| {
            std::fs::canonicalize(dir)
                .ok()
                .is_none_or(|canon| !cli_canonical.contains(&canon))
        })
        .collect();
    let mut all_dev_dirs = development.to_vec();
    all_dev_dirs.extend(local_dirs.iter().cloned());
    let dev_providers = development_provider_registrations(&all_dev_dirs);
    (local_root, local_dirs, dev_providers)
}

#[cfg(feature = "bench-harness")]
pub(super) fn load_all(
    bundle: &Bundle,
    host: &Arc<PluginHost>,
    inputs: StartupPlugins,
    paths: &Paths,
    logger: &crate::logging::Logger,
    dashboard: bool,
) -> std::io::Result<PluginManagement> {
    let pool = WorkerPool::new(PLUGIN_CONCURRENT_WORKERS, DEFAULT_QUEUE_CAPACITY);
    let mut roster = Roster::default();
    let (local_root, local_dirs, dev_providers) = discover_dev_inputs(paths, &inputs.development);
    let offset = load_bundled_with_manifests(
        bundle,
        host,
        paths,
        logger,
        &pool,
        bundle.plugins,
        &dev_providers,
        &mut roster,
        dashboard,
    )?
    .0;
    let store = Arc::new(ApprovalStore::open(paths.config()));
    install_gate(host, &store, logger, bundle.plugin_host_identity);
    load_development(
        bundle,
        host,
        inputs,
        local_dirs,
        paths,
        offset,
        logger,
        &pool,
        &mut roster,
    );
    Ok(PluginManagement::new(Arc::clone(host), store, roster)
        .with_version(bundle.version())
        .with_local_pool(pool)
        .with_local_plugins_dir(local_root))
}

/// Async startup loader used by production composition: runs independent
/// non-matcher bundled plugins concurrently with the primary/dependent chain
/// across two blocking workers while preserving exact instance IDs, matcher
/// order, roster order, and lowest-index error precedence.
pub(super) async fn load_all_with_manifests_async(
    bundle: &'static Bundle,
    host: Arc<PluginHost>,
    inputs: StartupPlugins,
    paths: Paths,
    logger: crate::logging::Logger,
    dashboard: bool,
    pre_validated: Option<Vec<PackageManifest>>,
) -> std::io::Result<(PluginManagement, Vec<PackageManifest>)> {
    let manifests = match pre_validated {
        Some(manifests) if manifests.len() == bundle.plugins.len() => manifests,
        _ => validate_bundled_ids(bundle, bundle.plugins)?,
    };
    let (ordered, independent) = partition_bundled_indices(&manifests);
    let pool = WorkerPool::new(PLUGIN_CONCURRENT_WORKERS, DEFAULT_QUEUE_CAPACITY);
    let (local_root, local_dirs, dev_providers) = discover_dev_inputs(&paths, &inputs.development);
    let static_providers = Arc::new(build_static_providers(&manifests, &dev_providers));
    let manifests = Arc::new(manifests);

    let spawn_subset = |indices: Vec<usize>| {
        let host = Arc::clone(&host);
        let paths = paths.clone();
        let pool = Arc::clone(&pool);
        let manifests = Arc::clone(&manifests);
        let static_providers = Arc::clone(&static_providers);
        tokio::task::spawn_blocking(move || {
            load_bundled_subset(
                bundle,
                &host,
                &paths,
                &pool,
                bundle.plugins,
                &manifests,
                &static_providers,
                &indices,
                dashboard,
            )
        })
    };

    let outcomes = if ordered.is_empty() || independent.is_empty() {
        spawn_subset((0..bundle.plugins.len()).collect())
            .await
            .map_err(std::io::Error::other)?
            .map_err(|(_, error)| error)?
    } else {
        let (res_a, res_b) = tokio::join!(spawn_subset(ordered), spawn_subset(independent));
        let res_a = res_a.map_err(std::io::Error::other)?;
        let res_b = res_b.map_err(std::io::Error::other)?;
        match (res_a, res_b) {
            (Ok(mut a), Ok(b)) => {
                a.extend(b);
                a
            }
            (Err((idx_a, err_a)), Err((idx_b, err_b))) => {
                return Err(if idx_a <= idx_b { err_a } else { err_b });
            }
            (Err((_, err)), Ok(_)) | (Ok(_), Err((_, err))) => return Err(err),
        }
    };

    let mut roster = Roster::default();
    record_bundled_outcomes(bundle, &logger, &mut roster, outcomes);
    let offset = bundle.plugins.len() as u64;
    let store = Arc::new(ApprovalStore::open(paths.config()));
    install_gate(&host, &store, &logger, bundle.plugin_host_identity);
    let has_dev = !inputs.development.is_empty()
        || !local_dirs.is_empty()
        || !inputs.official_fixtures.is_empty();
    let roster = if has_dev {
        let (h, p, l, wp) = (
            Arc::clone(&host),
            paths.clone(),
            logger.clone(),
            Arc::clone(&pool),
        );
        tokio::task::spawn_blocking(move || {
            load_development(
                bundle,
                &h,
                inputs,
                local_dirs,
                &p,
                offset,
                &l,
                &wp,
                &mut roster,
            );
            roster
        })
        .await
        .map_err(std::io::Error::other)?
    } else {
        roster
    };
    let manifests = Arc::try_unwrap(manifests).unwrap_or_else(|shared| (*shared).clone());
    Ok((
        PluginManagement::new(host, store, roster)
            .with_version(bundle.version())
            .with_local_pool(pool)
            .with_local_plugins_dir(local_root),
        manifests,
    ))
}

/// Rebuild registered source identities directly from the currently enabled
/// inputs. Pending providers are known namespaces, never live capability grants.
#[cfg(any(test, feature = "test-harness"))]
pub(super) fn source_snapshot(
    host: &PluginHost,
    bundled: &[plugin::BundledPlugin<'_>],
    development_dirs: &[PathBuf],
) -> plugin::ValidationSnapshot {
    use vosu_plugin_api::manifest::PackageManifest;
    let mut snapshot = host.validation_snapshot();
    let mut register = |text: &str, builtin: bool| {
        if let Ok(PackageManifest::Plugin(manifest)) = PackageManifest::parse(text) {
            snapshot.providers.push(plugin::ProviderRegistration {
                id: manifest.id,
                official: builtin,
                builtin,
                replaces: manifest.replaces,
                // Only loaded/compiled schemas attest authoritative revisions.
                revision: None,
            });
        }
    };
    for entry in bundled {
        register(entry.manifest, true);
    }
    for directory in development_dirs {
        if let Ok(text) = std::fs::read_to_string(directory.join("manifest.toml")) {
            register(&text, false);
        }
    }
    snapshot
}

#[cfg(test)]
mod official_switch_tests {
    use super::*;

    #[test]
    fn official_fixture_switch_requires_debug_and_harness() {
        let path = std::env::current_dir().unwrap().join("fixture space");
        let other = path.with_file_name("other");
        let list = serde_json::to_string(&[&path, &other]).unwrap();
        assert!(official_fixture_paths(None, false).unwrap().is_empty());
        assert!(official_fixture_paths(Some(path.clone().into()), false).is_err());
        assert!(official_fixture_paths(Some(list.clone().into()), false).is_err());
        let debug = official_fixture_paths(Some(path.clone().into()), true);
        let plural = official_fixture_paths(Some(list.into()), true);
        if cfg!(feature = "test-harness") {
            assert_eq!(debug.unwrap().as_slice(), std::slice::from_ref(&path));
            assert_eq!(plural.unwrap(), [path, other]);
            for invalid in ["relative", "[]", "[", "[\"relative\"]"] {
                assert!(official_fixture_paths(Some(invalid.into()), true).is_err());
            }
        } else {
            assert!(debug.is_err());
            assert!(plural.is_err());
        }
    }

    #[test]
    fn local_plugins_discovery_skips_symlinks_hidden_and_non_directories() {
        let root = tempfile::tempdir().unwrap();
        let local = root.path().join("local-plugins");
        std::fs::create_dir_all(local.join("alpha")).unwrap();
        std::fs::write(local.join("alpha/manifest.toml"), "kind='plugin'\n").unwrap();
        std::fs::create_dir_all(local.join("beta")).unwrap();
        std::fs::write(local.join("beta/manifest.toml"), "kind='plugin'\n").unwrap();
        // Ignored: missing manifest.toml, plain file, hidden directory.
        std::fs::create_dir_all(local.join("no-manifest")).unwrap();
        std::fs::write(local.join("README.txt"), "hi").unwrap();
        std::fs::create_dir_all(local.join(".hidden")).unwrap();
        std::fs::write(local.join(".hidden/manifest.toml"), "kind='plugin'\n").unwrap();
        #[cfg(unix)]
        {
            let outside = root.path().join("outside");
            std::fs::create_dir_all(&outside).unwrap();
            std::fs::write(outside.join("manifest.toml"), "kind='plugin'\n").unwrap();
            std::os::unix::fs::symlink(&outside, local.join("linked-dir")).unwrap();
            std::fs::create_dir_all(local.join("linked-manifest")).unwrap();
            std::os::unix::fs::symlink(
                outside.join("manifest.toml"),
                local.join("linked-manifest/manifest.toml"),
            )
            .unwrap();
        }
        let discovered = discover_local_plugins(&local);
        let names: Vec<_> = discovered
            .iter()
            .filter_map(|path| path.file_name().and_then(|n| n.to_str()))
            .collect();
        assert_eq!(names, ["alpha", "beta"]);
        assert!(discover_local_plugins(&root.path().join("missing")).is_empty());
    }

    #[test]
    fn development_provider_registrations_match_manifest_entries() {
        let root = tempfile::tempdir().unwrap();
        let pkg = root.path().join("dev-plugin");
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::write(
            pkg.join("manifest.toml"),
            r#"
kind = "plugin"
manifest_version = 1
id = "example.dev"
name = "Example Dev"
version = "1.0.0"
host = ">=2.0.0-alpha.1"
abi_version = 1
runtime = "in-process"
"#,
        )
        .unwrap();
        let providers = development_provider_registrations(std::slice::from_ref(&pkg));
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].id, "example.dev");
        assert!(!providers[0].builtin);
        assert!(!providers[0].official);
    }
}

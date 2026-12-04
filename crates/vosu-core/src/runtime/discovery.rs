//! Production wiring for the generic core discovery service
//! (`docs/v2/implementation-plan.md` M1 §4, phase d2b, unit d):
//! [`start_discovery`] is the one production entry point
//! [`super::lifecycle`] calls after plugins load, and the platform
//! [`ProcessSource`] it picks ([`crate::plugin::LinuxSource`] with the
//! `linux-process-events` feature, [`crate::plugin::WindowsProcessSource`]
//! on Windows, [`PollingLinuxSource`] otherwise — a Linux build without
//! that feature, e.g. a plain local `cargo build`/`cargo run` without
//! `--features`). `crate::plugin::ForegroundPoller` has no wrapper
//! here: it takes no `ProcessSource`, so `lifecycle.rs` starts it
//! directly, under the same [`PluginHost::has_enabled_matchers`] gate
//! [`start_discovery`] applies.
//!
//! This is the sole production discovery path. The bundled osu! plugin
//! classifies sessions and publishes state through the ABI state bus.

#[cfg(all(target_os = "linux", not(feature = "linux-process-events")))]
use std::io;
use std::sync::Arc;

use crate::logging::Logger;
#[cfg(all(target_os = "linux", not(feature = "linux-process-events")))]
use crate::plugin::Prefilter;
#[cfg(all(target_os = "linux", not(feature = "linux-process-events")))]
use crate::plugin::ProcessRecord;
use crate::plugin::{DiscoveryService, PluginHost, ProcessSource};
use tokio::runtime::Handle;

pub(super) mod operational;

/// `test-harness` builds only (`build.rs` rejects that feature in release):
/// a daemon launched with this variable set discovers through
/// [`IsolatedSource`] instead of the platform source, so a game client
/// already running on the test host can never attach to a daemon smoke that
/// asserts the no-client state (`tests/daemon_smoke/adapter_capture.rs`).
/// Discovery itself, its service thread and every route stay the production
/// ones.
#[cfg(feature = "test-harness")]
const ISOLATED_DISCOVERY_ENV: &str = "VOSU_TEST_ISOLATED_DISCOVERY";

/// Poll only the targets explicitly supplied by the harness. `1` (or no
/// valid target list) means no candidates, never the host's process list.
/// Retain the process object at startup so PID reuse cannot retarget a fixture.
#[cfg(feature = "test-harness")]
struct IsolatedSource(
    Vec<(
        crate::plugin::ProcessRecord,
        vosu_sys::process::ProcessLiveness,
    )>,
);

#[cfg(feature = "test-harness")]
impl IsolatedSource {
    fn from_value(value: &std::ffi::OsStr) -> Self {
        let targets: Vec<(u32, String)> = value
            .to_str()
            .and_then(|value| serde_json::from_str(value).ok())
            .unwrap_or_default();
        Self(
            targets
                .into_iter()
                .filter_map(|(pid, path)| {
                    let executable = std::path::Path::new(&path);
                    if pid == 0 || !executable.is_absolute() {
                        return None;
                    }
                    let liveness = vosu_sys::process::ProcessLiveness::open(pid)?;
                    let name = executable.file_name()?.to_str()?.to_owned();
                    let command_line = format!("\"{path}\"");
                    Some((
                        crate::plugin::ProcessRecord {
                            pid,
                            name,
                            command_line,
                            bitness: vosu_plugin_api::Bitness::X64,
                            start_time: 1,
                            argv: Some(vec![path.clone()]),
                            path,
                        },
                        liveness,
                    ))
                })
                .collect(),
        )
    }
}

#[cfg(feature = "test-harness")]
impl ProcessSource for IsolatedSource {
    fn enumerate(&self) -> std::io::Result<Vec<crate::plugin::ProcessRecord>> {
        Ok(self
            .0
            .iter()
            .filter(|(_, liveness)| liveness.is_alive())
            .map(|(record, _)| record.clone())
            .collect())
    }

    fn inspect(&self, pid: u32) -> std::io::Result<Option<crate::plugin::ProcessRecord>> {
        Ok(self
            .0
            .iter()
            .find(|(record, liveness)| record.pid == pid && liveness.is_alive())
            .map(|(record, _)| record.clone()))
    }

    fn backend_name(&self) -> &'static str {
        "isolated (test harness)"
    }
}

/// The platform source, or the isolated one a `test-harness` launch asked for.
fn process_source() -> Arc<dyn ProcessSource> {
    #[cfg(feature = "test-harness")]
    if let Some(value) = std::env::var_os(ISOLATED_DISCOVERY_ENV) {
        return Arc::new(IsolatedSource::from_value(&value));
    }
    platform_process_source()
}

/// Builds this platform's production [`ProcessSource`]
/// (`docs/v2/implementation-plan.md` M1 §4, phase d2b, unit d): Linux
/// with the `linux-process-events` feature gets the real eBPF/CN_PROC-
/// backed [`crate::plugin::LinuxSource`] (degrading to polling on its
/// own when no event backend is available, that type's own doc comment);
/// Windows gets [`crate::plugin::WindowsProcessSource`]; a Linux
/// build without the feature gets [`PollingLinuxSource`].
#[cfg(all(target_os = "linux", feature = "linux-process-events"))]
fn platform_process_source() -> Arc<dyn ProcessSource> {
    Arc::new(crate::plugin::LinuxSource::open())
}

#[cfg(windows)]
fn platform_process_source() -> Arc<dyn ProcessSource> {
    Arc::new(crate::plugin::WindowsProcessSource::default())
}

#[cfg(all(target_os = "linux", not(feature = "linux-process-events")))]
fn platform_process_source() -> Arc<dyn ProcessSource> {
    Arc::new(PollingLinuxSource::default())
}

/// Plain-polling [`ProcessSource`] for a Linux build without the
/// `linux-process-events` feature: this crate's own `default` feature set
/// already includes it (`Cargo.toml`), and so does every release/CI
/// command `AGENTS.md` documents (`--all-features`, or the release
/// command's explicit `--features linux-process-events`), so this only
/// ever runs for an explicit `--no-default-features` local build.
///
/// Honors the same unified pre-filter (`crate::plugin::Prefilter`,
/// §6.1, P3) [`crate::plugin::LinuxSource`] does, just applied to a
/// plain `/proc` substring scan instead of the kernel/CN_PROC side —
/// `vosu_sys::events::CommHints` (and its kernel-facing validation) is
/// gated on the same `linux-process-events` feature this module is
/// without, so matching here is a small local substring check instead of
/// reusing that type. `enumerate_processes_matching`'s own `include`
/// predicate already skips the heavier `cmdline`/`exe`/ELF-header reads
/// for a `comm` the pre-filter rejects, so this still gets the narrowing
/// benefit, not just the correctness of matching it at all.
#[cfg(all(target_os = "linux", not(feature = "linux-process-events")))]
struct PollingLinuxSource {
    prefilter: std::sync::Mutex<Prefilter>,
}

#[cfg(all(target_os = "linux", not(feature = "linux-process-events")))]
impl Default for PollingLinuxSource {
    fn default() -> Self {
        // Fail open, mirroring `WindowsSource`'s own starting value
        // (`discovery/windows_source.rs`): `DiscoveryService::run_pass`
        // always syncs the real set before the first `enumerate()`, so
        // this default is never actually observed in production.
        Self {
            prefilter: std::sync::Mutex::new(Prefilter::Unfiltered),
        }
    }
}

/// Substring pre-filter check mirroring `vosu_sys::events::CommHints::matches`
/// (§6.1's substring rule), without depending on that feature-gated type.
#[cfg(all(target_os = "linux", not(feature = "linux-process-events")))]
fn comm_allows(filter: &Prefilter, comm: &std::ffi::OsStr) -> bool {
    use std::os::unix::ffi::OsStrExt;
    match filter {
        Prefilter::Unfiltered => true,
        Prefilter::Names(hints) => {
            let comm = comm.as_bytes();
            hints.iter().any(|hint| {
                let hint = hint.as_bytes();
                !hint.is_empty() && comm.windows(hint.len()).any(|window| window == hint)
            })
        }
    }
}

#[cfg(all(target_os = "linux", not(feature = "linux-process-events")))]
impl ProcessSource for PollingLinuxSource {
    fn enumerate(&self) -> io::Result<Vec<ProcessRecord>> {
        let filter = self
            .prefilter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        vosu_sys::process::enumerate_processes_matching(|comm| comm_allows(&filter, comm))
            .map(|entries| {
                entries
                    .into_iter()
                    .map(crate::plugin::linux_common::map_metadata)
                    .collect()
            })
            .map_err(io::Error::other)
    }

    fn set_prefilter(&self, filter: &Prefilter) -> io::Result<()> {
        *self
            .prefilter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = filter.clone();
        Ok(())
    }
}

/// Opens the platform process source ahead of [`start_discovery_with_source`]
/// so kernel event backend setup (`CN_PROC` netlink handshake) can overlap
/// with listener bind and broker credential publication.
#[must_use]
pub(super) fn prepare_source() -> Arc<dyn ProcessSource> {
    process_source()
}

/// Starts production discovery with a pre-opened [`ProcessSource`].
#[must_use]
pub(super) fn start_discovery_with_source(
    plugin_host: &Arc<PluginHost>,
    source: Arc<dyn ProcessSource>,
    runtime: Handle,
    logger: &Logger,
) -> Option<DiscoveryService> {
    if !plugin_host.has_enabled_matchers() {
        return None;
    }
    let source = Arc::new(operational::LoggedSource::new(source, logger.clone()));
    logger.info(format!("Process events backend: {}", source.backend_name()));
    Some(DiscoveryService::start(plugin_host, source, runtime))
}

/// Starts production discovery (M1 §4, phase d2b, unit d) iff
/// `plugin_host.has_enabled_matchers()` — zero cost otherwise: no
/// background thread is ever spawned, matching
/// [`DiscoveryService::start`]'s own "the caller decides whether to call
/// it at all" contract (that method's doc comment). `runtime` drives the
/// returned service's one asynchronous wait, the same role it plays for
/// [`DiscoveryService::start`] directly. Logs
/// `"Process events backend: {name}"` (DI, `ProcessSource::backend_name`)
/// with the same backend name as the previous runtime.
#[cfg(test)]
#[must_use]
pub(super) fn start_discovery(
    plugin_host: &Arc<PluginHost>,
    runtime: Handle,
    logger: &Logger,
) -> Option<DiscoveryService> {
    if !plugin_host.has_enabled_matchers() {
        return None;
    }
    start_discovery_with_source(plugin_host, process_source(), runtime, logger)
}

#[cfg(test)]
mod tests {
    use super::start_discovery;
    use std::sync::Arc;

    use crate::logging::{ConsoleSink, Logger, LoggerOptions};
    use crate::plugin::PluginHost;
    use crate::plugin::settings::{PluginSettingsService, SettingsError, SettingsStorage};
    use serde_json::{Map, Value};
    use tokio::runtime::Handle;

    struct DummyStorage;
    impl SettingsStorage for DummyStorage {
        fn load(&self, _plugin_id: &str) -> Result<Map<String, Value>, SettingsError> {
            Ok(Map::new())
        }
        fn store(
            &self,
            _plugin_id: &str,
            _values: &Map<String, Value>,
        ) -> Result<(), SettingsError> {
            Ok(())
        }
    }

    struct SilentConsole;
    impl ConsoleSink for SilentConsole {
        fn is_tty(&self) -> bool {
            false
        }
        fn write_log(&self, _text: &str) -> std::io::Result<()> {
            Ok(())
        }
        fn clear_progress(&self, _lines: usize) -> std::io::Result<()> {
            Ok(())
        }
        fn write_progress(&self, _text: &str) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn test_host(runtime: Handle) -> (tempfile::TempDir, Logger, Arc<PluginHost>) {
        let log_dir = tempfile::tempdir().unwrap();
        let logger = Logger::new(
            log_dir.path(),
            LoggerOptions {
                version: "0.1.0".to_owned(),
                debug_log: false,
                queue_capacity: 64,
            },
            Arc::new(SilentConsole),
        )
        .unwrap();
        let settings = Arc::new(PluginSettingsService::new(Arc::new(DummyStorage)));
        let host = PluginHost::new(logger.clone(), settings, runtime);
        (log_dir, logger, host)
    }

    /// No enabled matcher means no source or discovery thread is needed.
    #[test]
    fn no_enabled_matchers_starts_no_discovery_thread() {
        let runtime = tokio::runtime::Runtime::new().expect("building a Tokio runtime");
        let _enter = runtime.enter();
        let (_log_dir, logger, host) = test_host(runtime.handle().clone());
        assert!(!host.has_enabled_matchers());
        assert!(
            start_discovery(&host, runtime.handle().clone(), &logger).is_none(),
            "no plugin registered a [match] table, so discovery must not start"
        );
    }

    #[cfg(feature = "test-harness")]
    #[test]
    fn isolated_target_is_reported_only_until_its_process_exits() {
        use super::{IsolatedSource, ProcessSource};
        use std::ffi::OsStr;
        use std::process::{Child, Command, Stdio};

        struct ChildGuard(Child);
        impl Drop for ChildGuard {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = vosu_proptest::wait::child(&mut self.0);
            }
        }

        #[cfg(target_os = "linux")]
        let (program, args) = ("/bin/sh", ["-c", "read _"]);
        #[cfg(windows)]
        let (program, args) = ("cmd.exe", ["/D", "/K"]);
        let mut child = ChildGuard(
            Command::new(program)
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let pid = child.0.id();
        let path = std::env::current_exe()
            .unwrap()
            .with_file_name("supplied-fixture.exe");
        let source =
            IsolatedSource::from_value(OsStr::new(&serde_json::json!([[pid, path]]).to_string()));
        let records = source.enumerate().unwrap();
        assert_eq!(records.len(), 1);
        let record = source.inspect(pid).unwrap().unwrap();
        assert_eq!(record.pid, pid);
        assert_eq!(record.name, "supplied-fixture.exe");
        assert_eq!(record.path, path.to_str().unwrap());
        assert_eq!(record.argv, Some(vec![record.path.clone()]));
        assert_eq!(record.start_time, 1);

        child.0.kill().unwrap();
        vosu_proptest::wait::child(&mut child.0).unwrap();
        assert!(source.enumerate().unwrap().is_empty());
        assert!(source.inspect(pid).unwrap().is_none());
    }

    /// Linux integration test (test-harness): a real testkit session
    /// plugin with a `[match]` table against a real spawned child
    /// process, driven through this unit's own `start_discovery` (not a
    /// hand-built `DiscoveryService`/`ProcessSource` pair, unlike
    /// `vosu-core`'s own discovery/`linux_source` unit tests — this test
    /// exists specifically to prove the *wiring*, already covered
    /// in isolation there) — proving discovery actually runs, and that
    /// stopping it before `PluginHost::destroy_all` (this wiring's own
    /// documented shutdown order, `lifecycle.rs`) does not hang or panic.
    #[cfg(all(feature = "test-harness", target_os = "linux"))]
    mod real_child_process {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::sync::mpsc::Receiver;
        use std::time::Duration;

        use crate::plugin::{BundledPlugin, PluginInstanceId, load_bundled};
        use vosu_plugin_testkit::session::{self, SessionEvent, SessionPluginConfig};

        use super::{start_discovery, test_host};

        const RECV_TIMEOUT: Duration = Duration::from_secs(10);

        fn unique_comm() -> String {
            static COUNTER: AtomicU32 = AtomicU32::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            // "rt" + up to 7 pid digits + '-' + up to 3 counter digits <= 13 bytes.
            format!("rt{}-{n}", std::process::id() % 10_000_000)
        }

        /// Copies `/bin/sh` to `comm`, so the spawned child's `comm` is
        /// `comm`. Not a copy of `sleep`: Ubuntu's uutils coreutils is one
        /// multi-call binary that checks its executable name and exits at
        /// once under any other name. The copy runs `read` on a piped stdin,
        /// so it lives until killed.
        fn renamed_shell(dir: &std::path::Path, comm: &str) -> std::path::PathBuf {
            let dest = dir.join(comm);
            std::fs::copy("/bin/sh", &dest).expect("copying /bin/sh for a renamed test child");
            let mut permissions = std::fs::metadata(&dest).unwrap().permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&dest, permissions).unwrap();
            dest
        }

        struct ChildGuard(std::process::Child);
        impl Drop for ChildGuard {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = vosu_proptest::wait::child(&mut self.0);
            }
        }

        fn expect_event(
            events: &Receiver<SessionEvent>,
            matches: impl Fn(&SessionEvent) -> bool,
        ) -> SessionEvent {
            let deadline = std::time::Instant::now() + RECV_TIMEOUT;
            loop {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(
                    remaining > Duration::ZERO,
                    "timed out waiting for a matching session event"
                );
                let event = events
                    .recv_timeout(remaining)
                    .expect("channel closed before a matching event arrived");
                if matches(&event) {
                    return event;
                }
            }
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn discovery_runs_and_is_stopped_before_destroy_all() {
            let runtime = tokio::runtime::Handle::current();
            let (_log_dir, logger, host) = test_host(runtime.clone());

            let comm = unique_comm();
            let events = session::register_with_config(
                format!("vosu.testkit.{comm}"),
                SessionPluginConfig::default(),
            );
            let manifest = format!(
                "kind='plugin'\nmanifest_version=1\nid='vosu.testkit.{comm}'\nname='vosu.testkit.{comm}'\nversion='0.1.0'\nhost='>=2.0.0-alpha.1, <3.0.0'\nabi_version=1\nruntime='in-process'\n\n[match]\nprocess_names=['{comm}']\ncomm_hints=['{comm}']\n[[provides]]\nid='game:fixture'\nversion='*'\n"
            );
            let loaded = load_bundled(
                &semver::Version::parse("2.0.0-alpha.1").unwrap(),
                &crate::plugin::ValidationSnapshot::default(),
                &[BundledPlugin {
                    manifest: &manifest,
                    settings_schema: None,
                    namespace_schemas: &[],
                    action_schemas: &[],
                    vtable: session::vosu_plugin_vtable,
                }],
            )
            .expect("loading the session testkit plugin");
            let data_dir = tempfile::tempdir().unwrap();
            host.create_instance(
                PluginInstanceId::new(0),
                &loaded[0],
                data_dir.path().to_path_buf(),
                None,
            )
            .expect("creating the session testkit instance");

            let bin_dir = tempfile::tempdir().unwrap();
            let binary = renamed_shell(bin_dir.path(), &comm);
            let mut child = ChildGuard(
                std::process::Command::new(&binary)
                    .args(["-c", "read _"])
                    .stdin(std::process::Stdio::piped())
                    .spawn()
                    .expect("spawning the renamed shell child"),
            );
            let pid = child.0.id();

            assert!(host.has_enabled_matchers());
            let discovery = start_discovery(&host, runtime, &logger)
                .expect("a registered [match] table must start discovery");

            let attached = match expect_event(
                &events,
                |event| matches!(event, SessionEvent::Attached(attached) if attached.pid == pid),
            ) {
                SessionEvent::Attached(attached) => attached,
                _ => unreachable!("expect_event's own predicate only matches Attached"),
            };
            assert_eq!(
                attached.pid, pid,
                "the production start_discovery wiring must attach the spawned child"
            );

            child.0.kill().expect("killing the test child");
            vosu_proptest::wait::child(&mut child.0).expect("reaping the test child");
            drop(child);

            // Shutdown order this wiring documents (`lifecycle.rs`):
            // discovery stops first, then plugins are destroyed. Run it
            // here and prove neither step hangs or panics.
            discovery.stop();
            host.destroy_all(Duration::from_secs(5));
        }

        /// P1 end-to-end: a manifest whose `[match]` table has only
        /// `process_names` (the §8 manifest example's own shape) and an
        /// empty `comm_hints` must still attach a real spawned child
        /// through the production Linux pre-filter wiring
        /// (`MatcherEngine::prefilter`/`ProcessSource::set_prefilter`,
        /// which production's CN_PROC/kernel path consults before any
        /// userspace match ever runs) -- not just the synthetic-source
        /// unit coverage in `vosu-core`'s own `discovery`/`linux_source`
        /// tests. Before the P1 fix an empty `comm_hints` left the
        /// pre-filter matching nothing, so this process would never have
        /// been read at all.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn discovery_attaches_via_process_names_without_comm_hints() {
            let runtime = tokio::runtime::Handle::current();
            let (_log_dir, logger, host) = test_host(runtime.clone());

            let comm = unique_comm();
            let events = session::register_with_config(
                format!("vosu.testkit.{comm}"),
                SessionPluginConfig::default(),
            );
            let manifest = format!(
                "kind='plugin'\nmanifest_version=1\nid='vosu.testkit.{comm}'\nname='vosu.testkit.{comm}'\nversion='0.1.0'\nhost='>=2.0.0-alpha.1, <3.0.0'\nabi_version=1\nruntime='in-process'\n\n[match]\nprocess_names=['{comm}']\ncomm_hints=[]\n[[provides]]\nid='game:fixture'\nversion='*'\n"
            );
            let loaded = load_bundled(
                &semver::Version::parse("2.0.0-alpha.1").unwrap(),
                &crate::plugin::ValidationSnapshot::default(),
                &[BundledPlugin {
                    manifest: &manifest,
                    settings_schema: None,
                    namespace_schemas: &[],
                    action_schemas: &[],
                    vtable: session::vosu_plugin_vtable,
                }],
            )
            .expect("loading the session testkit plugin");
            let data_dir = tempfile::tempdir().unwrap();
            host.create_instance(
                PluginInstanceId::new(0),
                &loaded[0],
                data_dir.path().to_path_buf(),
                None,
            )
            .expect("creating the session testkit instance");

            let bin_dir = tempfile::tempdir().unwrap();
            let binary = renamed_shell(bin_dir.path(), &comm);
            let mut child = ChildGuard(
                std::process::Command::new(&binary)
                    .args(["-c", "read _"])
                    .stdin(std::process::Stdio::piped())
                    .spawn()
                    .expect("spawning the renamed shell child"),
            );
            let pid = child.0.id();

            assert!(host.has_enabled_matchers());
            let discovery = start_discovery(&host, runtime, &logger)
                .expect("a registered [match] table must start discovery");

            let attached = match expect_event(
                &events,
                |event| matches!(event, SessionEvent::Attached(attached) if attached.pid == pid),
            ) {
                SessionEvent::Attached(attached) => attached,
                _ => unreachable!("expect_event's own predicate only matches Attached"),
            };
            assert_eq!(
                attached.pid, pid,
                "process_names alone (no comm_hints) must still widen the pre-filter to this child"
            );

            child.0.kill().expect("killing the test child");
            vosu_proptest::wait::child(&mut child.0).expect("reaping the test child");
            drop(child);

            discovery.stop();
            host.destroy_all(Duration::from_secs(5));
        }
    }

    /// Windows integration test (test-harness): mirrors the Linux
    /// `real_child_process` module above, but against the real
    /// `WindowsProcessSource` (`platform_process_source`, `#[cfg(windows)]`)
    /// instead of a synthetic `ProcessSource`. Proves the checklist items
    /// `vosu-core`'s own synthetic `windows_source` unit tests cannot: a
    /// real spawned, uniquely renamed child is attached through
    /// `start_discovery`'s production wiring, detaches when it exits, and
    /// a restart under a brand-new pid produces a fresh attach rather than
    /// being folded into the old session.
    #[cfg(all(feature = "test-harness", windows))]
    mod real_child_process {
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::sync::mpsc::Receiver;
        use std::time::Duration;

        use crate::plugin::{BundledPlugin, PluginInstanceId, load_bundled};
        use vosu_plugin_testkit::session::{self, SessionEvent, SessionPluginConfig};

        use super::{start_discovery, test_host};

        const RECV_TIMEOUT: Duration = Duration::from_secs(20);

        fn unique_name() -> String {
            static COUNTER: AtomicU32 = AtomicU32::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            format!("rt{}-{n}.exe", std::process::id() % 1_000_000)
        }

        fn cmd_source() -> std::path::PathBuf {
            std::env::var_os("ComSpec")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows\System32\cmd.exe"))
        }

        /// Copies `cmd.exe` to `name` under `dir` and spawns it running a
        /// ~60s `ping`, so the real process list carries this test's own
        /// chosen image name instead of a shared `cmd.exe`.
        fn spawn_renamed(dir: &std::path::Path, name: &str) -> std::process::Child {
            let dest = dir.join(name);
            std::fs::copy(cmd_source(), &dest).expect("copying cmd.exe for a renamed test child");
            std::process::Command::new(&dest)
                .args(["/C", "ping", "-n", "60", "127.0.0.1"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("spawning the renamed test child")
        }

        struct ChildGuard(std::process::Child);
        impl Drop for ChildGuard {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = vosu_proptest::wait::child(&mut self.0);
            }
        }

        fn expect_event(
            events: &Receiver<SessionEvent>,
            matches: impl Fn(&SessionEvent) -> bool,
        ) -> SessionEvent {
            let deadline = std::time::Instant::now() + RECV_TIMEOUT;
            loop {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(
                    remaining > Duration::ZERO,
                    "timed out waiting for a matching session event"
                );
                let event = events
                    .recv_timeout(remaining)
                    .expect("channel closed before a matching event arrived");
                if matches(&event) {
                    return event;
                }
            }
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn discovery_attaches_detaches_and_reattaches_a_restarted_child() {
            let runtime = tokio::runtime::Handle::current();
            let (_log_dir, logger, host) = test_host(runtime.clone());

            let name = unique_name();
            let events = session::register_with_config(
                format!("vosu.testkit.{name}"),
                SessionPluginConfig::default(),
            );
            let manifest = format!(
                "kind='plugin'\nmanifest_version=1\nid='vosu.testkit.{name}'\nname='vosu.testkit.{name}'\nversion='0.1.0'\nhost='>=2.0.0-alpha.1, <3.0.0'\nabi_version=1\nruntime='in-process'\n\n[match]\nprocess_names=['{name}']\n[[provides]]\nid='game:fixture'\nversion='*'\n"
            );
            let loaded = load_bundled(
                &semver::Version::parse("2.0.0-alpha.1").unwrap(),
                &crate::plugin::ValidationSnapshot::default(),
                &[BundledPlugin {
                    manifest: &manifest,
                    settings_schema: None,
                    namespace_schemas: &[],
                    action_schemas: &[],
                    vtable: session::vosu_plugin_vtable,
                }],
            )
            .expect("loading the session testkit plugin");
            let data_dir = tempfile::tempdir().unwrap();
            host.create_instance(
                PluginInstanceId::new(0),
                &loaded[0],
                data_dir.path().to_path_buf(),
                None,
            )
            .expect("creating the session testkit instance");

            let bin_dir = tempfile::tempdir().unwrap();
            let mut child = ChildGuard(spawn_renamed(bin_dir.path(), &name));
            let pid = child.0.id();

            assert!(host.has_enabled_matchers());
            let discovery = start_discovery(&host, runtime.clone(), &logger)
                .expect("a registered [match] table must start discovery");

            let attached = match expect_event(
                &events,
                |event| matches!(event, SessionEvent::Attached(attached) if attached.pid == pid),
            ) {
                SessionEvent::Attached(attached) => attached,
                _ => unreachable!("expect_event's own predicate only matches Attached"),
            };
            assert_eq!(
                attached.pid, pid,
                "the real WindowsProcessSource must attach the spawned child"
            );

            child.0.kill().expect("killing the first test child");
            vosu_proptest::wait::child(&mut child.0).expect("reaping the first test child");

            expect_event(
                &events,
                |event| matches!(event, SessionEvent::Detached(detached) if detached.handle == attached.handle),
            );

            // Restart under a new pid: respawn the same renamed binary.
            let mut second = ChildGuard(spawn_renamed(bin_dir.path(), &name));
            let second_pid = second.0.id();
            assert_ne!(
                second_pid, pid,
                "the OS must hand out a different pid for the restart"
            );

            let reattached = match expect_event(
                &events,
                |event| matches!(event, SessionEvent::Attached(attached) if attached.pid == second_pid),
            ) {
                SessionEvent::Attached(attached) => attached,
                _ => unreachable!("expect_event's own predicate only matches Attached"),
            };
            assert_eq!(
                reattached.pid, second_pid,
                "the restarted child under a new pid must be freshly attached"
            );

            second.0.kill().expect("killing the second test child");
            vosu_proptest::wait::child(&mut second.0).expect("reaping the second test child");
            drop(second);
            drop(child);

            discovery.stop();
            host.destroy_all(Duration::from_secs(5));
        }
    }
}

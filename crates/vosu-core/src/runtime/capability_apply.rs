//! Applying capabilities granted by `vosu --setup` to the running daemon
//! (Linux, ADR 0028).
//!
//! File capabilities take effect only at exec, so a grant reaches this
//! process through an in-place re-exec of its own executable: an orderly
//! shutdown that keeps the listening sockets, then `execve` of
//! `/proc/self/exe`. The process ID, its service manager's view and every
//! queued connection survive; overlays and dashboards reconnect. This
//! module decides whether that re-exec gains anything and owns the
//! single-flight restart request.

use std::{
    io,
    net::SocketAddr,
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

use serde_json::json;
use tokio_util::sync::CancellationToken;
use vosu_sys::platform::reexec::{
    CAP_SYS_PTRACE, CapabilitySnapshot, FileCapabilities, capability_bit,
};

/// The capability state an apply decision reads; production reads the
/// kernel, tests inject a fake.
pub(crate) trait CapabilityProbe: Send + Sync {
    fn snapshot(&self) -> io::Result<CapabilitySnapshot>;
}

pub(crate) struct NativeCapabilityProbe;

impl CapabilityProbe for NativeCapabilityProbe {
    fn snapshot(&self) -> io::Result<CapabilitySnapshot> {
        vosu_sys::platform::reexec::capability_snapshot()
    }
}

/// `VOSU_TEST_CAPABILITIES=grantable` (debug test-harness builds only): the
/// executable grants CAP_SYS_PTRACE that this process lacks, so an apply
/// request performs a real in-place re-exec without real capabilities.
pub(crate) const TEST_CAPABILITIES_ENV: &str = "VOSU_TEST_CAPABILITIES";

pub(crate) struct GrantableTestProbe;

impl CapabilityProbe for GrantableTestProbe {
    fn snapshot(&self) -> io::Result<CapabilitySnapshot> {
        Ok(CapabilitySnapshot {
            effective: 0,
            bounding: u64::MAX,
            no_new_privs: false,
            file: Some(FileCapabilities {
                permitted: capability_bit(CAP_SYS_PTRACE),
                effective: true,
            }),
            nosuid: false,
        })
    }
}

/// Selects the probe for this daemon; the test probe is rejected outside a
/// debug test-harness build, like the other test-only switches.
pub(crate) fn probe_from_env(
    value: Option<&std::ffi::OsStr>,
) -> io::Result<Arc<dyn CapabilityProbe>> {
    match value {
        None => Ok(Arc::new(NativeCapabilityProbe)),
        Some(value)
            if cfg!(all(feature = "test-harness", debug_assertions)) && value == "grantable" =>
        {
            Ok(Arc::new(GrantableTestProbe))
        }
        Some(_) => Err(io::Error::other(format!(
            "{TEST_CAPABILITIES_ENV} requires a debug build with test-harness and the value `grantable`"
        ))),
    }
}

/// Why a granted capability cannot reach this process by re-exec; a normal
/// restart would not reach it either.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Blocker {
    NoNewPrivileges,
    NoSuidMount,
    BoundingSet,
}

impl Blocker {
    fn message(self) -> &'static str {
        match self {
            Self::NoNewPrivileges => {
                "vosu runs with no_new_privs (a sandbox or a service manager's NoNewPrivileges= setting), so the kernel ignores the executable's capabilities; start vosu outside it"
            }
            Self::NoSuidMount => {
                "vosu's executable is on a filesystem mounted nosuid, which ignores file capabilities; move vosu to another filesystem and run vosu --setup there"
            }
            Self::BoundingSet => {
                "CAP_SYS_PTRACE is outside this process's capability bounding set (a container or service sandbox); start vosu outside it"
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Decision {
    /// This process already uses everything the executable grants.
    AlreadyEffective,
    /// The executable grants no CAP_SYS_PTRACE (setup has not run on this
    /// executable, or it was removed).
    NotGranted,
    Blocked(Blocker),
    /// An exec would add `gained` to the effective set.
    Restart {
        gained: u64,
    },
}

pub(crate) fn decide(snapshot: &CapabilitySnapshot) -> Decision {
    let ptrace = capability_bit(CAP_SYS_PTRACE);
    let has_ptrace = snapshot.effective & ptrace != 0;
    let Some(file) = snapshot
        .file
        .filter(|file| file.effective && file.permitted & ptrace != 0)
    else {
        return if has_ptrace {
            Decision::AlreadyEffective
        } else {
            Decision::NotGranted
        };
    };
    if !has_ptrace && snapshot.bounding & ptrace == 0 {
        return Decision::Blocked(Blocker::BoundingSet);
    }
    let gained = file.permitted & snapshot.bounding & !snapshot.effective;
    if gained == 0 {
        return Decision::AlreadyEffective;
    }
    if snapshot.no_new_privs {
        return Decision::Blocked(Blocker::NoNewPrivileges);
    }
    if snapshot.nosuid {
        return Decision::Blocked(Blocker::NoSuidMount);
    }
    Decision::Restart { gained }
}

/// What an apply request did, as reported to `vosu --setup` and the
/// dashboard.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ApplyOutcome {
    Restarting,
    AlreadyEffective,
    NotGranted,
    Blocked(Blocker),
    /// The daemon is already stopping (quit or an update), so it cannot
    /// restart in place; it starts with the new permissions next time.
    ShuttingDown,
    Failed(String),
}

impl ApplyOutcome {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::Restarting => "restarting",
            Self::AlreadyEffective => "already_effective",
            Self::NotGranted => "not_granted",
            Self::Blocked(_) => "blocked",
            Self::ShuttingDown => "shutting_down",
            Self::Failed(_) => "failed",
        }
    }

    pub(crate) fn message(&self) -> String {
        match self {
            Self::Restarting => {
                "vosu is restarting in place to use the new permissions; overlays reconnect on their own".into()
            }
            Self::AlreadyEffective => "vosu already uses these permissions".into(),
            Self::NotGranted => {
                "this vosu executable has no memory-reading permission; run `vosu --setup` with the same executable that is running".into()
            }
            Self::Blocked(blocker) => blocker.message().into(),
            Self::ShuttingDown => {
                "vosu is already stopping; it starts with the new permissions next time".into()
            }
            Self::Failed(error) => format!("could not inspect capabilities: {error}"),
        }
    }
}

/// The single restart this process may perform, and the listeners the
/// next image inherits.
#[derive(Default)]
pub(crate) struct RestartRequest {
    requested: AtomicBool,
    listeners: Mutex<Option<Vec<(SocketAddr, OwnedFd)>>>,
}

impl RestartRequest {
    /// Whether the restart began (its shutdown is underway).
    pub(crate) fn fired(&self) -> bool {
        self.listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    /// The listeners to hand over when a restart was fired.
    pub(crate) fn take(&self) -> Option<Vec<(SocketAddr, OwnedFd)>> {
        self.listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

/// Begins the claimed restart: captures the listeners, then starts the
/// ordinary shutdown that ends in the exec instead of an exit.
pub(crate) struct RestartTrigger {
    request: Arc<RestartRequest>,
    shutdown: CancellationToken,
    capture: fn() -> Vec<(SocketAddr, OwnedFd)>,
}

impl RestartTrigger {
    pub(crate) fn fire(self) {
        *self
            .request
            .listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some((self.capture)());
        self.shutdown.cancel();
    }
}

pub(crate) struct CapabilityApplier {
    probe: Arc<dyn CapabilityProbe>,
    shutdown: CancellationToken,
    request: Arc<RestartRequest>,
    capture: fn() -> Vec<(SocketAddr, OwnedFd)>,
}

impl CapabilityApplier {
    pub(crate) fn new(
        probe: Arc<dyn CapabilityProbe>,
        shutdown: CancellationToken,
        request: Arc<RestartRequest>,
    ) -> Self {
        Self::with_capture(
            probe,
            shutdown,
            request,
            crate::server::runtime::handoff::capture,
        )
    }

    pub(crate) fn with_capture(
        probe: Arc<dyn CapabilityProbe>,
        shutdown: CancellationToken,
        request: Arc<RestartRequest>,
        capture: fn() -> Vec<(SocketAddr, OwnedFd)>,
    ) -> Self {
        Self {
            probe,
            shutdown,
            request,
            capture,
        }
    }

    /// Whether this process holds CAP_SYS_PTRACE now.
    pub(crate) fn ptrace_effective(&self) -> bool {
        self.probe
            .snapshot()
            .is_ok_and(|snapshot| snapshot.effective & capability_bit(CAP_SYS_PTRACE) != 0)
    }

    /// Evaluates the executable's grant; a restart is claimed at most once
    /// and begins only when the returned trigger fires, after the caller has
    /// answered.
    pub(crate) fn request(&self) -> (ApplyOutcome, Option<RestartTrigger>) {
        if self.request.requested.load(Ordering::Acquire) {
            return (ApplyOutcome::Restarting, None);
        }
        if self.shutdown.is_cancelled() {
            return (ApplyOutcome::ShuttingDown, None);
        }
        let decision = match self.probe.snapshot() {
            Ok(snapshot) => decide(&snapshot),
            Err(error) => return (ApplyOutcome::Failed(error.to_string()), None),
        };
        match decision {
            Decision::AlreadyEffective => (ApplyOutcome::AlreadyEffective, None),
            Decision::NotGranted => (ApplyOutcome::NotGranted, None),
            Decision::Blocked(blocker) => (ApplyOutcome::Blocked(blocker), None),
            Decision::Restart { .. } => {
                if self.request.requested.swap(true, Ordering::AcqRel) {
                    return (ApplyOutcome::Restarting, None);
                }
                (
                    ApplyOutcome::Restarting,
                    Some(RestartTrigger {
                        request: Arc::clone(&self.request),
                        shutdown: self.shutdown.clone(),
                        capture: self.capture,
                    }),
                )
            }
        }
    }
}

/// The daemon's half of ADR 0028, owned by `ProductionRuntime`.
pub(crate) struct LiveSetup {
    pub(crate) probe: Arc<dyn CapabilityProbe>,
    pub(crate) restart: Arc<RestartRequest>,
    /// In-place re-execs this process went through; 0 for a fresh start.
    pub(crate) generation: u64,
    pub(crate) control: tokio::sync::Mutex<Option<super::control::ControlServer>>,
}

impl Default for LiveSetup {
    fn default() -> Self {
        Self {
            probe: Arc::new(NativeCapabilityProbe),
            restart: Arc::default(),
            generation: 0,
            control: tokio::sync::Mutex::new(None),
        }
    }
}

impl LiveSetup {
    pub(crate) fn restarted_in_place(&self) -> bool {
        self.generation > 0
    }

    pub(crate) fn applier(&self, shutdown: CancellationToken) -> Arc<CapabilityApplier> {
        Arc::new(CapabilityApplier::new(
            Arc::clone(&self.probe),
            shutdown,
            Arc::clone(&self.restart),
        ))
    }
}

/// `POST /api/setup/capabilities`: runs setup with the operating system's
/// authentication prompt, then applies the grant to this daemon.
pub(crate) struct RuntimeCapabilitySetup {
    applier: Arc<CapabilityApplier>,
    executable: PathBuf,
    install: fn(&Path) -> io::Result<String>,
    /// One authentication prompt at a time.
    busy: Arc<tokio::sync::Mutex<()>>,
}

impl RuntimeCapabilitySetup {
    pub(crate) fn new(applier: Arc<CapabilityApplier>, executable: PathBuf) -> Self {
        Self::with_install(
            applier,
            executable,
            vosu_sys::platform::install_supported_capabilities_captured,
        )
    }

    pub(crate) fn with_install(
        applier: Arc<CapabilityApplier>,
        executable: PathBuf,
        install: fn(&Path) -> io::Result<String>,
    ) -> Self {
        Self {
            applier,
            executable,
            install,
            busy: Arc::default(),
        }
    }
}

fn grant_error(error: impl std::fmt::Display) -> crate::server::service::CapabilityGrant {
    crate::server::service::CapabilityGrant {
        body: json!({ "error": error.to_string() }),
        restart: None,
    }
}

impl crate::server::service::CapabilitySetupRoute for RuntimeCapabilitySetup {
    fn grant(
        &self,
    ) -> crate::server::routes::ProviderFuture<'_, crate::server::service::CapabilityGrant> {
        Box::pin(async move {
            let Ok(prompt) = Arc::clone(&self.busy).try_lock_owned() else {
                return grant_error("vosu is already waiting for you to authenticate");
            };
            let applier = Arc::clone(&self.applier);
            let executable = self.executable.clone();
            let install = self.install;
            let (answer, answered) = tokio::sync::oneshot::channel();
            // Finish setup even when the page goes away while the prompt is
            // open, so a granted permission is still applied.
            tokio::spawn(async move {
                let _prompt = prompt;
                let grant = match tokio::task::spawn_blocking(move || install(&executable)).await {
                    Ok(Ok(report)) => {
                        let (outcome, trigger) = applier.request();
                        crate::server::service::CapabilityGrant {
                            body: json!({
                                "status": outcome.code(),
                                "message": outcome.message(),
                                "report": report.trim(),
                            }),
                            restart: trigger.map(|trigger| {
                                crate::server::service::DeferredUpdateTrigger::new(move || {
                                    trigger.fire();
                                })
                            }),
                        }
                    }
                    Ok(Err(error)) => grant_error(error),
                    Err(error) => grant_error(format!("setup task failed: {error}")),
                };
                if let Err(unsent) = answer.send(grant)
                    && let Some(restart) = unsent.restart
                {
                    restart.fire();
                }
            });
            answered
                .await
                .unwrap_or_else(|_| grant_error("setup task stopped"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vosu_sys::platform::reexec::{CAP_BPF, CAP_PERFMON};

    const PTRACE: u64 = capability_bit(CAP_SYS_PTRACE);
    const BPF: u64 = capability_bit(CAP_BPF) | capability_bit(CAP_PERFMON);

    fn snapshot(effective: u64, file: Option<(u64, bool)>) -> CapabilitySnapshot {
        CapabilitySnapshot {
            effective,
            bounding: u64::MAX,
            no_new_privs: false,
            file: file.map(|(permitted, effective)| FileCapabilities {
                permitted,
                effective,
            }),
            nosuid: false,
        }
    }

    #[test]
    fn decision_restarts_only_when_an_exec_adds_capabilities() {
        assert_eq!(
            decide(&snapshot(0, Some((PTRACE, true)))),
            Decision::Restart { gained: PTRACE }
        );
        // An upgraded grant (eBPF became available) restarts a process that
        // already reads memory.
        assert_eq!(
            decide(&snapshot(PTRACE, Some((PTRACE | BPF, true)))),
            Decision::Restart { gained: BPF }
        );
        assert_eq!(
            decide(&snapshot(PTRACE | BPF, Some((PTRACE | BPF, true)))),
            Decision::AlreadyEffective
        );
        // A narrowed grant cannot be "applied" by gaining nothing.
        assert_eq!(
            decide(&snapshot(PTRACE | BPF, Some((PTRACE, true)))),
            Decision::AlreadyEffective
        );
        assert_eq!(decide(&snapshot(0, None)), Decision::NotGranted);
        assert_eq!(decide(&snapshot(PTRACE, None)), Decision::AlreadyEffective);
        // Without the effective flag, an exec would leave CAP_SYS_PTRACE
        // permitted but unused by a capability-unaware program.
        assert_eq!(
            decide(&snapshot(0, Some((PTRACE, false)))),
            Decision::NotGranted
        );
    }

    #[test]
    fn decision_reports_what_keeps_an_exec_from_gaining_capabilities() {
        let mut sandboxed = snapshot(0, Some((PTRACE, true)));
        sandboxed.no_new_privs = true;
        assert_eq!(
            decide(&sandboxed),
            Decision::Blocked(Blocker::NoNewPrivileges)
        );
        let mut nosuid = snapshot(0, Some((PTRACE, true)));
        nosuid.nosuid = true;
        assert_eq!(decide(&nosuid), Decision::Blocked(Blocker::NoSuidMount));
        let mut bounded = snapshot(0, Some((PTRACE | BPF, true)));
        bounded.bounding = BPF;
        assert_eq!(decide(&bounded), Decision::Blocked(Blocker::BoundingSet));
    }

    struct FixedProbe(CapabilitySnapshot);

    impl CapabilityProbe for FixedProbe {
        fn snapshot(&self) -> io::Result<CapabilitySnapshot> {
            Ok(self.0)
        }
    }

    fn fixed_applier(
        probe: CapabilitySnapshot,
    ) -> (CapabilityApplier, CancellationToken, Arc<RestartRequest>) {
        let shutdown = CancellationToken::new();
        let request = Arc::new(RestartRequest::default());
        let applier = CapabilityApplier::with_capture(
            Arc::new(FixedProbe(probe)),
            shutdown.clone(),
            Arc::clone(&request),
            Vec::new,
        );
        (applier, shutdown, request)
    }

    #[test]
    fn restart_is_claimed_once_and_begins_only_when_fired() {
        let (applier, shutdown, request) = fixed_applier(snapshot(0, Some((PTRACE, true))));
        let (outcome, trigger) = applier.request();
        assert_eq!(outcome, ApplyOutcome::Restarting);
        assert!(!shutdown.is_cancelled(), "answer before shutting down");
        assert!(request.take().is_none());
        let (again, second) = applier.request();
        assert_eq!(again, ApplyOutcome::Restarting);
        assert!(second.is_none(), "a second request must not restart twice");
        trigger.expect("restart trigger").fire();
        assert!(shutdown.is_cancelled());
        assert_eq!(request.take().map(|listeners| listeners.len()), Some(0));
    }

    #[test]
    fn stopping_or_already_capable_daemons_do_not_restart() {
        let (applier, shutdown, request) = fixed_applier(snapshot(0, Some((PTRACE, true))));
        shutdown.cancel();
        let (outcome, trigger) = applier.request();
        assert_eq!(outcome, ApplyOutcome::ShuttingDown);
        assert!(trigger.is_none());
        assert!(request.take().is_none());

        let (applier, shutdown, _) = fixed_applier(snapshot(PTRACE, Some((PTRACE, true))));
        assert_eq!(applier.request().0, ApplyOutcome::AlreadyEffective);
        assert!(applier.ptrace_effective());
        assert!(!shutdown.is_cancelled());
    }

    #[test]
    fn test_probe_is_refused_outside_debug_test_harness_builds() {
        assert!(probe_from_env(None).is_ok());
        let enabled = cfg!(all(feature = "test-harness", debug_assertions));
        assert_eq!(probe_from_env(Some("grantable".as_ref())).is_ok(), enabled);
        assert!(probe_from_env(Some("other".as_ref())).is_err());
    }

    fn granting(_: &Path) -> io::Result<String> {
        Ok("Applied cap_sys_ptrace=ep to \"/opt/vosu/vosu\".\n".into())
    }

    fn cancelled(_: &Path) -> io::Result<String> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "setup authentication was cancelled; no setup changes were made",
        ))
    }

    #[tokio::test]
    async fn dashboard_grant_reports_setup_and_restarts_only_after_the_answer() {
        use crate::server::service::CapabilitySetupRoute;
        let (applier, shutdown, request) = fixed_applier(snapshot(0, Some((PTRACE, true))));
        let setup = RuntimeCapabilitySetup::with_install(
            Arc::new(applier),
            "/opt/vosu/vosu".into(),
            granting,
        );
        let grant = setup.grant().await;
        assert_eq!(
            grant.body,
            json!({
                "status": "restarting",
                "message": ApplyOutcome::Restarting.message(),
                "report": "Applied cap_sys_ptrace=ep to \"/opt/vosu/vosu\".",
            })
        );
        assert!(
            !shutdown.is_cancelled(),
            "the answer goes out before the restart"
        );
        grant.restart.expect("deferred restart").fire();
        assert!(shutdown.is_cancelled());
        assert!(request.fired());
    }

    #[tokio::test]
    async fn dashboard_grant_reports_a_cancelled_prompt_without_restarting() {
        use crate::server::service::CapabilitySetupRoute;
        let (applier, shutdown, request) = fixed_applier(snapshot(0, Some((PTRACE, true))));
        let setup = RuntimeCapabilitySetup::with_install(
            Arc::new(applier),
            "/opt/vosu/vosu".into(),
            cancelled,
        );
        let grant = setup.grant().await;
        assert_eq!(
            grant.body,
            json!({"error": "setup authentication was cancelled; no setup changes were made"})
        );
        assert!(grant.restart.is_none());
        assert!(!shutdown.is_cancelled());
        assert!(!request.fired());
        let busy = setup.busy.clone().try_lock_owned().unwrap();
        assert_eq!(
            setup.grant().await.body,
            json!({"error": "vosu is already waiting for you to authenticate"})
        );
        drop(busy);
    }
}

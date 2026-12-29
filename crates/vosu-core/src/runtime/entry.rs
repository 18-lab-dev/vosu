//! Process entrypoints (`run_cli` and `run_daemon`) separated from
//! `ProductionRuntime`'s lifecycle hooks to keep both modules concise.

use super::*;

use super::signals::run_signal_cancellation;

/// Runs the daemon for `bundle` with the real process environment and
/// command line.
pub async fn run_cli(bundle: &'static Bundle) -> io::Result<()> {
    let raw_args: Vec<OsString> = env::args_os().collect();
    match super::cli::classify_command_invocation(&raw_args) {
        super::cli::CommandInvocation::RunDaemon => {}
        super::cli::CommandInvocation::Command(command) => {
            return super::cli::run_command(command, bundle).await;
        }
        super::cli::CommandInvocation::InvalidInput => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid command arguments; see vosu --help",
            ));
        }
    }
    let detached_gui_console = vosu_sys::platform::detach_private_console();
    let mut logs_dir = None;
    let startup_ready = Arc::new(AtomicBool::new(false));
    #[cfg(target_os = "linux")]
    let (live, exec_args) = (
        LiveStart {
            inheritance: vosu_sys::platform::reexec::take_inheritance(),
            restart: Arc::default(),
        },
        raw_args.clone(),
    );
    #[cfg(target_os = "linux")]
    let (generation, restart) = (
        live.inheritance
            .as_ref()
            .map_or(0, |inherited| inherited.generation),
        Arc::clone(&live.restart),
    );
    #[cfg(not(target_os = "linux"))]
    let live = LiveStart;
    let result = run_daemon(
        bundle,
        raw_args,
        &mut logs_dir,
        Arc::clone(&startup_ready),
        live,
    )
    .await;
    // ADR 0028: the shutdown completed; replace this image with the same
    // executable, whose new file capabilities the kernel applies at exec.
    #[cfg(target_os = "linux")]
    if result.is_ok()
        && let Some(listeners) = restart.take()
    {
        let error = vosu_sys::platform::reexec::reexec(&exec_args, generation + 1, &listeners);
        return Err(io::Error::new(
            error.kind(),
            format!(
                "in-place restart to apply new Linux capabilities failed: {error}; start vosu again"
            ),
        ));
    }
    if detached_gui_console {
        match &result {
            Ok(DaemonExit::Guarded(guard)) => vosu_sys::platform::show_startup_error_dialog(
                "vosu",
                &startup_guard_dialog_message(*guard, logs_dir.as_deref()),
            ),
            Ok(DaemonExit::AlreadyRunningNoDashboard) => {
                vosu_sys::platform::show_startup_info_dialog(
                    "vosu",
                    ALREADY_RUNNING_NO_DASHBOARD_MESSAGE,
                );
            }
            Err(error) if !startup_ready.load(Ordering::Acquire) => {
                vosu_sys::platform::show_startup_error_dialog(
                    "vosu failed to start",
                    &startup_error_dialog_message(error, logs_dir.as_deref()),
                );
            }
            _ => {}
        }
    }
    result.map(|_| ())
}

/// What an in-place restart (ADR 0028) carries into `run_daemon`.
#[cfg(target_os = "linux")]
struct LiveStart {
    inheritance: Option<vosu_sys::platform::reexec::Inheritance>,
    restart: Arc<super::capability_apply::RestartRequest>,
}

#[cfg(not(target_os = "linux"))]
struct LiveStart;

async fn run_daemon(
    bundle: &'static Bundle,
    raw_args: Vec<OsString>,
    logs_dir_out: &mut Option<PathBuf>,
    startup_ready: Arc<AtomicBool>,
    live: LiveStart,
) -> io::Result<DaemonExit> {
    // A7.3: an invalid VOSU_DASHBOARD fails startup before any probe or bind.
    let dashboard_forced_off =
        super::dashboard::forced_off(env::var_os(super::dashboard::ENV).as_deref())?;
    if !cfg!(all(feature = "test-harness", debug_assertions))
        && env::var_os(super::signals::TEST_STOP_FILE_ENV).is_some()
    {
        return Err(io::Error::other(
            "VOSU_TEST_STOP_FILE requires a debug build with test-harness",
        ));
    }
    #[cfg(target_os = "linux")]
    let capability_probe = super::capability_apply::probe_from_env(
        env::var_os(super::capability_apply::TEST_CAPABILITIES_ENV).as_deref(),
    )?;
    #[cfg(target_os = "linux")]
    let (generation, inheritance_warnings) = match live.inheritance {
        Some(inherited) => {
            crate::server::runtime::handoff::install_inherited(inherited.listeners);
            (inherited.generation, inherited.warnings)
        }
        None => (0, Vec::new()),
    };
    #[cfg(target_os = "linux")]
    let restarted_in_place = generation > 0;
    #[cfg(not(target_os = "linux"))]
    let (restarted_in_place, LiveStart) = (false, live);
    let startup_flags = bundle.hosts.startup_flags(&raw_args);
    // `argv` after the executable: the `--plugin`/`--tool` roots' input.
    let args = raw_args.get(1..).unwrap_or_default().to_vec();
    let dev_plugin_dirs = dev_plugins::StartupPlugins::parse(bundle, &args)?;
    let environment = EnvironmentSnapshot::capture();
    let resolver = SnapshotPathResolver {
        executable: env::current_exe()?,
        launch: env::current_dir()?,
        environment: &environment,
    };
    // An archive extraction must not create storage or start update recovery.
    if let Some(guard) = resolver.executable.parent().and_then(|program| {
        crate::app::StartupGuard::detect(&environment, StartupPlatform::CURRENT, program)
    }) {
        eprintln!("{}", startup_guard_dialog_message(guard, None));
        return Ok(DaemonExit::Guarded(guard));
    }
    let channel =
        vosu_sys::platform::BuildChannel::from_version(bundle.version).map_err(io::Error::other)?;
    let role = dispatch_startup_role(raw_args, &NativePlatform)
        .map_err(|error| io::Error::other(error.to_string()))?;
    let ordinary_role = matches!(role, StartupDispatch::Ordinary { .. });
    let startup_readiness = match role {
        StartupDispatch::HelperCompleted => return Ok(DaemonExit::Normal),
        StartupDispatch::Ordinary { .. } => None,
        StartupDispatch::Candidate(readiness) | StartupDispatch::Rollback(readiness) => {
            Some(readiness)
        }
    };
    let paths = Paths::resolve(&resolver, channel)?;
    #[cfg(windows)]
    let windows_storage_notice = ordinary_role
        .then(|| super::startup::windows_storage_notice(&paths, startup_flags.onedrive_bypass))
        .flatten();
    let storage_error = |error: io::Error| {
        #[cfg(windows)]
        if let Some(notice) = &windows_storage_notice {
            return io::Error::new(error.kind(), format!("{notice}\n{error}"));
        }
        error
    };
    paths.initialize().map_err(storage_error)?;
    *logs_dir_out = Some(crate::logging::logs_dir(&paths));
    // Overlap pure read-only startup work (process capability read, `--tool`
    // arg validation, and bundled manifest parsing) with `vosu.toml`'s durable
    // initialization fsyncs while preserving exact error precedence.
    let (storage_result, (capability_warning, dev_tools_result, pre_validated_manifests)) = tokio::join!(
        super::config::initialize_startup_storage(bundle, &paths, channel),
        async {
            #[cfg(target_os = "linux")]
            let capability_warning = ordinary_role
                .then(|| vosu_sys::platform::cap_sys_ptrace_warning(&resolver.executable))
                .flatten();
            #[cfg(not(target_os = "linux"))]
            let capability_warning: Option<String> = None;
            let dev_tools = crate::tools::development_roots(&args);
            let pre_validated = dev_plugins::validate_bundled_ids(bundle, bundle.plugins).ok();
            (capability_warning, dev_tools, pre_validated)
        },
    );
    let (config, settings_store, imported) = storage_result.map_err(storage_error)?;
    let config = Arc::new(config);
    // Read once: a live edit of ENABLE_DASHBOARD needs a restart.
    let dashboard = !dashboard_forced_off && config.current().enable_dashboard;
    // An in-place restart holds its own listeners: probing them would wait
    // on this very process.
    if ordinary_role && dashboard && !restarted_in_place {
        if let Ok(target) = dashboard_listen_target(&config.current())
            && let Some(url) = crate::desktop::existing_dashboard(&target.host, target.port).await
        {
            println!("vosu is already running; opening {url}");
            if let Err(error) = vosu_sys::process_spawn::open_detached(&url) {
                eprintln!("Could not open dashboard: {error}");
            }
            config.shutdown().await?;
            return Ok(DaemonExit::Normal);
        }
    } else if ordinary_role
        && !restarted_in_place
        && let Ok(target) = listen_target(&config.current())
        && crate::desktop::existing_overlay_instance(&target.host, target.port).await
    {
        println!("{ALREADY_RUNNING_NO_DASHBOARD_MESSAGE}");
        config.shutdown().await?;
        return Ok(DaemonExit::AlreadyRunningNoDashboard);
    }
    let startup_decision = StartupDecision::evaluate(
        &startup_flags,
        &config.current(),
        &environment,
        StartupPlatform::CURRENT,
        paths.program(),
    );
    let mut recovery_warning = None;
    let mut updater_warning = None;
    if ordinary_role
        && crate::desktop::update_directory_restriction(paths.program()).is_none()
        && matches!(startup_decision, StartupDecision::Run { .. })
        && let Some(early_exit) = run_startup_update_recovery(
            paths.program(),
            &config,
            &mut recovery_warning,
            &mut updater_warning,
        )
        .await?
    {
        return Ok(early_exit);
    }
    let logger = Logger::new(
        crate::logging::logs_dir(&paths),
        daemon_logger_options(bundle, config.current().debug_log),
        Arc::new(StdoutConsole),
    )?;
    super::tracing_log::install(logger.clone());
    if let Some(warning) = recovery_warning {
        logger.warn(format!(
            "Update recovery was quarantined; continuing for diagnostics: {warning}"
        ));
    }
    logger.info("Starting %vosu%");
    #[cfg(target_os = "linux")]
    {
        if restarted_in_place {
            logger.info(format!(
                "Restarted in place to apply new Linux capabilities (restart {generation})"
            ));
        }
        for warning in inheritance_warnings {
            logger.warn(warning);
        }
    }
    #[cfg(windows)]
    if let Some(notice) = &windows_storage_notice {
        logger.info(notice.clone());
    }
    if let Some(warning) = &capability_warning {
        logger.warn(warning.clone());
    }
    if let Some(info) = imported.info {
        logger.info(info);
    }
    if let Some(warning) = &imported.warning {
        logger.warn(warning.clone());
    }
    for warning in config.warnings() {
        logger.warn(warning.clone());
    }

    let current = config.current();
    // Resolve development roots and listener origins before starting async
    // startup I/O so invalid CLI/config inputs fail without side effects.
    let dev_tools = dev_tools_result?;
    let origins = crate::server::origins::Origins::new(
        crate::desktop::dashboard_url(&current.server_ip, listen_target(&current)?.port),
        crate::desktop::dashboard_url(
            &current.dashboard_ip,
            dashboard_listen_target(&current)?.port,
        ),
    )?;
    let origins = Arc::new(if dashboard {
        origins
    } else {
        origins.without_dashboard()
    });
    // Start `resource-secret` open/create (fsync I/O) early so it overlaps with
    // login reconciliation and service setup.
    let resources_task = tokio::spawn(api_v1::resource_store(paths.data().to_path_buf()));
    #[cfg(any(target_os = "linux", windows))]
    if startup_allows_login_reconcile(ordinary_role, &startup_decision) {
        let enabled = current.start_at_login;
        #[cfg(target_os = "linux")]
        let skip_blocking = !enabled && crate::desktop::login::is_noop_disabled();
        #[cfg(not(target_os = "linux"))]
        let skip_blocking = false;
        if !skip_blocking {
            match tokio::task::spawn_blocking(move || crate::desktop::login::reconcile(enabled))
                .await
            {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    logger.warn(format!("Start at login could not be reconciled: {error}"))
                }
                Err(error) => logger.warn(format!("Start at login task failed: {error}")),
            }
        }
    }
    let changes = config.subscribe();
    let shutdown_token = CancellationToken::new();
    let signal_task = tokio::spawn(run_signal_cancellation(shutdown_token.clone()));
    let plugin_settings = Arc::new(PluginSettingsService::with_delivery_transform(
        settings_store as Arc<dyn SettingsStorage>,
        plugin_settings_delivery_transform(
            paths.clone(),
            bundle.overlay_root,
            Arc::clone(&origins),
        ),
    ));
    let resources = resources_task.await.map_err(io::Error::other)??;
    let plugin_host = PluginHost::new_with_resources(
        logger.clone(),
        plugin_settings.clone(),
        tokio::runtime::Handle::current(),
        resources,
    );
    let state_host = vosu_surface::state::install_state_host(plugin_host.surface_host())
        .map_err(io::Error::other)?;
    // Discovery/foreground poller start in `compose()`, not here (P3: only after `App::run`'s guards).
    let hooks = ProductionRuntime {
        bundle,
        config,
        changes,
        logger,
        paths: paths.clone(),
        shutdown_token,
        signal_task: AsyncMutex::new(Some(signal_task)),
        startup_readiness,
        authorizer: Arc::new(ReloadableAuthorizer::new(
            &current.allowed_ips,
            &current.server_ip,
        )),
        update_handed_off: AtomicBool::new(false),
        update_notice: Arc::new(parking_lot::RwLock::new(None)),
        capability_warning,
        import_warning: imported.warning,
        #[cfg(windows)]
        windows_storage_notice,
        updater_warning: Arc::new(parking_lot::RwLock::new(updater_warning)),
        migration_summary: Arc::default(),
        startup_ready,
        removed_routes: Arc::default(),
        overlay: AsyncMutex::new(None),
        plugin_settings,
        tools: AsyncMutex::new(None),
        import_tasks: Arc::default(),
        tool_host: AsyncMutex::new(None),
        catalog: AsyncMutex::new(None),
        dev_tools,
        dev_plugins: dev_plugin_dirs,
        pre_validated_manifests,
        api_v1: api_v1::ApiV1Service::new(&plugin_host, &current),
        plugins: plugin_host,
        state_host: AsyncMutex::new(Some(state_host)),
        adapters: AsyncMutex::new(None),
        listener: AsyncMutex::new(None),
        dashboard_listener: AsyncMutex::new(None),
        origins,
        hubs: AsyncMutex::new(None),
        ordinary_role,
        dashboard,
        tray: AsyncMutex::new(None),
        discovery: AsyncMutex::new(None),
        #[cfg(windows)]
        foreground: AsyncMutex::new(None),
        #[cfg(any(target_os = "linux", windows))]
        login_state: Arc::new(AsyncMutex::new(current.start_at_login)),
        #[cfg(target_os = "linux")]
        live_setup: super::capability_apply::LiveSetup {
            probe: capability_probe,
            restart: live.restart,
            generation,
            control: AsyncMutex::new(None),
        },
    };
    let mut app = App::new(
        startup_flags,
        environment,
        paths.program().to_path_buf(),
        StartupPlatform::CURRENT,
        current,
        hooks,
    );

    let run_result = app.run().await;
    let exit = match &run_result {
        Ok(StartupOutcome::Guarded(guard)) => DaemonExit::Guarded(*guard),
        _ => DaemonExit::Normal,
    };
    if matches!(run_result, Ok(StartupOutcome::Started)) {
        #[cfg(target_os = "linux")]
        let restarting = app.hooks().live_setup.restart.fired();
        #[cfg(not(target_os = "linux"))]
        let restarting = false;
        app.hooks().logger.info(if restarting {
            "Restarting %vosu% in place to apply new Linux capabilities"
        } else {
            "Shutting down %vosu%"
        });
    }
    finish_runtime_run(run_result, app.hooks().shutdown())
        .await
        .map(|()| exit)
}

async fn run_startup_update_recovery(
    program: &std::path::Path,
    config: &ConfigStore,
    recovery_warning: &mut Option<String>,
    updater_warning: &mut Option<String>,
) -> io::Result<Option<DaemonExit>> {
    match recover_startup_update(program, &NativePlatform) {
        Ok(Some(RecoveryAction::ResumeCandidate | RecoveryAction::RestoreRollback)) => {
            config.shutdown().await?;
            Ok(Some(DaemonExit::Normal))
        }
        Ok(_) => {
            if crate::updater::has_quarantined_entries(program) {
                *updater_warning = Some(
                    "A previous update was quarantined and automatic updates are paused. Clear the quarantine in Settings to re-enable updates."
                        .to_owned(),
                );
            }
            Ok(None)
        }
        Err(
            crate::updater::UpdateError::AlreadyRunning | crate::updater::UpdateError::LiveOwner,
        ) => {
            config.shutdown().await?;
            Err(io::Error::new(
                io::ErrorKind::ResourceBusy,
                StartupOwnerConflict,
            ))
        }
        Err(error) if recovery_error_is_nonfatal(&error) => {
            let message = error.to_string();
            *updater_warning = Some(format!(
                "A previous update was quarantined and automatic updates are paused ({message}). Clear the quarantine in Settings to re-enable updates."
            ));
            *recovery_warning = Some(message);
            Ok(None)
        }
        Err(error) => {
            config.shutdown().await?;
            Err(io::Error::other(error.to_string()))
        }
    }
}

#[cfg(any(target_os = "linux", windows, test))]
fn startup_allows_login_reconcile(ordinary_role: bool, decision: &StartupDecision) -> bool {
    ordinary_role && matches!(decision, StartupDecision::Run { .. })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::StartupGuard;

    #[test]
    fn login_reconcile_is_skipped_when_startup_guard_blocks_launch() {
        let run = StartupDecision::Run {
            update: false,
            onedrive_bypass: false,
        };
        let archive = StartupDecision::Stop(StartupGuard::Archive);
        assert!(startup_allows_login_reconcile(true, &run));
        assert!(!startup_allows_login_reconcile(false, &run));
        assert!(!startup_allows_login_reconcile(true, &archive));
    }
}

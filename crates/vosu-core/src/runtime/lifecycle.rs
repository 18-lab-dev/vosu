use super::*;

/// Process-wide resource owner. Every long-lived production service is retained
/// here and joined in reverse dependency order.
pub struct ProductionRuntime {
    /// The executable's bundled set (`run_cli`'s argument).
    pub(super) bundle: &'static Bundle,
    pub(super) config: Arc<ConfigStore>,
    pub(super) changes: broadcast::Receiver<ConfigChanged>,
    pub(super) logger: Logger,
    pub(super) paths: Paths,
    pub(super) shutdown_token: CancellationToken,
    pub(super) signal_task: AsyncMutex<Option<JoinHandle<io::Result<()>>>>,
    pub(super) startup_readiness: Option<StartupReadiness>,
    pub(super) authorizer: Arc<ReloadableAuthorizer>,
    pub(super) update_handed_off: AtomicBool,
    pub(super) update_notice: Arc<parking_lot::RwLock<Option<UpdateNotice>>>,
    pub(super) capability_warning: Option<String>,
    pub(super) import_warning: Option<String>,
    #[cfg(windows)]
    pub(super) windows_storage_notice: Option<String>,
    pub(super) updater_warning: Arc<parking_lot::RwLock<Option<String>>>,
    pub(super) migration_summary:
        Arc<parking_lot::RwLock<Option<crate::migration::MigrationSummary>>>,
    pub(super) startup_ready: Arc<AtomicBool>,
    /// Core's D20 recorder (A7.4/A7.5): one per process, outliving any route composition.
    pub(super) removed_routes: Arc<crate::removed_routes::RemovedRoutes>,
    /// A7.1-OR and the A7 overlay host: the counter service, command
    /// processing and relays, `SETTINGS_CHANGED` delivery and the read-only
    /// lease generations, composed by the bundle.
    pub(super) overlay: AsyncMutex<Option<Arc<dyn OverlayComposition>>>,
    pub(super) plugin_settings: Arc<PluginSettingsService>,
    pub(super) tools: AsyncMutex<Option<Arc<crate::tools::ToolRegistry>>>,
    pub(super) import_tasks: Arc<super::imports::ImportTasks>,
    /// The bundled tool host's routes; dropped before the registry stops.
    pub(super) tool_host: AsyncMutex<Option<Box<dyn Send + Sync>>>,
    /// K0 catalog owner: started before tools/discovery/routes, stopped first.
    pub(super) catalog: AsyncMutex<Option<super::CatalogComposition>>,
    pub(super) dev_tools: Vec<PathBuf>,
    pub(super) dev_plugins: dev_plugins::StartupPlugins,
    pub(super) pre_validated_manifests: Option<Vec<vosu_plugin_api::manifest::PackageManifest>>,
    pub(super) plugins: Arc<PluginHost>,
    pub(super) api_v1: api_v1::ApiV1Service,
    pub(super) state_host: AsyncMutex<Option<vosu_surface::state::StateHostInstalled>>,
    pub(super) listener: AsyncMutex<Option<ListenerOwner>>,
    pub(super) dashboard_listener: AsyncMutex<Option<ListenerOwner>>,
    pub(super) origins: Arc<crate::server::origins::Origins>,
    pub(super) hubs: AsyncMutex<Option<WebSocketHubs>>,
    pub(super) adapters: AsyncMutex<Option<Arc<adapters::Adapters>>>,
    pub(super) ordinary_role: bool,
    /// The A7.3 dashboard switch, resolved once by `run_cli`; a live edit of
    /// `ENABLE_DASHBOARD` is logged as needing a restart and never applied.
    pub(super) dashboard: bool,
    pub(super) tray: AsyncMutex<Option<crate::desktop::tray::TrayHandle>>,
    pub(super) discovery: AsyncMutex<Option<crate::plugin::DiscoveryService>>,
    #[cfg(windows)]
    pub(super) foreground: AsyncMutex<Option<crate::plugin::ForegroundPoller>>,
    #[cfg(any(target_os = "linux", windows))]
    pub(super) login_state: Arc<AsyncMutex<bool>>,
    /// Applying `vosu --setup` grants without a restart (ADR 0028).
    #[cfg(target_os = "linux")]
    pub(super) live_setup: super::capability_apply::LiveSetup,
}

impl ProductionRuntime {
    pub(super) async fn shutdown(&self) -> io::Result<()> {
        let plugins = Arc::clone(&self.plugins);
        self.shutdown_with_plugin_destroy(async move {
            tokio::task::spawn_blocking(move || {
                plugins.destroy_all(dev_plugins::PLUGIN_DESTROY_GRACE)
            })
            .await
            .map_err(|error| io::Error::other(format!("plugin shutdown task failed: {error}")))
        })
        .await
    }

    async fn shutdown_with_plugin_destroy(
        &self,
        destroy: impl Future<Output = io::Result<()>>,
    ) -> io::Result<()> {
        let mut result = Ok(());
        self.shutdown_token.cancel();
        #[cfg(target_os = "linux")]
        if let Some(control) = self.live_setup.control.lock().await.take() {
            control.shutdown().await;
        }
        self.import_tasks.close_and_join().await;
        self.api_v1.shutdown();
        if let Some(catalog) = self.catalog.lock().await.take() {
            catalog.shutdown().await;
        }
        self.tool_host.lock().await.take();
        if let Some(tools) = self.tools.lock().await.take() {
            tools.shutdown().await;
        }
        // M1 §4 phase d2b unit d: discovery (and, on Windows, the
        // foreground poller) must stop before `destroy_all` — both call
        // back into `self.plugins` (`process_appeared`/`process_exited`/
        // `foreground_changed`), which must not race a plugin instance
        // tearing down under it.
        if let Some(discovery) = self.discovery.lock().await.take() {
            result = result.and(
                tokio::task::spawn_blocking(move || discovery.stop())
                    .await
                    .map_err(|error| {
                        io::Error::other(format!("discovery shutdown task failed: {error}"))
                    }),
            );
        }
        #[cfg(windows)]
        if let Some(foreground) = self.foreground.lock().await.take() {
            result = result.and(
                tokio::task::spawn_blocking(move || foreground.stop())
                    .await
                    .map_err(|error| {
                        io::Error::other(format!("foreground poller shutdown task failed: {error}"))
                    }),
            );
        }
        if let Some(mut tray) = self.tray.lock().await.take() {
            tray.shutdown().await;
        }
        let dashboard_listener = self.dashboard_listener.lock().await.take();
        if let Some(listener) = dashboard_listener.as_ref() {
            listener.stop_accepting();
        }
        let listener = self.listener.lock().await.take();
        if let Some(listener) = listener.as_ref() {
            listener.stop_accepting();
        }
        if let Some(hubs) = self.hubs.lock().await.take() {
            hubs.shutdown().await;
        }
        if let Some(listener) = listener {
            listener.join().await;
        }
        if let Some(listener) = dashboard_listener {
            listener.join().await;
        }
        self.api_v1.join().await;
        // Adapter consumers stop before plugin destroy; neither failure may
        // skip the remaining joins.
        if let Some(adapters) = self.adapters.lock().await.take() {
            result = result.and(adapters.shutdown().await);
        }
        result = result.and(destroy.await);
        self.state_host.lock().await.take();
        if let Some(overlay) = self.overlay.lock().await.take() {
            overlay.shutdown().await;
        }
        let signal_result = match self.signal_task.lock().await.take() {
            Some(task) => task.await.unwrap_or_else(|error| {
                Err(io::Error::other(format!("signal task failed: {error}")))
            }),
            None => Ok(()),
        };
        // Do not short-circuit cleanup after a task panic: even retained
        // config Arcs must have their blocking worker joined before runtime drop.
        result = result.and(signal_result);
        result = result.and(self.config.shutdown().await);
        result.and(self.logger.shutdown().await)
    }

    async fn compose(&mut self) -> io::Result<()> {
        let broker_path = self.paths.broker_path().map(Some);
        self.compose_with_discovery_inner(broker_path, true, |host, logger, prepared| {
            let source = prepared.unwrap_or_else(discovery::prepare_source);
            discovery::start_discovery_with_source(host, source, Handle::current(), logger)
        })
        .await
    }

    #[cfg(feature = "bench-harness")]
    async fn compose_with_discovery(
        &mut self,
        broker_path: io::Result<Option<PathBuf>>,
        start_discovery: impl FnOnce(
            &Arc<PluginHost>,
            &Logger,
        ) -> Option<crate::plugin::DiscoveryService>,
    ) -> io::Result<()> {
        self.compose_with_discovery_inner(broker_path, false, |host, logger, _prepared| {
            start_discovery(host, logger)
        })
        .await
    }

    async fn compose_with_discovery_inner(
        &mut self,
        broker_path: io::Result<Option<PathBuf>>,
        prepare_production_discovery: bool,
        start_discovery: impl FnOnce(
            &Arc<PluginHost>,
            &Logger,
            Option<Arc<dyn crate::plugin::ProcessSource>>,
        ) -> Option<crate::plugin::DiscoveryService>,
    ) -> io::Result<()> {
        if self.listener.get_mut().is_some() {
            return Ok(());
        }
        let bundle = self.bundle;
        let host = Arc::clone(&self.plugins);
        let paths = self.paths.clone();
        let logger = self.logger.clone();
        let dev_dirs = std::mem::take(&mut self.dev_plugins);
        let pre_validated = self.pre_validated_manifests.take();
        let dashboard = self.dashboard;
        let config = self.config.current();
        let (mut management, bundled_manifests) = dev_plugins::load_all_with_manifests_async(
            bundle,
            host,
            dev_dirs,
            paths,
            logger,
            dashboard,
            pre_validated,
        )
        .await
        .inspect_err(|error| self.logger.error(format!("Plugin startup failed: {error}")))?;
        self.config.validate_network(&config).await?;
        let dashboard_target = dashboard_listen_target(&config)?;
        // Resolve every fallible construction input before starting any
        // long-lived task.
        let target = listen_target(&config)?;
        let program = env::current_exe()?;
        #[cfg(feature = "test-harness")]
        let adapter_capture = crate::server::adapter_capture::endpoint::Capability::from_env()?;
        let static_root =
            resolved_overlay_root(&self.paths, &self.plugin_settings, bundle.overlay_root)?;
        let overlay_instance = bundle
            .instance(bundle.overlay_root.plugin)
            .ok_or_else(|| io::Error::other("the overlay host is not a required bundled plugin"))?;
        // K0: catalog recovery and committed-graph load precede the tool
        // host's first scan, discovery and every route. Keep heavy-allocating
        // setup stages serialized on one allocator arena to prevent glibc
        // per-thread arena splits in idle RSS.
        let catalog = super::CatalogComposition::start_with_settings(
            Arc::clone(&self.plugins),
            super::CatalogRoots::production(&self.paths, static_root.clone()),
            super::CatalogComposition::production_transport(),
            bundle,
            management.approvals(),
            Some(Arc::clone(&self.plugin_settings)),
            Some(&bundled_manifests),
        )
        .await?;
        drop(bundled_manifests);
        let installed_catalog = catalog.services().installed().cloned();
        if let Some(summary) = catalog.migration_summary() {
            self.migration_summary = summary;
        }
        catalog.attach_management(&mut management);
        *self.catalog.get_mut() = Some(catalog);
        // Owned from here on: every later failure leaves it to `shutdown`.
        let dependency_source = Arc::new(std::sync::OnceLock::new());
        let overlay = bundle.hosts.overlay(OverlayInputs {
            host: Arc::clone(&self.plugins),
            instance: overlay_instance,
            data_dir: self
                .paths
                .bundled_plugin_data_dir(bundle.overlay_root.plugin),
            overlay_root: bundle.overlay_root,
            static_root,
            settings_root: self.paths.config().join("settings"),
            cache_root: self.paths.cache().join("downloads"),
            version: bundle.version(),
            catalog: OverlayCatalog::Production,
            shutdown: self.shutdown_token.clone(),
            origins: Arc::clone(&self.origins),
            dependency_source: Arc::clone(&dependency_source),
        });
        management.attach_overlay_root(OverlayRootHandler {
            setting: bundle.overlay_root,
            paths: self.paths.clone(),
            overlay: Arc::clone(&overlay),
        });
        *self.overlay.get_mut() = Some(Arc::clone(&overlay));
        let api_keys_path = self.paths.config().join("api-keys.toml");
        let api_keys_logger = Some(self.logger.clone());
        let api_keys = tokio::task::spawn_blocking(move || {
            crate::server::api_keys::ApiKeys::load(api_keys_path, api_keys_logger)
        })
        .await
        .map_err(io::Error::other)?;
        let tools_root = self.paths.data().join("tools");
        let installed = installed_catalog.clone();
        tokio::task::spawn_blocking(move || {
            super::tool_replacement::recover(&tools_root, installed.as_deref());
        })
        .await
        .map_err(io::Error::other)?;
        let (adapters_result, tools_result) = tokio::join!(
            adapters::Adapters::start(
                bundle,
                &self.plugins,
                Arc::clone(&self.plugin_settings),
                self.dashboard,
            ),
            crate::tools::ToolRegistry::new(
                self.paths.config().join("tools"),
                self.paths.data().join("tools"),
                self.paths.cache().join("tools"),
                crate::tools::ExtraRoots {
                    dev: self.dev_tools.clone(),
                    catalog: installed_catalog,
                },
                self.origins.overlay(),
                self.dashboard.then(|| self.origins.dashboard()),
                bundle.version(),
            ),
        );
        let (adapters, hubs) = match adapters_result {
            Ok(started) => started,
            Err(error) => {
                if let Ok(tools) = tools_result {
                    tools.shutdown().await;
                }
                return Err(error);
            }
        };
        *self.adapters.get_mut() = Some(adapters.clone());
        let tools = match tools_result {
            Ok(tools) => tools,
            Err(error) => {
                hubs.shutdown().await;
                return Err(error);
            }
        };
        let tool_host = bundle
            .instance(bundle.tool_host)
            .ok_or_else(|| io::Error::other("the tool host is not a required bundled plugin"))
            .and_then(|instance| {
                self.plugins
                    .surface_requester(instance)
                    .map_err(io::Error::other)
            })
            .and_then(|requester| {
                // A7.3: with the dashboard off nothing registers on its role.
                use vosu_surface::listener::ListenerRole::{Dashboard, Overlay};
                let roles: &[_] = if self.dashboard {
                    &[Overlay, Dashboard]
                } else {
                    &[Overlay]
                };
                bundle
                    .hosts
                    .mount_tool_host(requester, tools.tool_host_views(), roles)
                    .map_err(io::Error::other)
            });
        match tool_host {
            Ok(tool_host) => *self.tool_host.get_mut() = Some(tool_host),
            Err(error) => {
                tools.shutdown().await;
                hubs.shutdown().await;
                return Err(error);
            }
        }
        if let Some(catalog) = self.catalog.get_mut() {
            catalog.attach_tools(tools.clone());
            catalog.attach_backends(&tools, management.approval_store());
            catalog.attach_overlay(Arc::clone(&overlay));
        }
        *self.tools.get_mut() = Some(tools.clone());
        if let Err(error) = overlay.mount(hubs.v1.clone()) {
            hubs.shutdown().await;
            return Err(error);
        }
        // Start opening the production process-event backend now while Core 1
        // assembles services/routes and binds TCP listeners, so the `CN_PROC`
        // kernel handshake finishes before `broker.json`'s fsync starts and
        // never stalls initial discovery.
        let prepared_discovery_task = (prepare_production_discovery
            && self.plugins.has_enabled_matchers())
        .then(|| tokio::task::spawn_blocking(discovery::prepare_source));
        let services = ProductionServices::with_native_report_probe(
            Arc::clone(&overlay),
            Arc::new(RuntimeConfig {
                config: Arc::clone(&self.config),
                network: Arc::new(AsyncMutex::new(None)),
                origins: Some(Arc::clone(&self.origins)),
                #[cfg(any(target_os = "linux", windows))]
                login_state: Arc::clone(&self.login_state),
                #[cfg(not(any(target_os = "linux", windows)))]
                login_state: Arc::new(AsyncMutex::new(config.start_at_login)),
            }),
            Arc::new(RuntimeReportInput {
                config: Arc::clone(&self.config),
                config_root: self.paths.config().to_path_buf(),
                plugin_settings: Arc::clone(&self.plugin_settings),
                plugins: Arc::clone(&self.plugins),
                adapters: Arc::clone(&adapters),
                overlay: Arc::clone(&overlay),
                logs: crate::logging::logs_dir(&self.paths),
                update: Arc::clone(&self.update_notice),
                capability_warning: self.capability_warning.clone(),
                import_warning: self.import_warning.clone(),
                updater_warning: Arc::clone(&self.updater_warning),
                migration_summary: Arc::clone(&self.migration_summary),
            }),
            Arc::new(RuntimeUpdater::production(
                program.clone(),
                self.paths.program().to_path_buf(),
                self.shutdown_token.clone(),
                bundle.version(),
                Arc::clone(&self.update_notice),
                Arc::clone(&self.updater_warning),
            )),
            WebSocketEndpoints {
                v1: hubs.v1.clone(),
                sc: hubs.stream_companion.clone(),
                v2: hubs.v2.clone(),
                precise: hubs.v2_precise.clone(),
                commands: hubs.v1.clone(),
            },
        );
        management.attach_tools(&tools);
        let management = Arc::new(management);
        let source = management.dependency_source();
        tools.set_dependency_source(Arc::clone(&source));
        let _ = dependency_source.set(source);
        if let Some(catalog) = self.catalog.get_mut() {
            let owner = Arc::downgrade(&management);
            catalog.attach_known_plugins(Arc::new(move || {
                let mut known = owner.upgrade()?.known_ids();
                // Also a bundled plugin that is switched off or failed to load.
                known.extend(bundle.plugin_ids.iter().map(|&id| id.to_owned()));
                Some(known)
            }));
        }
        let imports = super::imports::Imports {
            overlay: Arc::clone(&overlay),
            tools: tools.clone(),
            plugins: Arc::clone(&management),
            catalog: self
                .catalog
                .get_mut()
                .as_ref()
                .map(|catalog| Arc::clone(catalog.services())),
            config: Arc::clone(&self.config),
            version: bundle.version(),
            host: Arc::clone(&self.plugins),
            upload: Arc::default(),
            tasks: Arc::clone(&self.import_tasks),
            shutdown: self.shutdown_token.clone(),
        };
        let delegate = ProductionRouteDelegate::new(services)
            .with_surface(adapters.router(self.plugins.clone()))
            .with_api_keys(Arc::new(api_keys))
            .with_tools(tools.clone())
            .with_plugins(management)
            .with_imports(Arc::new(imports))
            .with_api_v1(self.api_v1.action_router(&self.plugins, tools.clone()))
            .with_removed_routes(Arc::clone(&self.removed_routes));
        #[cfg(target_os = "linux")]
        let delegate = delegate.with_capability_setup(Arc::new(
            super::capability_apply::RuntimeCapabilitySetup::new(
                self.live_setup.applier(self.shutdown_token.clone()),
                program.clone(),
            ),
        ));
        let live_config = Arc::clone(&self.config);
        let delegate = match self.catalog.get_mut() {
            Some(catalog) => delegate.with_catalog(catalog.api(
                Arc::new(move || live_config.current().max_package_bytes()),
                crate::server::catalog_api::network(),
            )),
            None => delegate,
        };
        #[cfg(feature = "test-harness")]
        let delegate = match adapter_capture {
            Some(capability) => delegate.with_adapter_capture(
                crate::server::adapter_capture::endpoint::AdapterCaptureEndpoint::new(
                    capability,
                    adapters.clone(),
                ),
            ),
            None => delegate,
        };
        let providers = RouteProviders {
            authorization: Arc::new(crate::server::origins::OriginAuthorizer {
                inner: self.authorizer.clone(),
                origins: Arc::clone(&self.origins),
                dashboard: false,
            }),
            delegate: Arc::new(delegate),
        };
        let mut dashboard_providers = providers.clone();
        dashboard_providers.authorization = Arc::new(crate::server::origins::OriginAuthorizer {
            inner: self.authorizer.clone(),
            origins: Arc::clone(&self.origins),
            dashboard: true,
        });
        // The overlay bind publishes its durable broker credential before it
        // accepts HTTP. Start the dashboard only after that same publication.
        // Discovery preparation, already in flight, can overlap the write.
        let listener = match ListenerOwner::start_with_broker(
            providers,
            target,
            broker_path,
            Some(self.logger.clone()),
            Some(&self.plugins),
        )
        .await
        {
            Ok(listener) => listener,
            Err(error) => {
                if let Some(task) = prepared_discovery_task {
                    let _ = task.await;
                }
                hubs.shutdown().await;
                return Err(error);
            }
        };
        let Some(effective_listener) = listener.state().effective else {
            if let Some(task) = prepared_discovery_task {
                let _ = task.await;
            }
            listener.stop_accepting();
            hubs.shutdown().await;
            listener.join().await;
            return Err(io::Error::other(
                "listener start returned without effective address",
            ));
        };
        self.logger.info(format!(
            "Overlays and API: {}",
            crate::desktop::dashboard_url(
                &effective_listener.target.host,
                effective_listener.address.port()
            )
        ));
        // A7.3: off binds no dashboard listener, and the origins observe an
        // empty dashboard state.
        let dashboard_listener = if self.dashboard {
            match ListenerOwner::start(dashboard_providers, dashboard_target).await {
                Ok(listener) => Some(listener),
                Err(error) => {
                    if let Some(task) = prepared_discovery_task {
                        let _ = task.await;
                    }
                    listener.stop_accepting();
                    hubs.shutdown().await;
                    listener.join().await;
                    return Err(error);
                }
            }
        } else {
            None
        };
        self.origins.observe_listeners(
            listener.state.clone(),
            dashboard_listener.as_ref().map_or_else(
                || tokio::sync::watch::channel(Default::default()).1,
                |dashboard| dashboard.state.clone(),
            ),
        );
        if effective_listener.target.port == 0 {
            self.refresh_vosulay_backend().await;
        }
        tools.activate(Some(self.origins.clone()));
        if let Some(dashboard) = &dashboard_listener {
            let effective = dashboard
                .state()
                .effective
                .expect("started dashboard listener has an effective address");
            self.logger.info(format!(
                "Dashboard: {}",
                crate::desktop::dashboard_url(&effective.target.host, effective.address.port())
            ));
        }
        #[cfg(target_os = "linux")]
        for address in crate::server::runtime::handoff::discard_unclaimed() {
            self.logger.info(format!(
                "Closed inherited listener {address}: the configuration no longer uses it"
            ));
        }
        *self.dashboard_listener.get_mut() = dashboard_listener;
        *self.listener.get_mut() = Some(listener);
        *self.hubs.get_mut() = Some(hubs);
        let prepared_source = match prepared_discovery_task {
            Some(task) => task.await.ok(),
            None => None,
        };
        let mut discovery = match start_discovery(&self.plugins, &self.logger, prepared_source) {
            Some(discovery) => discovery,
            None => {
                let message = "required osu! discovery did not start";
                self.logger.error(message);
                return Err(io::Error::other(message));
            }
        };
        let initial_scan = discovery.take_initial_scan();
        #[cfg(windows)]
        let foreground = crate::plugin::ForegroundPoller::start(&self.plugins, Handle::current());
        *self.discovery.get_mut() = Some(discovery);
        #[cfg(windows)]
        {
            *self.foreground.get_mut() = Some(foreground);
        }
        if self.ordinary_role {
            let origins = Arc::clone(&self.origins);
            let dashboard_url: crate::desktop::tray::DashboardUrl =
                Arc::new(move || format!("{}/", origins.dashboard()));
            let overlays_for_tray = Arc::clone(&overlay);
            let status_origins = Arc::clone(&self.origins);
            let dashboard_enabled = self.dashboard;
            let has_capability_warning = self.capability_warning.is_some();
            let status_line: crate::desktop::tray::StatusLine = Arc::new(move || {
                let address = if dashboard_enabled {
                    status_origins.dashboard()
                } else {
                    status_origins.overlay()
                };
                crate::desktop::tray::format_status_line(Some(&address), has_capability_warning)
            });
            *self.tray.get_mut() = Some(crate::desktop::tray::start(
                crate::desktop::tray::TrayTargets {
                    dashboard_url: self.dashboard.then_some(dashboard_url),
                    overlays_dir: Arc::new(move || overlays_for_tray.current_root()),
                    config_dir: self.paths.config().to_path_buf(),
                    logs_dir: crate::logging::logs_dir(&self.paths),
                    status_line,
                    #[cfg(windows)]
                    startup_notice: self.windows_storage_notice.take(),
                },
                self.shutdown_token.clone(),
            ));
        }
        self.startup_ready.store(true, Ordering::Release);
        #[cfg(target_os = "linux")]
        let restarted_in_place = self.live_setup.restarted_in_place();
        #[cfg(not(target_os = "linux"))]
        let restarted_in_place = false;
        #[cfg(target_os = "linux")]
        if self.ordinary_role {
            self.start_control_socket().await;
        }
        // An in-place restart keeps the user's open dashboard; it opens none.
        if self.ordinary_role
            && self.dashboard
            && config.open_dashboard_on_startup
            && !restarted_in_place
        {
            let url = format!("{}/", self.origins.dashboard());
            if let Err(error) =
                tokio::task::spawn_blocking(move || vosu_sys::process_spawn::open_detached(url))
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(|result| result.map_err(|error| error.to_string()))
            {
                self.logger
                    .warn(format!("Could not open dashboard: {error}"));
            }
        }
        // Publish readiness only after every owned task is reachable through
        // `self`, so any signal/cleanup failure is followed by the normal
        // guaranteed shutdown path rather than stranding local resources.
        if let Some(readiness) = self.startup_readiness.take() {
            // Cleanup waits for the helper to exit and retries scanner locks for
            // up to ten seconds each; keep that off the async workers.
            tokio::task::spawn_blocking(move || {
                readiness.signal_ready()?;
                readiness.finish_cleanup(&NativePlatform)
            })
            .await
            .map_err(io::Error::other)?
            .map_err(|error| io::Error::other(error.to_string()))?;
        }
        self.logger.info("Searching for %osu!% process...");
        let initial_discovery_ok = initial_scan.await.unwrap_or(false);
        tracing::info!(initial_discovery_ok, "Daemon startup complete");
        Ok(())
    }
}

#[cfg(target_os = "linux")]
impl ProductionRuntime {
    /// Serves `vosu --setup`'s apply request; without it a grant still
    /// applies at the next start, so failure is only a warning.
    async fn start_control_socket(&mut self) {
        let applier = self.live_setup.applier(self.shutdown_token.clone());
        let generation = self.live_setup.generation;
        let started = match super::control::socket_path(&self.paths) {
            Ok(path) => super::control::ControlServer::start(path, applier, generation).await,
            Err(error) => Err(error),
        };
        match started {
            Ok(control) => *self.live_setup.control.get_mut() = Some(control),
            Err(error) => self.logger.warn(format!(
                "Control socket unavailable; `vosu --setup` cannot apply permissions to this running vosu: {error}"
            )),
        }
    }
}

impl RuntimeHooks for ProductionRuntime {
    fn warn<'a>(&'a mut self, message: &'a str) -> HookFuture<'a, ()> {
        Box::pin(async move {
            self.logger.warn(message);
            Ok(())
        })
    }

    fn apply_update_decision(&mut self, enabled: bool) -> HookFuture<'_, ()> {
        Box::pin(async move {
            // Candidate and rollback processes are launched by the update helper
            // while it owns the live install record. They may bind and report
            // readiness, but must never start a second update transaction.
            if !startup_role_allows_update_check(self.startup_readiness.as_ref()) {
                return Ok(());
            }
            if let Some(reason) = crate::desktop::update_directory_restriction(self.paths.program())
            {
                self.logger.info(reason);
                return Ok(());
            }
            let client = vosu_net::streaming::StreamingClient::production();
            let cancel = self.shutdown_token.child_token();
            let executable = env::current_exe()?;
            let current_version = self.bundle.version();
            let check = check_startup_and_prepare(
                enabled,
                self.paths.program(),
                &executable,
                &current_version,
                RELEASE_PLATFORM,
                default_release_api(&current_version),
                &NativePlatform,
                &client,
                &cancel,
            )
            .await;
            let check = match check {
                Ok(check) => check,
                Err(
                    crate::updater::UpdateError::AlreadyRunning
                    | crate::updater::UpdateError::LiveOwner,
                ) => {
                    return Err(io::Error::new(
                        io::ErrorKind::ResourceBusy,
                        StartupOwnerConflict,
                    ));
                }
                Err(error) => {
                    self.logger.warn(format!(
                        "Startup update check failed; continuing without update: {error}"
                    ));
                    return Ok(());
                }
            };
            match check {
                UpdateCheck::Prepared(prepared) => {
                    let handoff = tokio::task::spawn_blocking(move || prepared.spawn_helper())
                        .await
                        .map_err(|error| error.to_string())
                        .and_then(|result| result.map_err(|error| error.to_string()));
                    match handoff {
                        Ok(_) => self.update_handed_off.store(true, Ordering::Release),
                        Err(error) => self.logger.warn(format!(
                            "Failed to hand off startup update; continuing ordinary startup: {error}"
                        )),
                    }
                }
                UpdateCheck::Available(version) => {
                    self.logger.warn(format!(
                        "Update available: v{} => v{version}",
                        self.bundle.version
                    ));
                    *self.update_notice.write() = Some(UpdateNotice::Minor(version.to_string()));
                }
                UpdateCheck::MajorAvailable(release) => {
                    self.logger.warn(format!(
                        "Major update available: v{} => v{} (requires dashboard confirmation): {}",
                        self.bundle.version, release.version, release.release_url
                    ));
                    *self.update_notice.write() = Some(UpdateNotice::Major(release));
                }
                UpdateCheck::Latest(version) => {
                    self.logger
                        .info(format!("vosu {version} is already latest"));
                }
                UpdateCheck::NoFiles => self.logger.warn("No matching update asset was found"),
                UpdateCheck::SuppressedForced => self
                    .logger
                    .info("Startup update suppressed for forced build"),
            }
            Ok(())
        })
    }

    fn start_runtime(&mut self) -> HookFuture<'_, ()> {
        Box::pin(async move {
            if self.update_handed_off.load(Ordering::Acquire) {
                Ok(())
            } else {
                self.config.claim_network_ownership().await?;
                let current = self.config.current();
                self.authorizer
                    .reload(&current.allowed_ips, &current.server_ip);
                self.origins.set_dev_tool_origins(&current.dev_tool_origins);
                *self.origins.overlay.write() = crate::desktop::dashboard_url(
                    &current.server_ip,
                    listen_target(&current)?.port,
                )
                .trim_end_matches('/')
                .to_owned();
                *self.origins.dashboard.write() = crate::desktop::dashboard_url(
                    &current.dashboard_ip,
                    dashboard_listen_target(&current)?.port,
                )
                .trim_end_matches('/')
                .to_owned();
                self.compose().await
            }
        })
    }

    fn next_config_change(&mut self) -> HookFuture<'_, Option<ConfigChanged>> {
        Box::pin(async move {
            if self.update_handed_off.load(Ordering::Acquire) {
                return Ok(None);
            }
            loop {
                tokio::select! {
                    result = self.changes.recv() => match result {
                        Ok(change) => {
                            // Broadcast delivery is asynchronous: reconcile queued
                            // non-root effects against the authoritative snapshot.
                            // Static-root cutover already happened synchronously in
                            // ConfigStore's before-publication barrier.
                            let effective = self.config.current();
                            #[cfg(any(target_os = "linux", windows))]
                            if self.ordinary_role && change.old.start_at_login != change.new.start_at_login {
                                let mut login_state = self.login_state.lock().await;
                                let enabled = self.config.current().start_at_login;
                                if enabled != *login_state {
                                    match tokio::task::spawn_blocking(move || crate::desktop::login::reconcile(enabled)).await {
                                        Ok(Ok(())) => *login_state = enabled,
                                        Ok(Err(error)) => self.logger.warn(format!("Start at login could not be reconciled: {error}")),
                                        Err(error) => self.logger.warn(format!("Start at login task failed: {error}")),
                                    }
                                }
                            }
                            if change.old.enable_dashboard != change.new.enable_dashboard {
                                self.logger.warn("ENABLE_DASHBOARD changed in vosu.toml; restart vosu to apply it");
                            }
                            self.logger.update_debug(effective.debug_log);
                            self.api_v1.reload(&effective);
                            self.authorizer.reload(&effective.allowed_ips, &effective.server_ip);
                            self.origins.set_dev_tool_origins(&effective.dev_tool_origins);
                            let previous_overlay = self.origins.overlay();
                            match listen_target(&effective) {
                                Ok(target) => {
                                    let mut listener = self.listener.lock().await;
                                    if let Some(listener) = listener.as_mut() {
                                        let previous_address = listener
                                            .state()
                                            .effective
                                            .map(|effective| effective.address);
                                        match listener.stage(target).await {
                                            Ok(()) => {
                                                let effective_address = listener
                                                    .state()
                                                    .effective
                                                    .map(|effective| effective.address);
                                                if effective_address != previous_address
                                                    && let Some(address) = effective_address
                                                {
                                                    self.logger.info(format!(
                                                        "Overlays and API: {}", crate::desktop::dashboard_url(&effective.server_ip, address.port())
                                                    ));
                                                }
                                            }
                                            Err(error) => self.logger.warn(format!(
                                                "Failed to bind requested listener; retaining previous listener: {error}"
                                            )),
                                        }
                                    }
                                }
                                Err(error) => self.logger.warn(format!(
                                    "Invalid requested listener; retaining previous listener: {error}"
                                )),
                            }
                            if self.origins.overlay() != previous_overlay {
                                self.refresh_vosulay_backend().await;
                            }
                            match dashboard_listen_target(&effective) {
                                Ok(target) => {
                                    let mut listener = self.dashboard_listener.lock().await;
                                    if let Some(listener) = listener.as_mut() {
                                        let previous_address = listener.state().effective.map(|effective| effective.address);
                                        match listener.stage(target).await {
                                            Ok(()) => {
                                                if let Some(bound) = listener.state().effective
                                                    && Some(bound.address) != previous_address
                                                {
                                                    self.logger.info(format!("Dashboard: {}", crate::desktop::dashboard_url(&bound.target.host, bound.address.port())));
                                                }
                                            },
                                            Err(error) => self.logger.warn(format!("Failed to bind dashboard; retaining previous listener: {error}")),
                                        }
                                    }
                                }
                                Err(error) => self.logger.warn(format!("Invalid dashboard listener: {error}")),
                            }
                            return Ok(Some(ConfigChanged {
                                old: change.old,
                                new: effective,
                            }));
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => return Ok(None),
                    },
                    _ = self.shutdown_token.cancelled() => return Ok(None),
                }
            }
        })
    }
}

#[cfg(feature = "bench-harness")]
#[path = "test_daemon.rs"]
mod test_daemon;
#[cfg(feature = "bench-harness")]
pub use test_daemon::{TestAdapters, TestDaemon};

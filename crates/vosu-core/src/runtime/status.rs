//! Dashboard status projection, on-demand/quarantine updater routes, and
//! migration summary dismissal backed by the live runtime state.

use super::*;

/// The update the dashboard advertises. A major release is installed only
/// after the dashboard's explicit confirmation, so the page renders it
/// differently.
#[derive(Clone)]
pub(super) enum UpdateNotice {
    Minor(String),
    Major(crate::updater::MajorRelease),
}

impl UpdateNotice {
    /// `DashboardStatus.update`: `{"version","major","release_url"}`.
    pub(super) fn view(&self) -> serde_json::Value {
        match self {
            Self::Minor(version) => {
                serde_json::json!({"version": version, "major": false, "release_url": null})
            }
            Self::Major(release) => serde_json::json!({
                "version": release.version.to_string(),
                "major": true,
                "release_url": release.release_url,
            }),
        }
    }
}

#[derive(Clone)]
pub(super) struct RuntimeReportInput {
    pub(super) config: Arc<ConfigStore>,
    pub(super) config_root: PathBuf,
    pub(super) plugin_settings: Arc<PluginSettingsService>,
    pub(super) plugins: Arc<PluginHost>,
    pub(super) adapters: Arc<super::adapters::Adapters>,
    pub(super) overlay: Arc<dyn OverlayComposition>,
    pub(super) logs: PathBuf,
    pub(super) update: Arc<parking_lot::RwLock<Option<UpdateNotice>>>,
    pub(super) capability_warning: Option<String>,
    pub(super) import_warning: Option<String>,
    pub(super) updater_warning: Arc<parking_lot::RwLock<Option<String>>>,
    pub(super) migration_summary:
        Arc<parking_lot::RwLock<Option<crate::migration::MigrationSummary>>>,
}

impl ReportInputProvider for RuntimeReportInput {
    fn dashboard_status(&self) -> serde_json::Value {
        let (poll_rate, precise_data_poll_rate) = effective_osu_poll_rates(&self.plugin_settings);
        let instances: Vec<_> = self
            .plugins
            .diagnostic_sessions()
            .into_iter()
            .map(|entry| {
                serde_json::json!({
                    "pid": entry.pid,
                    "client": entry.client.to_ascii_lowercase(),
                    "version": self.adapters.services.client_version(&entry.session).unwrap_or(entry.version),
                    "state": entry.state,
                    "pollIntervalMs": poll_rate,
                    "precisePollIntervalMs": precise_data_poll_rate,
                })
            })
            .collect();
        let mut status = serde_json::json!({
            "instances": instances,
            "available": true,
            "update": self.update.read().as_ref().map(UpdateNotice::view),
        });
        attach_optional_status_fields(
            &mut status,
            self.capability_warning.as_deref(),
            self.import_warning.as_deref(),
            self.updater_warning.read().as_deref(),
            self.migration_summary.read().as_ref(),
        );
        status
    }

    fn dismiss_migration(&self) -> crate::server::routes::ProviderFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let root = self.config_root.clone();
            tokio::task::spawn_blocking(move || crate::migration::dismiss_migration_summary(&root))
                .await
                .map_err(|error| error.to_string())?
                .map_err(|error| error.to_string())?;
            let mut summary = self.migration_summary.write();
            *summary = summary
                .take()
                .and_then(crate::migration::MigrationSummary::without_notices);
            Ok(())
        })
    }

    fn capture(&self) -> Result<ReportInput, String> {
        let instances = self
            .plugins
            .diagnostic_sessions()
            .into_iter()
            .map(|entry| ReportInstance {
                pid: entry.pid,
                client_type: entry.client,
                bitness: match entry.bitness {
                    vosu_plugin_api::Bitness::X86 => "x86",
                    vosu_plugin_api::Bitness::X64 => "x64",
                }
                .into(),
                version: self
                    .adapters
                    .services
                    .client_version(&entry.session)
                    .unwrap_or(entry.version),
            })
            .collect();
        let counters = self.overlay.report_counters()?;
        let mut input = ReportInput::with_config(&self.config.current());
        input.instances = instances;
        input.counters = counters;
        input.logs_dir = Some(self.logs.clone());
        Ok(input)
    }
}

fn attach_optional_status_fields(
    status: &mut serde_json::Value,
    capability_warning: Option<&str>,
    import_warning: Option<&str>,
    updater_warning: Option<&str>,
    migration_summary: Option<&crate::migration::MigrationSummary>,
) {
    if let Some(warning) = capability_warning {
        status["capability_warning"] = serde_json::json!(warning);
    }
    if let Some(warning) = import_warning {
        status["import_warning"] = serde_json::json!(warning);
    }
    if let Some(warning) = updater_warning {
        status["updater_warning"] = serde_json::json!(warning);
    }
    if let Some(summary) = migration_summary {
        status["migration_summary"] = serde_json::json!(summary);
    }
}

pub(super) struct RuntimeUpdater {
    pub(super) program: PathBuf,
    pub(super) program_dir: PathBuf,
    pub(super) shutdown: CancellationToken,
    pub(super) client: vosu_net::streaming::StreamingClient,
    pub(super) release_api: String,
    pub(super) version: semver::Version,
    pub(super) update_notice: Arc<parking_lot::RwLock<Option<UpdateNotice>>>,
    pub(super) updater_warning: Arc<parking_lot::RwLock<Option<String>>>,
}

impl RuntimeUpdater {
    pub(super) fn production(
        program: PathBuf,
        program_dir: PathBuf,
        shutdown: CancellationToken,
        version: semver::Version,
        update_notice: Arc<parking_lot::RwLock<Option<UpdateNotice>>>,
        updater_warning: Arc<parking_lot::RwLock<Option<String>>>,
    ) -> Self {
        let release_api = crate::updater::default_release_api(&version).to_owned();
        Self {
            program,
            program_dir,
            shutdown,
            client: vosu_net::streaming::StreamingClient::production(),
            release_api,
            version,
            update_notice,
            updater_warning,
        }
    }
}

/// Feature-gated updater route seam. It carries the exact-listener test policy
/// and reserved release endpoint without exposing a CLI/environment bypass.
/// `version` is the running executable's ([`Bundle::version`]).
#[cfg(feature = "test-harness")]
pub fn test_updater_handoff(
    program: PathBuf,
    program_dir: PathBuf,
    shutdown: CancellationToken,
    network: vosu_net::streaming::TestNetworkConfig,
    version: semver::Version,
) -> io::Result<Arc<dyn UpdaterHandoff>> {
    let release_api = network
        .endpoints()
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "test network endpoints missing",
            )
        })?
        .release
        .clone();
    let client = vosu_net::streaming::StreamingClient::for_test_network(
        network,
        vosu_net::streaming::Deadlines::default(),
        vosu_net::streaming::DownloadLimits::default(),
    );
    Ok(Arc::new(RuntimeUpdater {
        program,
        program_dir,
        shutdown,
        client,
        release_api,
        version,
        update_notice: Arc::new(parking_lot::RwLock::new(None)),
        updater_warning: Arc::new(parking_lot::RwLock::new(None)),
    }))
}

impl UpdaterHandoff for RuntimeUpdater {
    fn run_update(
        &self,
        major_consent: bool,
    ) -> crate::server::routes::ProviderFuture<'_, Result<UpdateRouteResult, String>> {
        Box::pin(async move {
            if let Some(reason) = crate::desktop::update_directory_restriction(&self.program_dir) {
                return Err(reason.to_owned());
            }
            let client = self.client.clone();
            let cancel = self.shutdown.child_token();
            let platform_name = if cfg!(windows) { "windows" } else { "linux" };
            match check_latest_and_prepare(
                &self.program_dir,
                &self.program,
                &self.version,
                platform_name,
                &self.release_api,
                &NativePlatform,
                &client,
                &cancel,
                major_consent,
            )
            .await
            .map_err(|error| error.to_string())?
            {
                UpdateCheck::Latest(_)
                | UpdateCheck::Available(_)
                | UpdateCheck::SuppressedForced => Ok(UpdateRouteResult::Latest),
                UpdateCheck::NoFiles => Ok(UpdateRouteResult::NoFiles),
                UpdateCheck::MajorAvailable(release) => Ok(UpdateRouteResult::MajorAvailable {
                    version: release.version.to_string(),
                    release_url: release.release_url,
                }),
                UpdateCheck::Prepared(prepared) => {
                    tokio::task::spawn_blocking(move || prepared.spawn_helper())
                        .await
                        .map_err(|error| error.to_string())?
                        .map_err(|error| error.to_string())?;
                    let shutdown = self.shutdown.clone();
                    Ok(UpdateRouteResult::Updated(
                        crate::server::service::DeferredUpdateTrigger::new(move || {
                            shutdown.cancel();
                        }),
                    ))
                }
            }
        })
    }

    fn check_update(
        &self,
    ) -> crate::server::routes::ProviderFuture<
        '_,
        Result<crate::server::service::UpdateCheckRouteResult, String>,
    > {
        Box::pin(async move {
            if crate::desktop::update_directory_restriction(&self.program_dir).is_some() {
                return Ok(crate::server::service::UpdateCheckRouteResult::ManagedExternally);
            }
            let client = self.client.clone();
            let cancel = self.shutdown.child_token();
            let platform_name = if cfg!(windows) { "windows" } else { "linux" };
            match crate::updater::check_available_release(
                &self.version,
                platform_name,
                &self.release_api,
                &client,
                &cancel,
                false,
            )
            .await
            .map_err(|error| error.to_string())?
            {
                crate::updater::ReleaseDecision::Latest(_)
                | crate::updater::ReleaseDecision::SuppressedForced => {
                    *self.update_notice.write() = None;
                    Ok(crate::server::service::UpdateCheckRouteResult::Latest)
                }
                crate::updater::ReleaseDecision::NoFiles => {
                    Ok(crate::server::service::UpdateCheckRouteResult::NoFiles)
                }
                crate::updater::ReleaseDecision::Update(release) => {
                    let version = release.version.to_string();
                    *self.update_notice.write() = Some(UpdateNotice::Minor(version.clone()));
                    Ok(crate::server::service::UpdateCheckRouteResult::Available { version })
                }
                crate::updater::ReleaseDecision::MajorAvailable(release) => {
                    let version = release.version.to_string();
                    let release_url = release.release_url.clone();
                    *self.update_notice.write() = Some(UpdateNotice::Major(release));
                    Ok(
                        crate::server::service::UpdateCheckRouteResult::MajorAvailable {
                            version,
                            release_url,
                        },
                    )
                }
            }
        })
    }

    fn clear_quarantine(&self) -> crate::server::routes::ProviderFuture<'_, Result<(), String>> {
        Box::pin(async move {
            if let Some(reason) = crate::desktop::update_directory_restriction(&self.program_dir) {
                return Err(reason.to_owned());
            }
            let program_dir = self.program_dir.clone();
            tokio::task::spawn_blocking(move || crate::updater::clear_quarantine(&program_dir))
                .await
                .map_err(|error| error.to_string())?
                .map_err(|error| error.to_string())?;
            *self.updater_warning.write() = None;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use vosu_net::streaming::{
        AddressResolver, Deadlines, DownloadLimits, ResolverFuture, StreamingClient,
        TestNetworkConfig,
    };

    struct Loopback(std::net::IpAddr);
    impl AddressResolver for Loopback {
        fn resolve<'a>(&'a self, _: &'a str) -> ResolverFuture<'a> {
            let address = self.0;
            Box::pin(async move { Ok(vec![address]) })
        }
    }

    #[tokio::test]
    async fn runtime_updater_check_updates_notice_and_clear_quarantine_clears_warning() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let platform = if cfg!(windows) { "windows" } else { "linux" };
        let hash = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let body = format!(
            r#"[{{"tag_name":"v2.0.0-alpha.3","draft":false,"prerelease":true,"assets":[{{"name":"vosu-{platform}-v2.0.0-alpha.3.zip","browser_download_url":"http://release.invalid:{}/a.zip","digest":"sha256:{hash}"}}]}}]"#,
            addr.port()
        );
        let server = tokio::spawn(async move {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let mut buf = [0_u8; 1024];
            let _ = stream.read(&mut buf).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.shutdown().await;
        });

        let dir = tempfile::tempdir().unwrap();
        let quarantine_file = dir.path().join(".vosu-update.quarantine-999");
        std::fs::write(&quarantine_file, b"quarantined").unwrap();
        let notice = Arc::new(parking_lot::RwLock::new(None));
        let warning = Arc::new(parking_lot::RwLock::new(Some("quarantined".to_owned())));
        let config = TestNetworkConfig::new(
            Arc::new(Loopback(addr.ip())),
            vec!["release.invalid".to_owned()],
            vec![addr],
        )
        .unwrap();
        let updater = RuntimeUpdater {
            program: dir.path().join("vosu"),
            program_dir: dir.path().to_path_buf(),
            shutdown: CancellationToken::new(),
            client: StreamingClient::for_test_network(
                config,
                Deadlines::default(),
                DownloadLimits::default(),
            ),
            release_api: format!("http://release.invalid:{}/releases", addr.port()),
            version: semver::Version::parse("2.0.0-alpha.2").unwrap(),
            update_notice: Arc::clone(&notice),
            updater_warning: Arc::clone(&warning),
        };

        let result = vosu_proptest::bounded!(updater.check_update()).unwrap();
        assert!(matches!(
            result,
            crate::server::service::UpdateCheckRouteResult::Available { ref version }
                if version == "2.0.0-alpha.3"
        ));
        assert_eq!(
            notice.read().as_ref().map(UpdateNotice::view),
            Some(serde_json::json!({
                "version": "2.0.0-alpha.3",
                "major": false,
                "release_url": null,
            }))
        );

        vosu_proptest::bounded!(updater.clear_quarantine()).unwrap();
        assert!(!quarantine_file.exists());
        assert!(warning.read().is_none());

        server.abort();
    }

    #[tokio::test]
    async fn runtime_updater_check_reports_managed_externally_when_program_dir_unwritable() {
        let dir = tempfile::tempdir().unwrap();
        let updater = RuntimeUpdater {
            program: dir.path().join("missing").join("vosu"),
            program_dir: dir.path().join("missing"),
            shutdown: CancellationToken::new(),
            client: StreamingClient::production(),
            release_api: crate::updater::LATEST_RELEASE_API.to_owned(),
            version: semver::Version::new(2, 0, 0),
            update_notice: Arc::new(parking_lot::RwLock::new(None)),
            updater_warning: Arc::new(parking_lot::RwLock::new(None)),
        };
        let result = vosu_proptest::bounded!(updater.check_update()).unwrap();
        assert!(matches!(
            result,
            crate::server::service::UpdateCheckRouteResult::ManagedExternally
        ));
    }

    #[test]
    fn dashboard_status_omits_optional_warnings_and_migration_summary_when_none() {
        let mut empty = serde_json::json!({"instances": [], "available": true, "update": null});
        attach_optional_status_fields(&mut empty, None, None, None, None);
        let obj = empty.as_object().unwrap();
        assert!(!obj.contains_key("capability_warning"));
        assert!(!obj.contains_key("import_warning"));
        assert!(!obj.contains_key("updater_warning"));
        assert!(!obj.contains_key("migration_summary"));

        let mut populated = serde_json::json!({"instances": [], "available": true, "update": null});
        let summary = crate::migration::MigrationSummary {
            disabled_legacy_tools: vec!["old-tool".into()],
            pending_replacements: vec!["official-tool".into()],
            migrated_sources: 2,
            intents: Vec::new(),
        };
        attach_optional_status_fields(
            &mut populated,
            Some("cap warning"),
            Some("import failed"),
            Some("quarantined update"),
            Some(&summary),
        );
        assert_eq!(populated["capability_warning"], "cap warning");
        assert_eq!(populated["import_warning"], "import failed");
        assert_eq!(populated["updater_warning"], "quarantined update");
        assert_eq!(
            populated["migration_summary"],
            serde_json::json!({
                "disabled_legacy_tools": ["old-tool"],
                "pending_replacements": ["official-tool"],
                "migrated_sources": 2,
            })
        );
    }
}

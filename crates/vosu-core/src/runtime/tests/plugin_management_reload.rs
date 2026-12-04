use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

#[tokio::test]
async fn refused_plugin_keeps_unmet_manifest_dependency_in_dashboard_listing() {
    vosu_proptest::bounded!(async {
        let fixture = fixture().await;
        let package = tempfile::tempdir().unwrap();
        std::fs::write(
            package.path().join("manifest.toml"),
            "\
            manifest_version=1\nkind='plugin'\nid='test.refused'\nname='Refused'\n\
            version='1.0.0'\nhost='*'\nabi_version=1\nruntime='process'\n\
            [[requires]]\nid='action:test.missing.run'\nversion='^1'\n",
        )
        .unwrap();
        fixture.management.roster.write().refused(
            PluginInstanceId::new(3),
            Trust::User,
            Some(package.path().into()),
            "load error".into(),
        );
        let (status, list) = fixture.call(Method::GET, "/api/plugins", Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        let view = list["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["detail"] == "load error")
            .unwrap();
        assert_eq!(view["id"], Value::Null);
        assert_eq!(view["state"], "failed");
        assert_eq!(
            view["dependencies"],
            json!([{
                "plugin_id": null, "name": "action:test.missing.run", "satisfied": false,
                "optional": false, "capabilities": ["action:test.missing.run"],
            }])
        );
        fixture.shutdown().await;
    });
}

#[tokio::test]
async fn dev_plugin_folder_approval_survives_rebuild_and_can_be_revoked() {
    vosu_proptest::bounded!(async {
        let fixture = fixture().await;
        let pending = fixture.plugin(PROCESS_ID).await;
        let path = format!("/api/plugins/{PROCESS_ID}/approval");
        let mut review = pending["approval"].clone();
        review["trust_folder"] = pending["provenance"]["path"].clone();
        let (status, running) = fixture.call(Method::POST, &path, review).await;
        assert_eq!(status, StatusCode::OK, "{running}");
        assert_eq!(running["state"], "running");
        assert_eq!(running["folder_trust"], true);
        std::fs::write(fixture.package.path().join("lib/plugin.bin"), b"recompiled").unwrap();
        let (status, restarted) = fixture
            .call(
                Method::POST,
                &format!("/api/plugins/{PROCESS_ID}/restart"),
                json!({"generation": running["generation"]}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{restarted}");
        assert_eq!(restarted["state"], "running");
        assert_ne!(restarted["generation"], running["generation"]);
        let (status, revoked) = fixture.call(Method::DELETE, &path, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{revoked}");
        assert_eq!(revoked["folder_trust"], false);
        assert_eq!(revoked["state"], "approval_required");
        fixture.shutdown().await;
    });
}

#[tokio::test]
async fn dev_plugin_restart_refuses_in_process_switch_without_dlopen() {
    vosu_proptest::bounded!(async {
        let fixture = fixture().await;
        let (status, body) = send(
            &fixture.management,
            Method::GET,
            "/api/plugins",
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let list: Value = serde_json::from_str(&body).unwrap();
        let entry = list["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == PROCESS_ID)
            .unwrap();
        let (status, body) = send(
            &fixture.management,
            Method::POST,
            &format!("/api/plugins/{PROCESS_ID}/approval"),
            entry["approval"].clone(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let running: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(running["state"], "running");
        let generation = running["generation"].as_u64().unwrap();

        // Switch manifest to `runtime = 'in-process'` while the library file
        // contains non-ELF dummy bytes: reload must reject `in-process` BEFORE
        // attempting `dlopen` (even in debug builds) and leave the running
        // generation intact.
        let manifest_path = fixture.package.path().join("manifest.toml");
        let original = std::fs::read_to_string(&manifest_path).unwrap();
        let in_process = original
            .replacen("runtime = 'process'", "runtime = 'in-process'", 1)
            .replacen("runtime = \"process\"", "runtime = \"in-process\"", 1)
            .replacen("runtime='process'", "runtime='in-process'", 1);
        assert_ne!(in_process, original);
        std::fs::write(&manifest_path, &in_process).unwrap();

        let (status, body) = send(
            &fixture.management,
            Method::POST,
            &format!("/api/plugins/{PROCESS_ID}/restart"),
            json!({"generation": generation}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        let err: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(err["code"], "invalid_manifest");
        assert_eq!(
            err["error"],
            "cannot switch a running process plugin to in-process on restart"
        );

        let (status, body) = send(
            &fixture.management,
            Method::GET,
            "/api/plugins",
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let list: Value = serde_json::from_str(&body).unwrap();
        let after = list["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == PROCESS_ID)
            .unwrap();
        assert_eq!(after["state"], "running");
        assert_eq!(after["version"], "1.0.0");
        assert_eq!(after["generation"], generation);

        fixture.shutdown().await;
    });
}

#[tokio::test]
async fn dev_plugin_restart_syncs_metadata_after_swap_failure_and_keeps_it_on_pre_swap_refusal() {
    struct ToggleIoLauncher {
        fail_io: Arc<AtomicBool>,
        ready: Arc<RecordingLauncher>,
    }
    impl ProcessLauncher for ToggleIoLauncher {
        fn launch(&self, launch: ProcessLaunch<'_>) -> Result<Arc<dyn ProcessEndpoint>, HostError> {
            if self.fail_io.load(Ordering::Acquire) {
                return Err(HostError::Io(std::io::Error::other(
                    "simulated post-swap launcher io error",
                )));
            }
            self.ready.launch(launch)
        }
    }

    vosu_proptest::bounded!(async {
        let root = tempfile::tempdir().unwrap();
        let logger = crate::logging::Logger::new(
            root.path(),
            crate::logging::LoggerOptions::default(),
            Arc::new(crate::logging::StdoutConsole),
        )
        .unwrap();
        let config = root.path().join("config");
        let settings = Arc::new(
            crate::config::ConfigStore::initialize(root.path().join("vosu.toml"))
                .await
                .unwrap(),
        );
        let host = PluginHost::new(
            logger.clone(),
            Arc::new(plugin::settings::PluginSettingsService::new(Arc::new(
                plugin::settings::PluginSettingsStore::open(root.path()),
            ))),
            tokio::runtime::Handle::current(),
        );
        let fail_io = Arc::new(AtomicBool::new(false));
        host.install_process_launcher(Arc::new(ToggleIoLauncher {
            fail_io: Arc::clone(&fail_io),
            ready: RecordingLauncher::new(LaunchBehavior::Ready),
        }))
        .unwrap();

        let package = tempfile::tempdir().unwrap();
        write_development_package(
            package.path(),
            PROCESS_ID,
            "u0-target",
            "process",
            "plugin.bin",
            b"process library bytes",
        )
        .unwrap();
        let manifest_path = package.path().join("manifest.toml");
        let initial_manifest = std::fs::read_to_string(&manifest_path).unwrap();

        let loaded = plugin::load_development(
            &semver::Version::parse("2.0.0-alpha.1").unwrap(),
            &plugin::ValidationSnapshot::default(),
            package.path(),
            false,
        )
        .unwrap();
        let instance = PluginInstanceId::new(401);
        let created = host.create_instance(instance, &loaded, root.path().into(), None);
        assert!(created.is_ok(), "{created:?}");

        let mut roster = Roster::default();
        roster.loaded(
            instance,
            Trust::User,
            Some(package.path().to_owned()),
            &loaded,
            created.map_err(|error| error.to_string()),
        );
        let management = Arc::new(
            PluginManagement::new(
                Arc::clone(&host),
                Arc::new(ApprovalStore::open(&config)),
                roster,
            )
            .with_version(semver::Version::parse("2.0.0-alpha.1").unwrap()),
        );

        let (status, body) = send(&management, Method::GET, "/api/plugins", Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let list: Value = serde_json::from_str(&body).unwrap();
        let initial = list["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == PROCESS_ID)
            .unwrap();
        assert_eq!(initial["state"], "running");
        assert_eq!(initial["version"], "1.0.0");
        let generation = initial["generation"].as_u64().unwrap();

        // Update version to 1.3.0 on disk.
        let updated_manifest = initial_manifest
            .replacen("version = '1.0.0'", "version = '1.3.0'", 1)
            .replacen("version = \"1.0.0\"", "version = \"1.3.0\"", 1)
            .replacen("version='1.0.0'", "version='1.3.0'", 1);
        assert_ne!(updated_manifest, initial_manifest);
        std::fs::write(&manifest_path, &updated_manifest).unwrap();

        // 1. Pre-swap refusal (stale generation): ManagedPlugin must remain at 1.0.0.
        let (status, body) = send(
            &management,
            Method::POST,
            &format!("/api/plugins/{PROCESS_ID}/restart"),
            json!({"generation": generation + 99}),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        let (status, body) = send(&management, Method::GET, "/api/plugins", Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let after_stale: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(after_stale["plugins"][0]["version"], "1.0.0");

        // 2. Post-swap failure (HostError::Io after supervisor swapped its template):
        // returns 500 start_failed, AND ManagedPlugin stays synchronized at 1.3.0!
        fail_io.store(true, Ordering::Release);
        let (status, body) = send(
            &management,
            Method::POST,
            &format!("/api/plugins/{PROCESS_ID}/restart"),
            json!({"generation": generation}),
        )
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        let (status, body) = send(&management, Method::GET, "/api/plugins", Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let after_post_swap_err: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(after_post_swap_err["plugins"][0]["version"], "1.3.0");

        host.destroy_all(Duration::from_secs(2));
        settings.shutdown().await.unwrap();
        logger.shutdown().await.unwrap();
    });
}

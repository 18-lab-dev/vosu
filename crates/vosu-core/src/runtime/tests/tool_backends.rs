//! A tool's native backend from discovery to the process launch, over the real
//! registry, catalog stores, approval gate and plugin host. Only the process
//! itself is a recording one.
use std::{sync::Arc, time::Instant};

use axum::{
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode},
};
use serde_json::{Value, json};
use vosu_proptest::bounded;

use super::{
    package_swap,
    plugin_management::{PluginManagement, Roster},
};
use crate::{
    catalog::{
        install::RuntimeHandoff as _,
        sources::{SourceIdentity, SourceInput},
    },
    plugin::{process::control::StartupStage, test_support::LaunchBehavior},
    tools::{
        backend_owner::{BackendOwner, DataChoice},
        vanished::GRACE,
    },
};

#[path = "tool_backends/migration.rs"]
mod migration;
#[path = "tool_backends/rig.rs"]
mod rig;
use rig::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_backend_follows_its_tool_from_review_to_removal() {
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        let folder = tool_folder(base.path());
        write_tool(&folder, b"one", "");
        let rig = Rig::open(base.path(), Vec::new()).await;

        // One review: nothing runs before it, and it also trusts the page.
        let view = rig.view().await;
        assert_eq!(view["status"], "untrusted");
        assert_eq!(view["backend"]["state"], "approval_required");
        assert_eq!(view["backend"]["origin"], json!({"kind": "local"}));
        assert_eq!(
            view["backend"]["page_actions"],
            json!([{"name": "run", "title": "run"}])
        );
        let shown = digest(&folder);
        assert_eq!(
            view["backend"]["approval"],
            json!({"required": true, "approved": false, "trusted_folder": false, "folder": null,
                "backend_sha256": hex(shown.backend_sha256), "library_sha256": hex(shown.library_sha256)})
        );
        assert_eq!(rig.launches(), 0);
        let (status, _) = rig.send(Method::POST, "/meter/launch", Value::Null).await;
        assert_ne!(status, StatusCode::OK);

        // Only what was shown can be approved, and only without a folder.
        let manifest = view["manifest_sha256"].clone();
        let stale = json!({"manifest_sha256": manifest, "backend_sha256": hex([1; 32]), "library_sha256": hex([2; 32])});
        let (status, body) = rig
            .send(Method::POST, "/meter/backend/approval", stale)
            .await;
        assert_eq!(
            (status, &body["code"]),
            (StatusCode::CONFLICT, &json!("approval_stale"))
        );
        let folder_grant = json!({"manifest_sha256": manifest, "backend_sha256": hex(shown.backend_sha256),
            "library_sha256": hex(shown.library_sha256), "trust_folder": folder.canonicalize().unwrap()});
        let (status, _) = rig
            .send(Method::POST, "/meter/backend/approval", folder_grant)
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(rig.launches(), 0);
        let (status, view) = rig.approve().await;
        assert_eq!(status, StatusCode::OK, "{view}");
        assert_eq!(
            (&view["status"], &view["trusted"]),
            (&json!("running"), &json!(true))
        );
        assert_eq!(view["backend"]["state"], "running");
        assert_eq!(rig.launches(), 1);
        rig.settle().await;
        assert_eq!(rig.launches(), 1, "a settled backend is left alone");
        let (status, _) = rig.send(Method::POST, "/meter/launch", Value::Null).await;
        assert_eq!(status, StatusCode::OK);

        // The approval alone does not keep an untrusted tool's code running.
        rig.registry.set_trusted("meter", false).unwrap();
        rig.settle().await;
        assert_eq!(rig.state().await, "approval_required");
        assert_eq!(rig.launcher.launches()[0].endpoint.destroy_calls(), 1);
        rig.approve().await;
        assert_eq!(rig.state().await, "running");
        assert_eq!(rig.launches(), 2);

        // It stops and starts with the tool.
        rig.send(Method::POST, "/meter/disable", Value::Null).await;
        assert_eq!(rig.state().await, "stopped");
        assert_eq!(rig.launcher.launches()[1].endpoint.destroy_calls(), 1);
        rig.send(Method::POST, "/meter/enable", Value::Null).await;
        rig.settle().await;
        assert_eq!(rig.state().await, "running");
        assert_eq!(rig.launches(), 3);

        // Taking the approval back stops it; the tool then needs it again.
        let (status, view) = rig
            .send(Method::DELETE, "/meter/backend/approval", Value::Null)
            .await;
        assert_eq!(status, StatusCode::OK, "{view}");
        assert_eq!(view["backend"]["state"], "approval_required");
        assert_eq!(view["status"], "blocked");
        let (status, body) = rig
            .send(Method::DELETE, "/meter/backend/approval", Value::Null)
            .await;
        assert_eq!(
            (status, &body["code"]),
            (StatusCode::BAD_REQUEST, &json!("approval_not_applicable"))
        );
        rig.approve().await;
        assert_eq!(rig.state().await, "running");

        std::fs::remove_dir_all(&folder).unwrap();
        rig.settle().await;
        assert_eq!(rig.launcher.launches()[3].endpoint.destroy_calls(), 1);
        assert!(
            !rig.host
                .validation_snapshot()
                .providers
                .iter()
                .any(|p| p.id.contains("meter"))
        );
        rig.close().await;
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn a_status_reads_no_file_and_a_restart_reads_them_all_again() {
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        let folder = base.path().join("dev/meter");
        write_tool(&folder, b"one", "");
        let rig = Rig::open(base.path(), vec![folder.clone()]).await;
        rig.approve().await;
        let running = rig.view().await;
        assert_eq!(running["backend"]["state"], "running");

        // A rebuild: the running backend and what is shown about it stay.
        std::fs::write(folder.join("backend/lib/meter.bin"), b"two").unwrap();
        rig.settle().await;
        assert_eq!(rig.view().await, running);

        let generation = running["backend"]["generation"].clone();
        let restart = |generation: Value| {
            rig.send(
                Method::POST,
                "/meter/backend/restart",
                json!({"generation": generation}),
            )
        };
        let (status, body) = restart(json!(77)).await;
        assert_eq!(
            (status, &body["code"]),
            (StatusCode::CONFLICT, &json!("generation_changed"))
        );
        let (status, view) = restart(generation).await;
        assert_eq!(status, StatusCode::OK, "{view}");
        assert_eq!(view["backend"]["state"], "approval_required");
        assert_eq!(view["backend"]["reason"], "approval_changed");
        assert_eq!(
            view["backend"]["approval"]["library_sha256"],
            hex(digest(&folder).library_sha256)
        );
        assert_eq!(rig.launches(), 1);

        // Trusting the development folder covers the next rebuild.
        let shown = &view["backend"]["approval"];
        assert_eq!(shown["folder"], json!(folder.canonicalize().unwrap()));
        let grant = json!({"manifest_sha256": view["manifest_sha256"], "backend_sha256": shown["backend_sha256"],
            "library_sha256": shown["library_sha256"], "trust_folder": shown["folder"]});
        let (_, view) = rig
            .send(Method::POST, "/meter/backend/approval", grant)
            .await;
        assert_eq!(view["backend"]["state"], "running");
        assert_eq!(view["backend"]["approval"]["trusted_folder"], true);
        std::fs::write(folder.join("backend/lib/meter.bin"), b"three").unwrap();
        let (_, view) = restart(view["backend"]["generation"].clone()).await;
        assert_eq!(view["backend"]["state"], "running", "{view}");
        assert_eq!(rig.launches(), 3);

        // The grant is the backend's own: it does not grow with it, while the
        // page may ask for more.
        let edit = |extra: &str| {
            write_tool(&folder, b"four", extra);
        };
        let manifest = folder.join("manifest.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        let page = text.replacen(
            "[ui]",
            "[[optional]]\nid='field:vosu.play'\nversion='*'\n[ui]",
            1,
        );
        std::fs::write(&manifest, page).unwrap();
        rig.settle().await;
        assert_eq!(rig.state().await, "running", "{}", rig.view().await);
        edit("[[backend.optional]]\nid='field:vosu.play'\nversion='*'");
        rig.settle().await;
        assert_eq!(rig.state().await, "approval_required");
        rig.close().await;
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crashed_backend_blocks_its_tool_until_it_is_back() {
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        write_tool(&tool_folder(base.path()), b"one", "");
        let rig = Rig::open(base.path(), Vec::new()).await;
        rig.approve().await;
        rig.crash();
        rig.wait_state("backoff").await;
        let view = rig.view().await;
        assert_eq!(view["status"], "blocked");
        assert_eq!(view["backend"]["reason"], "exited");
        assert_eq!(view["backend"]["crash_events"], 1);
        rig.wait_state("running").await;
        assert_eq!(rig.view().await["status"], "running");
        assert_eq!(rig.launches(), 2);

        // It crashes again after its files changed: it stays down, however
        // often the registry looks, until the user restarts it.
        std::fs::write(tool_folder(base.path()).join("backend/extra"), "x").unwrap();
        rig.crash();
        rig.wait_state("failed").await;
        rig.settle().await;
        let view = rig.view().await;
        assert_eq!(view["backend"]["reason"], "backend_changed", "{view}");
        assert_eq!(rig.launches(), 2);
        std::fs::remove_file(tool_folder(base.path()).join("backend/extra")).unwrap();
        let generation = view["backend"]["generation"].clone();
        let (_, view) = rig
            .send(
                Method::POST,
                "/meter/backend/restart",
                json!({"generation": generation}),
            )
            .await;
        assert_eq!(view["backend"]["state"], "running", "{view}");
        rig.close().await;
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backend_waits_for_what_it_requires() {
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        let needs = "[[backend.requires]]\nid='field:vosu.play'\nversion='*'";
        write_tool(&tool_folder(base.path()), b"one", needs);
        let rig = Rig::open(base.path(), Vec::new()).await;
        rig.approve().await;
        assert_eq!(rig.state().await, "running", "{}", rig.view().await);
        *rig.providers.missing.lock() = Some("field:vosu.play");
        rig.settle().await;
        let view = rig.view().await;
        assert_eq!(view["backend"]["state"], "waiting");
        assert!(
            view["status_detail"]
                .as_str()
                .unwrap()
                .contains("field:vosu.play")
        );
        assert_eq!(view["backend"]["requires"][0]["satisfied"], false);
        assert_eq!(rig.launcher.launches()[0].endpoint.destroy_calls(), 1);
        *rig.providers.missing.lock() = None;
        rig.settle().await;
        assert_eq!(rig.state().await, "running");
        rig.close().await;
    });
}

/// Native code may read private osu! fields, for example where the game's
/// files are. No page may even ask whether they exist.
#[tokio::test(flavor = "multi_thread")]
async fn a_backend_may_require_private_osu_fields_that_no_page_sees() {
    const PRIVATE: &str = "field:vosu.osu.internal.paths.current";
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        let needs = format!("[[backend.requires]]\nid='{PRIVATE}'\nversion='^1.0.0'");
        write_tool(&tool_folder(base.path()), b"one", &needs);
        let rig = Rig::open(base.path(), Vec::new()).await;
        assert_eq!(rig.state().await, "waiting");
        let osu = crate::plugin::load_bundled(
            &semver::Version::parse(VERSION).unwrap(),
            &crate::plugin::ValidationSnapshot::default(),
            &[crate::plugin::BundledPlugin {
                manifest: "kind='plugin'\nmanifest_version=1\nid='vosu.osu'\nname='osu!'\nversion='1.0.0'\nhost='>=2.0.0-alpha.1, <3.0.0'\nabi_version=1\nruntime='in-process'\n[[provides]]\nid='field:vosu.osu'\nversion='1.4.0'\nschema='osu.json'\n",
                settings_schema: None,
                namespace_schemas: &[
                    r#"{"title":"vosu.osu","version":"1.4.0","type":"object","properties":{}}"#,
                ],
                action_schemas: &[],
                vtable: vosu_plugin_testkit::echo::vosu_plugin_vtable,
            }],
        )
        .unwrap();
        let instance = crate::plugin::PluginInstanceId::new(1);
        rig.host
            .create_instance(instance, &osu[0], base.path().join("osu"), None)
            .unwrap();
        rig.settle().await;
        rig.approve().await;
        let view = rig.view().await;
        assert_eq!(view["status"], "running", "{view}");
        assert_eq!(
            view["backend"]["requires"],
            json!([{"id": PRIVATE, "version": "^1.0.0", "satisfied": true, "provider": "vosu.osu"}])
        );
        for hidden in [PRIVATE, "field:vosu.osu.internal"] {
            assert_eq!(rig.host.installed_capability_version(hidden), None);
            assert_eq!(rig.host.installed_capability_provider(hidden), None);
        }
        assert!(
            rig.host
                .installed_capability_version("field:vosu.osu.play")
                .is_some()
        );
        rig.close().await;
    });
}

/// Another source's tool with the same id gets no setting, secret or file
/// before the user chooses, also when only one kind is left.
#[tokio::test(flavor = "multi_thread")]
async fn another_source_gets_nothing_before_the_user_chooses() {
    for (keep_data, keep_settings, choice) in [
        (true, true, "hand_over"),
        (true, true, "delete"),
        (false, true, "hand_over"),
        (true, false, "hand_over"),
    ] {
        bounded!(async {
            let base = tempfile::tempdir().unwrap();
            write_tool(&tool_folder(base.path()), b"one", "");
            record(base.path(), ACME, true);
            let rig = Rig::open(base.path(), Vec::new()).await;
            assert_eq!(rig.state().await, "running", "{}", rig.view().await);
            let values =
                json!([{"uniqueID": "API_KEY", "value": SECRET}, {"uniqueID": "rate", "value": 7}]);
            let (status, body) = rig
                .send(Method::POST, "/meter/settings/backend", values)
                .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            rig.write_data();
            // The user deleted one of the two; the owner stays.
            if !keep_data {
                rig.registry.remove_installed_data("meter").await.unwrap();
            }
            if !keep_settings {
                rig.registry
                    .remove_installed_settings("meter")
                    .await
                    .unwrap();
            }
            rig.close().await;

            write_tool(&tool_folder(base.path()), b"theirs", "");
            record(base.path(), OTHER, true);
            let rig = Rig::open(base.path(), Vec::new()).await;
            let view = rig.view().await;
            assert_eq!(view["backend"]["state"], "data_owner", "{view}");
            assert_eq!(view["status"], "blocked");
            assert_eq!(rig.launches(), 0);
            let question = &view["backend"]["data_owner"];
            assert_eq!(question["from"], json!({"kind": "catalog", "source": ACME}));
            assert_eq!(question["to"], json!({"kind": "catalog", "source": OTHER}));
            assert_eq!(question["settings"], if keep_settings { 2 } else { 0 });
            assert_eq!(question["secrets"], keep_settings);
            assert_eq!(
                question["paths"].as_array().unwrap().len(),
                usize::from(keep_data)
            );
            // Neither read nor written through the settings either.
            let (_, settings) = rig.send(Method::GET, "/meter/settings", Value::Null).await;
            assert_eq!(settings["backend"]["values"]["rate"], 1, "{settings}");
            assert_eq!(settings["backend"]["secrets"]["API_KEY"], false);
            let (status, body) = rig
                .send(
                    Method::POST,
                    "/meter/settings/backend",
                    json!([{"uniqueID": "rate", "value": 9}]),
                )
                .await;
            assert_eq!(
                (status, &body["code"]),
                (StatusCode::CONFLICT, &json!("data_owner"))
            );
            // A question nobody asked is not answered.
            let wrong = json!({"choice": "delete", "from": null, "to": question["to"]});
            let (status, body) = rig.send(Method::POST, "/meter/backend/data", wrong).await;
            assert_eq!(
                (status, &body["code"]),
                (StatusCode::CONFLICT, &json!("data_owner_changed"))
            );
            assert_eq!(rig.data().exists(), keep_data);

            let (status, view) = rig.answer(choice).await;
            assert_eq!(status, StatusCode::OK, "{view}");
            assert_eq!(view["backend"]["state"], "running", "{view}");
            let kept = choice == "hand_over";
            assert_eq!(rig.data().exists(), keep_data && kept);
            assert_eq!(
                rig.settings().len(),
                if keep_settings && kept { 2 } else { 0 }
            );
            let init = rig.launcher.launches()[0].init.clone();
            let delivered = init.windows(SECRET.len()).any(|w| w == SECRET.as_bytes());
            assert_eq!(delivered, keep_settings && kept);
            rig.close().await;
        });
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn unowned_data_asks_and_the_owner_goes_with_the_last_of_its_data() {
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        write_tool(&tool_folder(base.path()), b"one", "");
        std::fs::create_dir_all(base.path().join("tool-data/meter")).unwrap();
        let rig = Rig::open(base.path(), Vec::new()).await;
        rig.approve().await;
        let view = rig.view().await;
        assert_eq!(view["backend"]["state"], "data_owner", "{view}");
        assert_eq!(view["backend"]["data_owner"]["from"], Value::Null);
        rig.answer("hand_over").await;
        assert_eq!(rig.state().await, "running");

        // Both settings stores and the data are one tool's, chosen apart.
        rig.send(
            Method::POST,
            "/meter/settings/backend",
            json!([{"uniqueID": "rate", "value": 3}]),
        )
        .await;
        let page = base.path().join("config/tools/settings/meter.json");
        std::fs::create_dir_all(page.parent().unwrap()).unwrap();
        std::fs::write(&page, "{}").unwrap();
        let owner = || rig.registry.backend_owners().owner("meter").unwrap();
        assert_eq!(owner(), Some(BackendOwner::Local {}));
        rig.registry
            .remove_installed_settings("meter")
            .await
            .unwrap();
        assert!(!page.exists() && rig.settings().is_empty());
        assert_eq!(owner(), Some(BackendOwner::Local {}), "the data is left");
        rig.registry.remove_installed_data("meter").await.unwrap();
        assert_eq!(owner(), None);
        rig.close().await;
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn a_catalog_tool_is_trusted_by_its_source_or_its_approval_and_loses_both() {
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        write_tool(&tool_folder(base.path()), b"one", "");
        record(base.path(), ACME, false);
        let rig = Rig::open(base.path(), Vec::new()).await;
        let source = SourceIdentity::parse(ACME).unwrap().identity;
        rig.catalog
            .replace_sources(vec![SourceInput {
                source: ACME.into(),
                enabled: true,
            }])
            .await
            .unwrap();
        assert_eq!(rig.view().await["status"], "untrusted");
        assert_eq!(rig.state().await, "approval_required");

        // A trusted source needs no approval.
        rig.catalog.set_trust(source.clone(), true).await.unwrap();
        let view = rig.view().await;
        assert_eq!(view["status"], "running", "{view}");
        assert_eq!(view["backend"]["approval"]["required"], false);
        rig.catalog.set_trust(source.clone(), false).await.unwrap();
        let view = rig.view().await;
        assert_eq!(
            (&view["status"], &view["trusted"]),
            (&json!("untrusted"), &json!(false))
        );
        assert_eq!(rig.launcher.launches()[0].endpoint.destroy_calls(), 1);

        // Neither does an approved one, until trust in the source is revoked.
        let (status, view) = rig.approve().await;
        assert_eq!(status, StatusCode::OK, "{view}");
        assert_eq!(
            (&view["status"], &view["trusted"]),
            (&json!("running"), &json!(true))
        );
        rig.catalog.set_trust(source.clone(), true).await.unwrap();
        rig.catalog.set_trust(source, false).await.unwrap();
        let view = rig.view().await;
        assert_eq!(view["backend"]["state"], "approval_required", "{view}");
        assert_eq!(view["status"], "untrusted");
        rig.close().await;
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_starts_while_the_package_is_being_replaced() {
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        write_tool(&tool_folder(base.path()), b"one", "");
        record(base.path(), OFFICIAL, false);
        let rig = Rig::open(base.path(), Vec::new()).await;
        assert_eq!(rig.state().await, "running", "{}", rig.view().await);
        let handoff = Arc::clone(&rig.handoff);
        let held = tokio::task::spawn_blocking(move || handoff.stop_process("tool.meter"));
        assert_eq!(held.await.unwrap(), Ok(true));
        rig.settle().await;
        assert_eq!(rig.state().await, "stopped");
        let (status, body) = rig
            .send(
                Method::POST,
                "/meter/backend/restart",
                json!({"generation": 1}),
            )
            .await;
        assert_eq!(
            (status, &body["code"]),
            (StatusCode::CONFLICT, &json!("busy"))
        );
        assert_eq!(rig.launches(), 1);
        let handoff = Arc::clone(&rig.handoff);
        tokio::task::spawn_blocking(move || handoff.resume_process("tool.meter"))
            .await
            .unwrap();
        assert_eq!(rig.state().await, "running");

        // The catalog's tampered files stay refused, whoever vouches for them.
        std::fs::write(tool_folder(base.path()).join("backend/lib/meter.bin"), "x").unwrap();
        let generation = rig.view().await["backend"]["generation"].clone();
        let (_, view) = rig
            .send(
                Method::POST,
                "/meter/backend/restart",
                json!({"generation": generation}),
            )
            .await;
        assert_eq!(view["backend"]["state"], "failed", "{view}");
        assert_eq!(view["backend"]["reason"], "backend_changed");
        rig.close().await;
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn official_to_local_and_back_each_ask_once_and_never_use_the_records_trust() {
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        write_tool(&tool_folder(base.path()), b"official", "");
        record(base.path(), OFFICIAL, false);
        let rig = Rig::open(base.path(), Vec::new()).await;
        rig.write_data();
        assert_eq!(rig.state().await, "running");

        // Only this build's owner can replace official tools, and is told how
        // much data that hands over. The list, read all the time, never
        // measures it.
        rig.registry.set_local_official(true);
        let bytes = |view: &Value| view["local_build_data"]["paths"][0]["bytes"].clone();
        assert_eq!(bytes(&rig.view().await), 3);
        let (_, listed) = rig.send(Method::GET, "", Value::Null).await;
        assert_eq!(bytes(&listed["tools"][0]), Value::Null);
        assert_eq!(
            listed["tools"][0]["local_build_data"]["to"],
            json!({"kind": "local"})
        );

        // Without the confirmation nothing changes.
        let refused = rig.import(b"local", true, false).await.unwrap_err();
        assert!(refused.contains("another source"), "{refused}");
        assert!(!rig.local_build());
        assert_eq!(rig.launches(), 1);

        // Imported without an approval, it does not run on the record's trust.
        rig.import(b"local", false, false).await.unwrap();
        let view = rig.view().await;
        assert_eq!(
            (&view["source"], &view["local_build"]),
            (&json!("user"), &json!(true))
        );
        assert_eq!(view["status"], "untrusted", "{view}");
        assert_eq!(view["backend"]["state"], "approval_required");
        assert_eq!(rig.launches(), 1);

        rig.import(b"local", true, true).await.unwrap();
        assert_eq!(rig.state().await, "running", "{}", rig.view().await);
        assert_eq!(rig.view().await["version"], "9.0.0");
        // The second local build has the same origin and does not ask.
        rig.import(b"local two", true, false).await.unwrap();
        assert_eq!(rig.state().await, "running");
        assert!(rig.data().join("queue").is_file());
        rig.close().await;

        // It stays local across a restart, then the catalog version returns.
        let rig = Rig::open(base.path(), Vec::new()).await;
        assert_eq!(rig.state().await, "running");
        assert_eq!(rig.view().await["source"], "user");
        rig.close().await;
        std::fs::remove_dir_all(tool_folder(base.path())).unwrap();
        write_tool(&tool_folder(base.path()), b"official", "");
        record(base.path(), OFFICIAL, false);
        let rig = Rig::open(base.path(), Vec::new()).await;
        assert_eq!(rig.state().await, "data_owner");
        rig.answer("hand_over").await;
        assert_eq!(rig.state().await, "running");
        rig.close().await;
        let rig = Rig::open(base.path(), Vec::new()).await;
        assert_eq!(rig.state().await, "running");
        rig.close().await;
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_build_that_does_not_start_gives_everything_back() {
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        let folder = tool_folder(base.path());
        write_tool(&folder, b"official", "");
        record(base.path(), OFFICIAL, false);
        let rig = Rig::open(base.path(), Vec::new()).await;
        rig.write_data();
        let before = digest(&folder);
        rig.launcher
            .set_behavior(LaunchBehavior::FailStartup(StartupStage::Create));
        let error = rig.import(b"broken", true, true).await.unwrap_err();
        assert!(error.contains("previous version was restored"), "{error}");
        rig.launcher.set_behavior(LaunchBehavior::Ready);
        assert_eq!(digest(&folder), before);
        assert!(!rig.local_build());
        assert_eq!(
            rig.registry.backend_owners().owner("meter").unwrap(),
            Some(BackendOwner::Catalog {
                source: SourceIdentity::parse(OFFICIAL).unwrap().identity
            })
        );
        let view = rig.view().await;
        assert_eq!(
            (&view["source"], &view["trusted"]),
            (&json!("official"), &json!(true))
        );
        // The old version started, or tried to, with what was its own.
        let generation = view["backend"]["generation"].clone();
        rig.send(
            Method::POST,
            "/meter/backend/restart",
            json!({"generation": generation}),
        )
        .await;
        assert_eq!(rig.state().await, "running", "{}", rig.view().await);

        // The same for a local version, whose approval is its own.
        rig.import(b"local", true, true).await.unwrap();
        let before = digest(&folder);
        rig.launcher
            .set_behavior(LaunchBehavior::FailStartup(StartupStage::Create));
        rig.import(b"broken", true, false).await.unwrap_err();
        rig.launcher.set_behavior(LaunchBehavior::Ready);
        assert_eq!(digest(&folder), before);
        assert!(rig.local_build());
        let view = rig.view().await;
        assert_eq!(view["backend"]["approval"]["approved"], true, "{view}");
        assert_eq!(view["trusted"], true);
        let leftovers: Vec<_> = std::fs::read_dir(base.path().join("tools"))
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().into_string().unwrap())
            .filter(|name| !name.starts_with(".stage") && name != ".vosu-tools-folder")
            .collect();
        assert_eq!(leftovers, ["meter"]);
        rig.close().await;
    });
}

/// A crash at any step of a replacement leaves either the old version with its
/// own data, or a new one that must ask.
#[tokio::test(flavor = "multi_thread")]
async fn a_crash_during_a_replacement_never_gives_the_new_package_the_old_data() {
    for visible in [false, true] {
        bounded!(async {
            let base = tempfile::tempdir().unwrap();
            let folder = tool_folder(base.path());
            write_tool(&folder, b"official", "");
            record(base.path(), OFFICIAL, false);
            let rig = Rig::open(base.path(), Vec::new()).await;
            rig.write_data();
            rig.installed().set_local_build("meter", true).unwrap();
            rig.close().await;
            let staged = base.path().join("tools/.stage-local");
            write_tool(&staged, b"local", "");
            let backup = base.path().join("tools/.catalog-meter");
            let stopped = package_swap::publish(&staged, &folder, Some(&backup), || {
                if visible {
                    Ok(())
                } else {
                    Err(std::io::Error::other("crash"))
                }
            });
            assert_eq!(stopped.is_ok(), visible);

            let rig = Rig::open(base.path(), Vec::new()).await;
            assert!(!backup.exists());
            assert_eq!(rig.local_build(), visible);
            if visible {
                assert_eq!(rig.state().await, "approval_required");
                rig.approve().await;
                assert_eq!(rig.state().await, "data_owner");
                assert_eq!(rig.launches(), 0);
            } else {
                assert_eq!(rig.state().await, "running", "{}", rig.view().await);
            }
            rig.close().await;
        });
    }
}

/// An installed tool and a `--tool` folder with its id.
#[tokio::test(flavor = "multi_thread")]
async fn a_development_folder_must_ask_for_the_installed_tools_data() {
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        write_tool(&tool_folder(base.path()), b"official", "");
        record(base.path(), OFFICIAL, false);
        let rig = Rig::open(base.path(), Vec::new()).await;
        rig.write_data();
        rig.close().await;
        let folder = base.path().join("dev/meter");
        write_tool(&folder, b"official", "");
        let rig = Rig::open(base.path(), vec![folder]).await;
        // The very same files: still not the installed package.
        assert_eq!(rig.state().await, "approval_required");
        rig.approve().await;
        let view = rig.view().await;
        assert_eq!(
            (&view["source"], &view["status"]),
            (&json!("dev"), &json!("blocked"))
        );
        assert_eq!(view["backend"]["state"], "data_owner", "{view}");
        // Its data is in use, so uninstalling the catalog copy keeps it.
        assert!(rig.registry.remove_installed_data("meter").await.is_err());
        assert!(
            rig.registry
                .remove_installed_settings("meter")
                .await
                .is_err()
        );
        assert!(rig.data().exists());
        rig.close().await;
    });
}

/// A running backend's settings and process are reached only through its tool,
/// which checks whose they are.
#[tokio::test(flavor = "multi_thread")]
async fn no_plugin_route_lists_or_reaches_a_running_backend() {
    use crate::server::service::PluginManagementRoutes as _;
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        write_tool(&tool_folder(base.path()), b"one", "");
        let rig = Rig::open(base.path(), Vec::new()).await;
        rig.approve().await;
        assert_eq!(rig.state().await, "running");
        let mut plugins = PluginManagement::new(
            Arc::clone(&rig.host),
            Arc::clone(&rig.approvals),
            Roster::default(),
        );
        plugins.attach_catalog(Arc::clone(&rig.catalog), Arc::clone(&rig.handoff));
        plugins.attach_tools(&rig.registry);
        let plugins = Arc::new(plugins);
        let call = async |method: Method, path: &str| {
            let request = Request::builder().method(method).uri(path);
            let request = request.body(Body::empty()).unwrap();
            let response = Arc::clone(&plugins).handle(request, "[]".into()).await;
            let status = response.status();
            let body = to_bytes(response.into_body(), 1 << 20).await.unwrap();
            (status, String::from_utf8(body.to_vec()).unwrap())
        };
        let (_, listed) = call(Method::GET, "/api/plugins").await;
        assert!(!listed.contains("meter"), "{listed}");
        for (method, action) in [
            (Method::GET, "settings"),
            (Method::POST, "settings"),
            (Method::GET, "logs"),
            (Method::POST, "approval"),
            (Method::DELETE, "approval"),
            (Method::POST, "restart"),
            (Method::POST, "stop"),
            (Method::POST, "runtime/stop"),
        ] {
            for id in ["tool.meter", "tool%2Emeter"] {
                let path = format!("/api/plugins/{id}/{action}");
                let (status, body) = call(method.clone(), &path).await;
                assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}: {body}");
                assert!(body.contains("unknown_plugin"), "{body}");
            }
        }
        assert_eq!(rig.state().await, "running");
        rig.close().await;
    });
}

/// Whoever answers, a running backend never loses the data under it.
#[tokio::test(flavor = "multi_thread")]
async fn no_answer_is_applied_while_a_backend_uses_the_data() {
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        let folder = base.path().join("dev/meter");
        write_tool(&folder, b"one", "");
        let rig = Rig::open(base.path(), vec![folder]).await;
        rig.approve().await;
        assert_eq!(rig.state().await, "running");
        rig.write_data();
        let source = SourceIdentity::parse(OFFICIAL).unwrap().identity;
        let question = rig.registry.install_data_question("meter", &source);
        let question = question.unwrap().unwrap();
        let answer = || {
            rig.registry.answer_data_question(
                "meter",
                question.from.as_ref(),
                &question.to,
                DataChoice::Delete,
            )
        };
        assert!(answer().is_err());
        assert!(rig.data().join("queue").is_file());
        rig.registry.hold_backend("meter");
        assert_eq!(answer(), Ok(true));
        assert!(!rig.data().exists());
        rig.close().await;
    });
}

/// A crash while a failed local build is undone brings the catalog version
/// back, wherever it happens after the failed files began to go.
#[tokio::test(flavor = "multi_thread")]
async fn a_crash_while_undoing_a_local_build_keeps_the_catalog_version() {
    for record_reset in [false, true] {
        bounded!(async {
            let base = tempfile::tempdir().unwrap();
            let folder = tool_folder(base.path());
            write_tool(&folder, b"official", "");
            record(base.path(), OFFICIAL, false);
            let official = digest(&folder);
            let rig = Rig::open(base.path(), Vec::new()).await;
            rig.installed().set_local_build("meter", true).unwrap();
            let installed = Arc::clone(rig.installed());
            rig.close().await;
            let backup = base.path().join("tools/.catalog-meter");
            std::fs::rename(&folder, &backup).unwrap();
            write_tool(&folder, b"failed local build", "");
            package_swap::restore(&folder, Some(&backup), || {
                if record_reset {
                    installed.set_local_build("meter", false).unwrap();
                }
                Err(std::io::Error::other("crash"))
            })
            .unwrap_err();

            let rig = Rig::open(base.path(), Vec::new()).await;
            assert_eq!(digest(&folder), official);
            let view = rig.view().await;
            assert_eq!(view["source"], "official", "{view}");
            assert_eq!(view["backend"]["state"], "running", "{view}");
            assert!(!rig.local_build());
            let left = std::fs::read_dir(base.path().join("tools")).unwrap();
            assert_eq!(left.count(), 1, "neither the backup nor the failed files");
            rig.close().await;
        });
    }
}

/// The tool `meter` by another author, with only a page.
fn write_page_only(folder: &std::path::Path) {
    std::fs::create_dir_all(folder.join("web")).unwrap();
    std::fs::write(folder.join("web/index.html"), "another author").unwrap();
    std::fs::write(
        folder.join("manifest.toml"),
        "kind='tool'\nmanifest_version=1\nid='meter'\nname='Other'\nversion='3.0.0'\n\
         host='>=2.0.0-alpha.3, <3.0.0'\n[ui]\nroot='web'\n",
    )
    .unwrap();
}

/// A new tool that does not start takes its trust and approval with it.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_first_import_leaves_no_trust_and_no_approval() {
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        let rig = Rig::open(base.path(), Vec::new()).await;
        rig.launcher
            .set_behavior(LaunchBehavior::FailStartup(StartupStage::Create));
        let error = rig.import(b"broken", true, false).await.unwrap_err();
        assert!(error.contains("it was not installed"), "{error}");
        let config = base.path().join("config");
        let approvals = std::fs::read_to_string(config.join("plugins/approvals.json")).unwrap();
        assert!(!approvals.contains("tool.meter"), "{approvals}");
        let saved = std::fs::read_to_string(config.join("tools/state.json")).unwrap();
        assert!(!saved.contains("meter"), "{saved}");
        assert_eq!(rig.registry.backend_owners().owner("meter"), Ok(None));
        write_page_only(&tool_folder(base.path()));
        rig.settle().await;
        assert_eq!(rig.view().await["status"], "untrusted");
        rig.close().await;
    });
}

/// Two local packages with one id may have two authors. Only replacing a
/// package that is still installed keeps its data without asking.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_local_package_asks_for_what_an_earlier_one_left() {
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        let rig = Rig::open(base.path(), Vec::new()).await;
        rig.import(b"first", true, false).await.unwrap();
        let values = json!([{"uniqueID": "API_KEY", "value": SECRET}]);
        rig.send(Method::POST, "/meter/settings/backend", values)
            .await;
        rig.import(b"first, rebuilt", true, false).await.unwrap();
        assert_eq!(rig.state().await, "running");
        std::fs::remove_dir_all(tool_folder(base.path())).unwrap();
        rig.settle().await;

        // With one confirmation: refused, and nothing is forgotten by asking.
        let refused = rig.import(b"second", true, false).await.unwrap_err();
        assert!(refused.contains("another source"), "{refused}");
        assert!(!tool_folder(base.path()).exists());
        let owner = || rig.registry.backend_owners().owner("meter").unwrap();
        assert_eq!(owner(), Some(BackendOwner::Local {}));

        // With a review afterwards.
        let launches = rig.launches();
        rig.import(b"second", false, false).await.unwrap();
        assert_eq!(owner(), None);
        rig.approve().await;
        let view = rig.view().await;
        assert_eq!(view["backend"]["state"], "data_owner", "{view}");
        assert_eq!(view["backend"]["data_owner"]["from"], Value::Null);
        assert_eq!(view["backend"]["data_owner"]["secrets"], true);
        assert_eq!(rig.launches(), launches);
        rig.answer("delete").await;
        assert_eq!(rig.state().await, "running");
        let init = rig.launcher.launches().last().unwrap().init.clone();
        assert!(!init.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()));
        rig.close().await;
    });
}

/// Trust saved by id does not outlive a folder deleted by hand. The next
/// package may come from anywhere.
#[tokio::test(flavor = "multi_thread")]
async fn trust_goes_with_a_folder_deleted_by_hand() {
    for source in [None, Some(ACME)] {
        bounded!(async {
            let base = tempfile::tempdir().unwrap();
            write_tool(&tool_folder(base.path()), b"one", "");
            let rig = Rig::open(base.path(), Vec::new()).await;
            rig.approve().await;
            rig.settle().await;
            std::fs::remove_dir_all(tool_folder(base.path())).unwrap();
            rig.settle().await;
            rig.registry.forget_vanished(Instant::now() + GRACE);
            rig.close().await;
            write_page_only(&tool_folder(base.path()));
            if let Some(source) = source {
                std::fs::create_dir_all(base.path().join("state")).unwrap();
                let records = json!({"format": 1, "generation": 1, "records": [{"kind": "tool",
                    "id": "meter", "version": "3.0.0", "source": source, "target": "any",
                    "sha256": "a".repeat(64), "artifact": null, "installed_for": "requested"}]});
                std::fs::write(
                    base.path().join("state/catalog-installed.json"),
                    records.to_string(),
                )
                .unwrap();
            }
            let rig = Rig::open(base.path(), Vec::new()).await;
            assert_eq!(rig.view().await["status"], "untrusted", "{source:?}");
            rig.close().await;
        });
    }
}

/// A folder that is only out of sight keeps its trust, however long.
#[tokio::test(flavor = "multi_thread")]
async fn trust_stays_while_the_tools_folder_cannot_tell() {
    type Move = fn(&std::path::Path);
    let cases: [(&str, Move, Move); 5] = [
        (
            // An unmounted drive leaves an empty folder. Someone may even put
            // another trusted tool there.
            "unmounted",
            |tools| {
                std::fs::rename(tools, tools.with_file_name("drive")).unwrap();
                std::fs::create_dir(tools).unwrap();
            },
            |tools| {
                std::fs::remove_dir_all(tools).unwrap();
                std::fs::rename(tools.with_file_name("drive"), tools).unwrap();
            },
        ),
        (
            "gone",
            |tools| std::fs::rename(tools, tools.with_file_name("drive")).unwrap(),
            |tools| std::fs::rename(tools.with_file_name("drive"), tools).unwrap(),
        ),
        (
            "being replaced",
            |tools| std::fs::rename(tools.join("meter"), tools.join(".replaced-meter")).unwrap(),
            |tools| std::fs::rename(tools.join(".replaced-meter"), tools.join("meter")).unwrap(),
        ),
        (
            "manifest being edited in a folder of another name",
            |tools| {
                std::fs::rename(tools.join("meter"), tools.join("work")).unwrap();
                std::fs::rename(tools.join("work/manifest.toml"), tools.join("work/m")).unwrap();
                std::fs::write(tools.join("work/manifest.toml"), "half").unwrap();
            },
            |tools| {
                std::fs::rename(tools.join("work/m"), tools.join("work/manifest.toml")).unwrap();
                std::fs::rename(tools.join("work"), tools.join("meter")).unwrap();
            },
        ),
        (
            "marker lost",
            |tools| {
                std::fs::rename(tools.join("meter"), tools.with_file_name("meter")).unwrap();
                std::fs::remove_file(tools.join(".vosu-tools-folder")).unwrap();
            },
            |tools| std::fs::rename(tools.with_file_name("meter"), tools.join("meter")).unwrap(),
        ),
    ];
    for (name, hide, back) in cases {
        bounded!(async {
            let base = tempfile::tempdir().unwrap();
            let tools = base.path().join("tools");
            write_tool(&tool_folder(base.path()), b"one", "");
            let rig = Rig::open(base.path(), Vec::new()).await;
            rig.approve().await;
            rig.settle().await;
            hide(&tools);
            if name == "unmounted" {
                let other = tools.join("other");
                write_page_only(&other);
                let manifest = other.join("manifest.toml");
                let text = std::fs::read_to_string(&manifest).unwrap();
                std::fs::write(&manifest, text.replace("'meter'", "'other'")).unwrap();
                rig.registry.set_trusted("other", true).unwrap();
            }
            for later in [0, 1, 2] {
                rig.settle().await;
                rig.registry.forget_vanished(Instant::now() + GRACE * later);
            }
            back(&tools);
            rig.settle().await;
            assert_eq!(rig.view().await["trusted"], true, "{name}");
            rig.close().await;
        });
    }
}

/// Deleting and copying a new build takes a moment.
#[tokio::test(flavor = "multi_thread")]
async fn trust_survives_replacing_a_folder_by_hand() {
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        write_page_only(&tool_folder(base.path()));
        let rig = Rig::open(base.path(), Vec::new()).await;
        rig.registry.set_trusted("meter", true).unwrap();
        rig.settle().await;
        for _ in 0..2 {
            std::fs::remove_dir_all(tool_folder(base.path())).unwrap();
            rig.settle().await;
            rig.registry.forget_vanished(Instant::now() + GRACE / 2);
            write_page_only(&tool_folder(base.path()));
            rig.settle().await;
            // The next absence starts counting anew.
            rig.registry.forget_vanished(Instant::now() + GRACE * 2);
            assert_eq!(rig.view().await["trusted"], true);
        }
        rig.close().await;
    });
}

/// A local build that lacks what its page requires does not stay.
#[tokio::test(flavor = "multi_thread")]
async fn a_local_build_that_lacks_something_gives_the_old_version_back() {
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        let folder = tool_folder(base.path());
        write_tool(&folder, b"official", "");
        record(base.path(), OFFICIAL, false);
        let official = digest(&folder);
        let rig = Rig::open(base.path(), Vec::new()).await;
        *rig.page_requires.lock() = "[[requires]]\nid='field:vosu.play'\nversion='*'\n";
        rig.import(b"local", true, true).await.unwrap();
        assert_eq!(rig.state().await, "running");
        let local = digest(&folder);
        assert_ne!(local, official);
        *rig.page_requires.lock() = "[[requires]]\nid='action:acme.absent.run'\nversion='^1.0.0'\n";
        for approve in [true, false] {
            let error = rig.import(b"lacking", approve, false).await.unwrap_err();
            assert!(error.contains("acme.absent"), "{error}");
            assert_eq!(digest(&folder), local);
            assert_eq!(rig.state().await, "running", "{}", rig.view().await);
        }
        rig.close().await;
    });
}

/// Its provider may also go later, or its manifest change by hand. That is its
/// own problem, not every other package's.
#[tokio::test(flavor = "multi_thread")]
async fn a_local_build_that_lacks_something_can_be_uninstalled() {
    use crate::catalog::{
        install::InstalledKind,
        installed::{InstalledGraph, plan_removal},
        resolver::BuiltinProviders,
    };
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        let folder = tool_folder(base.path());
        let needs = "[[backend.requires]]\nid='action:acme.other.run'\nversion='^1.0.0'";
        write_tool(&folder, b"local", needs);
        record(base.path(), OFFICIAL, false);
        let rig = Rig::open(base.path(), Vec::new()).await;
        let manifest = folder.join("manifest.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        let absent = "[[requires]]\nid='action:acme.absent.run'\nversion='^1.0.0'\n[ui]";
        std::fs::write(&manifest, text.replacen("[ui]", absent, 1)).unwrap();
        let plan = || {
            let installed = rig.installed();
            let graph = InstalledGraph::read(installed.layout(), &installed.snapshot()).unwrap();
            let source = SourceIdentity::parse(OFFICIAL).unwrap().identity;
            let builtins = BuiltinProviders::default();
            plan_removal(&graph, &builtins, InstalledKind::Tool, "meter", &source)
        };
        // A plan checked what a catalog version requires, so there it matters.
        assert!(plan().is_err());
        rig.installed().set_local_build("meter", true).unwrap();
        assert_eq!(plan().unwrap().removals.len(), 1);
        rig.close().await;
    });
}

/// An approval, and trust alone, cover the page that was shown. One that asks
/// for more meanwhile must be shown again.
#[tokio::test(flavor = "multi_thread")]
async fn a_review_covers_the_page_that_was_shown() {
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        let folder = tool_folder(base.path());
        write_tool(&folder, b"one", "");
        let rig = Rig::open(base.path(), Vec::new()).await;
        let ask_more = || {
            let manifest = folder.join("manifest.toml");
            let text = std::fs::read_to_string(&manifest).unwrap();
            let more = "[[optional]]\nid='field:vosu.play'\nversion='*'\n[ui]";
            std::fs::write(&manifest, text.replacen("[ui]", more, 1)).unwrap();
        };
        let body = |view: &Value| {
            let shown = &view["backend"]["approval"];
            json!({"manifest_sha256": view["manifest_sha256"],
                "backend_sha256": shown["backend_sha256"],
                "library_sha256": shown["library_sha256"]})
        };
        let shown = rig.view().await;
        ask_more();
        // Before and after vosu itself has noticed.
        for _ in 0..2 {
            let (status, answer) = rig
                .send(Method::POST, "/meter/backend/approval", body(&shown))
                .await;
            assert_eq!(
                (status, &answer["code"]),
                (StatusCode::CONFLICT, &json!("approval_stale"))
            );
            rig.settle().await;
        }
        assert_eq!(rig.view().await["trusted"], false);
        rig.approve().await;
        assert_eq!(rig.state().await, "running");

        rig.registry.set_trusted("meter", false).unwrap();
        write_page_only(&folder);
        rig.settle().await;
        let shown = rig.view().await;
        ask_more();
        rig.settle().await;
        let trust = |view: &Value| json!({"manifest_sha256": view["manifest_sha256"]});
        let (status, _) = rig.send(Method::POST, "/meter/trust", trust(&shown)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let shown = rig.view().await;
        assert_eq!(shown["trusted"], false);
        let (status, _) = rig.send(Method::POST, "/meter/trust", trust(&shown)).await;
        assert_eq!(status, StatusCode::OK);
        rig.close().await;
    });
}

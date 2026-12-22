//! A tool whose 1.x data has yet to arrive in its backend's data folder.
use std::{fs, path::Path};

use super::*;
use crate::{
    migration::tests_intents::seed_legacy_runtime,
    plugin::test_support::{host_target_triple, write_backend_package},
};
use vosu_plugin_api::manifest::PackageManifest;

/// `practice-v2` as a catalog commit leaves it, before the transfer ran.
fn install_practice(base: &Path, source: &str) {
    let folder = base.join("tools/practice-v2");
    write_backend_package(&folder, "practice-v2", "practice.bin", b"native", "").unwrap();
    let schema = json!([{"uniqueID": "lead_in_ms", "type": "number", "value": 1000}]);
    fs::write(
        folder.join("backend/settings.schema.json"),
        schema.to_string(),
    )
    .unwrap();
    let text = fs::read_to_string(folder.join("manifest.toml")).unwrap();
    let PackageManifest::Tool(tool) = PackageManifest::parse(&text).unwrap() else {
        panic!("a tool");
    };
    let digest = tool
        .backend
        .unwrap()
        .digest(&folder, "practice-v2", host_target_triple())
        .unwrap();
    let records = json!({"format": 1, "generation": 1, "records": [{
        "kind": "tool", "id": "practice-v2", "version": "1.0.0", "source": source,
        "target": host_target_triple(), "sha256": "a".repeat(64), "artifact": null,
        "backend": {"backend_sha256": hex(digest.backend_sha256),
            "library_sha256": hex(digest.library_sha256)},
        "installed_for": "requested"}]});
    fs::create_dir_all(base.join("state")).unwrap();
    fs::write(
        base.join("state/catalog-installed.json"),
        records.to_string(),
    )
    .unwrap();
}

fn legacy_practice(base: &Path) {
    let config = base.join("config");
    seed_legacy_runtime(&config, base, &["practice"]);
    fs::create_dir_all(base.join("tool-data/practice")).unwrap();
    fs::write(base.join("tool-data/practice/index.json"), "1.x").unwrap();
    fs::write(
        config.join("tools/settings/practice.json"),
        r#"{"lead_in_ms":2500}"#,
    )
    .unwrap();
}

async fn backend(rig: &Rig) -> Value {
    let (status, view) = rig.send(Method::GET, "/practice-v2", Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    view["backend"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backend_first_starts_when_its_1x_data_has_arrived() {
    bounded!(async {
        let root = tempfile::tempdir().unwrap();
        let base = root.path();
        legacy_practice(base);
        install_practice(base, OFFICIAL);
        let data = base.join("tool-data/practice-v2");

        // The once-a-second round sees the package before the transfer ran.
        let rig = Rig::open(base, Vec::new()).await;
        rig.settle().await;
        assert_eq!(backend(&rig).await["state"], "waiting");
        assert_eq!(rig.launches(), 0);
        assert!(!data.exists());
        assert_eq!(rig.registry.backend_owners().owner("practice-v2"), Ok(None));

        // It then starts by itself: the data is known to be its own.
        rig.catalog.executor().unwrap().load_committed().await;
        rig.settle().await;
        let view = backend(&rig).await;
        assert_eq!(view["state"], "running", "{view}");
        assert_eq!(view["data_owner"], Value::Null);
        assert_eq!(rig.launches(), 1);
        assert_eq!(fs::read(data.join("index.json")).unwrap(), b"1.x");
        let settings = rig.host.settings().stored_overrides("tool.practice-v2");
        assert_eq!(
            Value::Object(settings.unwrap()),
            json!({"lead_in_ms": 2500})
        );
        rig.close().await;

        let again = Rig::open(base, Vec::new()).await;
        assert_eq!(backend(&again).await["state"], "running");
        again.close().await;
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn a_collision_asks_whose_data_it_is_and_the_2_0_data_stays() {
    bounded!(async {
        let root = tempfile::tempdir().unwrap();
        let base = root.path();
        legacy_practice(base);
        install_practice(base, OFFICIAL);
        let index = base.join("tool-data/practice-v2/index.json");
        fs::create_dir_all(index.parent().unwrap()).unwrap();
        fs::write(&index, "2.0").unwrap();

        let rig = Rig::open(base, Vec::new()).await;
        assert_eq!(backend(&rig).await["state"], "waiting");
        rig.catalog.executor().unwrap().load_committed().await;
        rig.settle().await;
        let view = backend(&rig).await;
        assert_eq!(view["state"], "data_owner", "{view}");
        let question = &view["data_owner"];
        let answer = json!({"choice": "hand_over", "from": question["from"], "to": question["to"]});
        let (status, view) = rig
            .send(Method::POST, "/practice-v2/backend/data", answer)
            .await;
        assert_eq!(status, StatusCode::OK, "{view}");
        assert_eq!(view["backend"]["state"], "running", "{view}");
        assert_eq!(fs::read(&index).unwrap(), b"2.0");
        assert_eq!(
            fs::read(base.join("tool-data/practice/index.json")).unwrap(),
            b"1.x"
        );
        rig.close().await;
    });
}

/// Its data cannot be read: the tool says so and what to do, instead of
/// claiming that it is still being moved.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_transfer_is_named_and_tried_again_at_the_next_start() {
    bounded!(async {
        let root = tempfile::tempdir().unwrap();
        let base = root.path();
        legacy_practice(base);
        install_practice(base, OFFICIAL);
        let settings = base.join("config/tools/settings/practice.json");
        fs::write(&settings, "{broken").unwrap();

        let rig = Rig::open(base, Vec::new()).await;
        assert_eq!(backend(&rig).await["reason"], "migrating");
        rig.catalog.executor().unwrap().load_committed().await;
        rig.settle().await;
        let view = backend(&rig).await;
        assert_eq!(view["state"], "waiting", "{view}");
        assert_eq!(view["reason"], "migration_failed");
        let detail = view["detail"].as_str().unwrap();
        assert!(
            detail.contains("tools/settings") && detail.contains("restart vosu"),
            "{detail}"
        );
        let (_, tool) = rig.send(Method::GET, "/practice-v2", Value::Null).await;
        assert_eq!(
            (&tool["status"], &tool["status_detail"]),
            (&json!("blocked"), &view["detail"])
        );
        assert_eq!(rig.launches(), 0);
        rig.close().await;

        fs::write(&settings, r#"{"lead_in_ms":2500}"#).unwrap();
        let rig = Rig::open(base, Vec::new()).await;
        rig.catalog.executor().unwrap().load_committed().await;
        rig.settle().await;
        assert_eq!(backend(&rig).await["state"], "running");
        rig.close().await;

        fs::write(base.join("config/migration-v2-journal.json"), "broken").unwrap();
        let rig = Rig::open(base, Vec::new()).await;
        let view = backend(&rig).await;
        assert_eq!(view["reason"], "migration_failed", "{view}");
        assert!(
            view["detail"]
                .as_str()
                .unwrap()
                .contains("migration-v2-journal.json")
        );
        rig.close().await;
    });
}

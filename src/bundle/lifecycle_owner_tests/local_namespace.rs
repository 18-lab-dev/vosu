//! A local plugin that claims an official `vosu.` id is refused alone: every
//! bundled plugin still loads and runs, and the refused card names the reason.
//! With the local official builds switch on, it loads as one instead.
use super::*;

const RESERVED: &str = r#"
kind = "plugin"
manifest_version = 1
id = "vosu.tools.x"
name = "Locally built official tool"
version = "1.0.0"
host = ">=2.0.0-alpha.1, <3.0.0"
abi_version = 1
runtime = "process"

[targets.x86_64-unknown-linux-gnu]
library = "lib/plugin.so"

[targets.x86_64-pc-windows-msvc]
library = "lib/plugin.dll"
"#;

fn write_package(owner: &TestDaemon) -> std::path::PathBuf {
    let package = owner.local_plugins_dir().join("vosu.tools.x");
    std::fs::create_dir_all(package.join("lib")).unwrap();
    std::fs::write(package.join("manifest.toml"), RESERVED).unwrap();
    for library in ["plugin.so", "plugin.dll"] {
        std::fs::write(package.join("lib").join(library), b"library").unwrap();
    }
    package
}

async fn list(
    management: &Arc<dyn vosu_core::server::service::PluginManagementRoutes>,
) -> serde_json::Value {
    let response = Arc::clone(management)
        .handle(
            axum::http::Request::builder()
                .uri("/api/plugins")
                .body(axum::body::Body::empty())
                .unwrap(),
            axum::body::Bytes::new(),
        )
        .await;
    serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap(),
    )
    .unwrap()
}

fn assert_bundled_running(list: &serde_json::Value) {
    let plugins = list["plugins"].as_array().unwrap();
    assert_eq!(plugins.len(), BUNDLED.len() + 1, "{list}");
    for id in BUNDLE.plugin_ids {
        let plugin = plugins
            .iter()
            .find(|plugin| plugin["id"] == *id)
            .unwrap_or_else(|| panic!("{id} missing: {list}"));
        assert_eq!(plugin["state"], "running", "{list}");
        assert_eq!(plugin["trust"], "bundled", "{list}");
    }
}

#[cfg(feature = "local-official-builds")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_vosu_id_loads_as_a_local_official_build_when_switched_on() {
    tokio::time::timeout(WAIT, async {
        let root = tempfile::tempdir().unwrap();
        let owner = TestDaemon::new(root.path(), &BUNDLE).await;
        write_package(&owner);
        let management = owner.load_all_with_local_official_builds(true).unwrap();
        let list = list(&management).await;
        assert_bundled_running(&list);
        assert_eq!(list["local_official_builds"], true, "{list}");
        let local = list["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .find(|plugin| plugin["id"] == "vosu.tools.x")
            .unwrap_or_else(|| panic!("the local official build is listed: {list}"));
        // A process build still needs launch approval, like any local one.
        assert_eq!(local["state"], "approval_required", "{list}");
        assert_eq!(local["trust"], "user", "{list}");
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_vosu_id_is_refused_alone_and_every_bundled_plugin_starts() {
    tokio::time::timeout(WAIT, async {
        let root = tempfile::tempdir().unwrap();
        let owner = TestDaemon::new(root.path(), &BUNDLE).await;
        let package = write_package(&owner);

        let management = owner.load_all(true).unwrap();
        let list = list(&management).await;
        assert!(list.get("local_official_builds").is_none(), "{list}");
        assert_bundled_running(&list);
        let plugins = list["plugins"].as_array().unwrap();
        let refused = plugins
            .iter()
            .find(|plugin| plugin["trust"] == "user")
            .unwrap_or_else(|| panic!("the refused card is listed: {list}"));
        assert_eq!(
            refused["provenance"]["path"],
            package.to_str().unwrap(),
            "{list}"
        );
        assert_eq!(refused["state"], "failed", "{list}");
        assert_eq!(refused["reason"], "load", "{list}");
        let detail = refused["detail"].as_str().unwrap();
        assert!(detail.contains("manifest.namespace"), "{detail}");
        assert!(
            detail.contains("reserved `vosu.` namespace") && detail.contains("official source"),
            "{detail}"
        );
        assert!(
            owner.output().await.contains("vosu.tools.x"),
            "the refusal is logged"
        );
    })
    .await
    .unwrap();
}

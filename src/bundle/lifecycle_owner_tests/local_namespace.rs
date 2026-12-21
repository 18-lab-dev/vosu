//! A local plugin that claims an official `vosu.` id is refused alone: every
//! bundled plugin still loads and runs, and the refused card names the reason.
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_vosu_id_is_refused_alone_and_every_bundled_plugin_starts() {
    tokio::time::timeout(WAIT, async {
        let root = tempfile::tempdir().unwrap();
        let owner = TestDaemon::new(root.path(), &BUNDLE).await;
        let package = owner.local_plugins_dir().join("vosu.tools.x");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("manifest.toml"), RESERVED).unwrap();

        let management = owner.load_all(true).unwrap();
        let response = management
            .handle(
                axum::http::Request::builder()
                    .uri("/api/plugins")
                    .body(axum::body::Body::empty())
                    .unwrap(),
                axum::body::Bytes::new(),
            )
            .await;
        let list: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 1 << 20)
                .await
                .unwrap(),
        )
        .unwrap();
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
            owner.output().contains("vosu.tools.x"),
            "the refusal is logged"
        );
    })
    .await
    .unwrap();
}

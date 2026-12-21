use super::support::*;
use serde_json::Value;
use std::time::Duration;

#[test]
fn overlay_corpus_uses_real_manifest_first_discovery() {
    for row in super::manifest::corpus()
        .into_iter()
        .filter(|r| r.valid["kind"] == "overlay")
    {
        for (value, valid) in [(&row.valid, true), (&row.invalid, false)] {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().join("static/corpus");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("manifest.toml"), text(value)).unwrap();
            let metadata = b"Name: Legacy must not win\r\nVersion: 1.0\r\n";
            std::fs::write(dir.join("metadata.txt"), metadata).unwrap();
            std::fs::write(dir.join("index.html"), "overlay").unwrap();
            std::fs::write(dir.join("settings.json"), "[]\n").unwrap();
            let service = vosu_overlay_host::CounterService::production(
                root.path().join("static"),
                root.path().join("settings"),
                root.path().join("cache"),
            );
            let (found, broken) = service.discover_all().unwrap();
            assert_eq!(found.len(), usize::from(valid), "{}", row.label);
            assert_eq!(broken.len(), usize::from(!valid), "{}", row.label);
            if !valid {
                assert!(
                    broken[0].error.contains(row.rule),
                    "{}: {}",
                    row.label,
                    broken[0].error
                );
            }
            assert_eq!(std::fs::read(dir.join("metadata.txt")).unwrap(), metadata);
            assert_eq!(std::fs::read(dir.join("settings.json")).unwrap(), b"[]\n");
        }
    }
}

#[tokio::test]
async fn tool_corpus_uses_real_discovery_and_dashboard() {
    tokio::time::timeout(Duration::from_secs(90),async {
        for row in super::manifest::corpus().into_iter().filter(|r| r.valid["kind"] == "tool") {
            for (value,valid) in [(&row.valid,true),(&row.invalid,false)] {
                let root = tempfile::tempdir().unwrap(); let dir = root.path().join("data/corpus");
                std::fs::create_dir_all(dir.join("web")).unwrap();
                std::fs::write(dir.join("web/index.html"),"tool").unwrap();
                std::fs::write(dir.join("manifest.toml"),text(value)).unwrap();
                // A valid legacy manifest must never rescue rejected v2 input.
                std::fs::write(dir.join("tool.toml"),"manifest_version=1\nid='corpus'\nname='Legacy'\nversion='1.0.0'\n[ui]\nroot='web'\n").unwrap();
                let host = vosu_core::tools::ToolRegistry::new(
                    root.path().join("config"), root.path().join("data"), root.path().join("cache"),
                    vosu_core::tools::ExtraRoots::default(), "http://127.0.0.1:1".into(),
                    Some("http://127.0.0.1:2".into()), vosu::BUNDLE.version(),
                ).await.unwrap();
                let response = host.dashboard(axum::http::Request::builder().uri("/api/tools").body(axum::body::Body::empty()).unwrap(),bytes::Bytes::new()).await;
                let body = axum::body::to_bytes(response.into_body(),1024*1024).await.unwrap();
                let body: Value = serde_json::from_slice(&body).unwrap();
                let tools = body["tools"].as_array().unwrap(); assert_eq!(tools.len(),1,"{}",row.label);
                assert_eq!(tools[0]["status"] == "invalid",!valid,"{}: {}",row.label,tools[0]);
                host.shutdown().await;
            }
        }
    }).await.expect("bounded tool corpus");
}

/// The parser vosu ships still refuses a tool with a native backend.
#[tokio::test]
async fn a_tool_with_a_backend_is_neither_served_nor_launched() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("dev/native");
    std::fs::create_dir_all(dir.join("web")).unwrap();
    std::fs::write(dir.join("web/index.html"), "tool").unwrap();
    std::fs::write(
        dir.join("manifest.toml"),
        "manifest_version=1\nkind='tool'\nid='native'\nname='Native'\nversion='1.0.0'\nhost='>=2.0.0-alpha.3'\n[ui]\nroot='web'\n[backend]\nroot='backend'\nabi_version=1\n[backend.targets.x86_64-unknown-linux-gnu]\nlibrary='l.so'\n",
    )
    .unwrap();
    let extra = vosu_core::tools::ExtraRoots {
        dev: vec![dir],
        catalog: None,
    };
    let host = vosu_core::tools::ToolRegistry::new(
        root.path().join("config"),
        root.path().join("data"),
        root.path().join("cache"),
        extra,
        "http://127.0.0.1:1".into(),
        Some("http://127.0.0.1:2".into()),
        vosu::BUNDLE.version(),
    )
    .await
    .unwrap();
    let call = |method: &str, path: &str| {
        let request = axum::http::Request::builder().method(method).uri(path);
        host.dashboard(
            request.body(axum::body::Body::empty()).unwrap(),
            bytes::Bytes::new(),
        )
    };
    let view = call("GET", "/api/tools/native").await;
    let view = axum::body::to_bytes(view.into_body(), 1 << 20)
        .await
        .unwrap();
    let view: Value = serde_json::from_slice(&view).unwrap();
    assert_eq!(view["status"], "invalid", "{view}");
    let detail = view["status_detail"].as_str().unwrap();
    assert!(detail.contains("manifest.backend-unsupported"), "{detail}");
    let launch = call("POST", "/api/tools/native/launch").await;
    assert_ne!(launch.status(), axum::http::StatusCode::OK);
    host.shutdown().await;
}

#[cfg(feature = "test-harness")]
#[test]
fn plugin_corpus_uses_real_core_bundled_loader() {
    for row in super::manifest::corpus()
        .into_iter()
        .chain(super::plugin::corpus())
        .chain(super::declarations::corpus())
        .filter(|r| r.valid["kind"] == "plugin")
    {
        for (value, valid) in [(&row.valid, true), (&row.invalid, false)] {
            let text = text(value);
            let result = vosu_core::plugin::load_bundled(
                &vosu::BUNDLE.version(),
                &vosu_core::plugin::ValidationSnapshot::default(),
                &[vosu_core::plugin::BundledPlugin {
                    manifest: &text,
                    settings_schema: None,
                    namespace_schemas: &[],
                    action_schemas: &[("args.json", "true"), ("result.json", "true")],
                    vtable: vosu_plugin_testkit::echo::vosu_plugin_vtable,
                }],
            );
            assert_eq!(result.is_ok(), valid, "{}: {:?}", row.label, result.err());
        }
    }
}

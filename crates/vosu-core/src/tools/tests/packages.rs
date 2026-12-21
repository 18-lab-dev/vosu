//! Which package a page belongs to, and packages this host cannot run.
use super::*;

#[tokio::test]
async fn a_tool_with_a_backend_is_neither_served_nor_launched() {
    let root = tempfile::tempdir().unwrap();
    let dev = put(
        root.path(),
        "native",
        "[backend]\nroot='backend'\nabi_version=1\n[backend.targets.x86_64-unknown-linux-gnu]\nlibrary='l.so'\n",
    );
    let text = fs::read_to_string(dev.join("manifest.toml"))
        .unwrap()
        .replace(
            &format!("host='={FIXTURE_VERSION}'"),
            "host='>=2.0.0-alpha.3'",
        );
    vosu_plugin_api::manifest::PackageManifest::parse_with_backends(&text).unwrap();
    fs::write(dev.join("manifest.toml"), text).unwrap();
    let host = bounded!(host(root.path(), vec![dev]));
    let view = host.tool_view(&host.entry("native").unwrap());
    assert_eq!(view["status"], "invalid");
    let detail = view["status_detail"].as_str().unwrap();
    assert!(detail.contains("manifest.backend-unsupported"), "{detail}");
    let launch = bounded!(post(&host, "/api/tools/native/launch", b""));
    assert_ne!(launch.status(), StatusCode::OK);
}

#[tokio::test]
async fn tabs_share_a_package_until_it_is_rediscovered_under_the_same_id() {
    let root = tempfile::tempdir().unwrap();
    let dev = put(root.path(), "demo", "");
    let host = bounded!(host(root.path(), vec![dev.clone()]));
    let open = || async {
        let code = code(&host, "demo").await;
        let session = value(exchange(&host, "demo", &code)).await;
        let token = session["session"].as_str().unwrap();
        match host.authenticate_action_session(token).unwrap() {
            crate::actions::Principal::Tool(owner) => owner.tool_package().unwrap().clone(),
            _ => panic!("launch sessions authenticate tool principals"),
        }
    };
    let first = bounded!(open());
    bounded!(host.rescan());
    assert!(first.same(&bounded!(open())), "an unchanged package");
    let edited = manifest("demo", "").replace("Test demo", "Edited");
    fs::write(dev.join("manifest.toml"), edited).unwrap();
    bounded!(host.rescan());
    let second = bounded!(open());
    assert_eq!(second.tool_id(), first.tool_id());
    assert!(!first.same(&second), "an edited package with the same id");
    bounded!(host.shutdown());
}

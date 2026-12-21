//! Which package a page belongs to.
use super::*;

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

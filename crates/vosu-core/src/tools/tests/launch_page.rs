use super::*;

/// The page for `query`: its status, CSP and handed-over data.
async fn open(host: &ToolRegistry, query: &str) -> (StatusCode, String, Value) {
    let response = host.launch_page(query);
    let status = response.status();
    let policy = response
        .headers()
        .get(header::CONTENT_SECURITY_POLICY)
        .map_or_else(String::new, |value| value.to_str().unwrap().to_owned());
    let body = bounded!(to_bytes(response.into_body(), 64 * 1024)).unwrap();
    let page = String::from_utf8(body.to_vec()).unwrap();
    let data = page
        .split(r#"type="application/json">"#)
        .nth(1)
        .and_then(|rest| rest.split("</script>").next())
        .map_or(Value::Null, |data| serde_json::from_str(data).unwrap());
    if status == StatusCode::OK {
        let nonce = page.split("nonce=\"").nth(1).unwrap();
        let nonce = nonce.split('"').next().unwrap();
        assert!(policy.contains(&format!("script-src 'nonce-{nonce}'")));
    }
    (status, policy, data)
}
fn handed(data: &Value) -> String {
    let launch = data["launch"].as_str().unwrap();
    url::form_urlencoded::parse(launch.as_bytes())
        .find(|(key, _)| key == "vosu-launch")
        .unwrap()
        .1
        .into_owned()
}

#[tokio::test]
async fn opening_a_launch_url_replaces_its_code_once() {
    let root = tempfile::tempdir().unwrap();
    let dev = put(root.path(), "demo", "");
    let other = put(root.path(), "other", "");
    let host = bounded!(host(root.path(), vec![dev, other]));

    let minted = bounded!(code(&host, "demo"));
    let query = format!("tool=demo&vosu-launch={minted}&theme=light");
    let (status, policy, data) = bounded!(open(&host, &query));
    assert_eq!(status, StatusCode::OK);
    assert!(policy.contains("frame-ancestors 'none'"));
    assert_eq!(data["path"], "/tools/demo/");
    assert!(data["launch"].as_str().unwrap().ends_with("&theme=light"));
    let fresh = handed(&data);
    assert_ne!(fresh, minted);
    // The code the URL showed is spent; only the page's own code exchanges.
    assert_eq!(
        exchange(&host, "demo", &minted).status(),
        StatusCode::FORBIDDEN
    );
    // Opening the same URL again mints nothing.
    let (_, _, replayed) = bounded!(open(&host, &query));
    assert_eq!(handed(&replayed), minted);
    assert_eq!(host.codes.lock().len(), 1);
    assert_eq!(exchange(&host, "demo", &fresh).status(), StatusCode::OK);

    // Another tool's code is spent without opening that tool or this one.
    let theirs = bounded!(code(&host, "other"));
    let (_, _, data) = bounded!(open(&host, &format!("tool=demo&vosu-launch={theirs}")));
    assert_eq!(handed(&data), theirs);
    assert!(host.codes.lock().is_empty());

    let (status, _, _) = bounded!(open(&host, "tool=missing&vosu-launch=x"));
    assert_eq!(status, StatusCode::NOT_FOUND);
    bounded!(host.shutdown());
}

#[tokio::test]
async fn a_launch_url_cannot_inject_markup() {
    let root = tempfile::tempdir().unwrap();
    let dev = put(root.path(), "demo", "");
    let host = bounded!(host(root.path(), vec![dev]));
    let hostile = "</script><script>alert(1)</script>{nonce}\"";
    let encoded: String = url::form_urlencoded::byte_serialize(hostile.as_bytes()).collect();
    let query = format!("tool=demo&vosu-launch={encoded}&theme={encoded}");
    let (status, _, data) = bounded!(open(&host, &query));
    assert_eq!(status, StatusCode::OK);
    assert_eq!(handed(&data), hostile);
    bounded!(host.shutdown());
}

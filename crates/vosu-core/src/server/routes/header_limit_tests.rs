use super::*;

const ORIGIN: &str = "http://localhost:24860";

async fn get(path: &str, peer: &str, headers: &[(HeaderName, String)]) -> (StatusCode, String) {
    let (providers, _) = split_providers(false);
    let mut request = make_request(Method::GET, path, Body::empty());
    request
        .extensions_mut()
        .insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
    for (name, value) in headers {
        request
            .headers_mut()
            .append(name, HeaderValue::from_str(value).unwrap());
    }
    let response = bounded!(dispatch(State(providers), request));
    let status = response.status();
    let body = bounded!(body(response));
    (status, String::from_utf8(body.to_vec()).unwrap())
}

/// `value` padded to exactly `length` bytes.
fn padded(value: &str, length: usize) -> String {
    format!("{value}{}", "a".repeat(length - value.len()))
}

#[tokio::test]
async fn oversized_origin_or_referer_is_refused_cleanly_on_every_surface() {
    let local = "127.0.0.1:1";
    let origin = (header::ORIGIN, ORIGIN.to_owned());
    let long_origin = (
        header::ORIGIN,
        padded("http://localhost/", MAX_ORIGIN_BYTES + 1),
    );
    let page = |length| {
        (
            header::REFERER,
            padded("http://localhost/counter/?q=", length),
        )
    };
    for (label, headers) in [
        ("origin", vec![long_origin.clone()]),
        ("referer", vec![page(MAX_REFERER_BYTES + 1)]),
        (
            "referer beside a trusted origin",
            vec![origin.clone(), page(MAX_REFERER_BYTES + 1)],
        ),
        ("repeated origin", vec![origin, long_origin]),
    ] {
        let (status, body) = get("/json/v2", local, &headers).await;
        assert_eq!(
            status,
            StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE,
            "{label}"
        );
        assert_eq!(body, r#"{"error":"Origin or Referer too long"}"#, "{label}");

        let (status, body) = get("/api/v1/sessions", local, &headers).await;
        assert_eq!(
            status,
            StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE,
            "{label}"
        );
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["error"]["code"], "invalid_request", "{label}");

        // The peer decision comes first and does not depend on the headers.
        let (status, _) = get("/json/v2", "203.0.113.9:1", &headers).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{label}");
    }
    let (status, _) = get("/api/v1/sessions", local, &[page(MAX_REFERER_BYTES)]).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a long overlay URL is an ordinary Referer"
    );
}

#[tokio::test]
async fn nested_blob_urls_are_refused_like_any_foreign_origin() {
    let nested = |length: usize| "blob:".repeat(length / 5 - 5) + "http://localhost/";
    for (name, limit) in [
        (header::ORIGIN, MAX_ORIGIN_BYTES),
        (header::REFERER, MAX_REFERER_BYTES),
    ] {
        for path in ["/json/v2", "/api/v1/sessions"] {
            let (status, _) = get(path, "127.0.0.1:1", &[(name.clone(), nested(limit))]).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{name} {path}");
        }
    }
}

use super::*;
use vosu_proptest::bounded;

#[tokio::test]
async fn dev_tool_cors_admits_the_exact_origin_only_on_the_overlay_tool_routes() {
    const VITE: &str = "http://localhost:5173";
    let configured =
        crate::config::ConfigDocument::parse(r#"DEV_TOOL_ORIGINS = ["http://localhost:5173"]"#)
            .unwrap();
    let (overlay, origins) = split_providers(false);
    origins.set_dev_tool_origins(&configured.config().dev_tool_origins);
    for method in [Method::OPTIONS, Method::POST] {
        for (origin, accepted) in [
            (VITE, true),
            ("http://localhost:5174", false),
            ("null", false),
        ] {
            let mut request = make_request(method.clone(), tool_cors::SESSION_PATH, Body::empty());
            request
                .headers_mut()
                .insert(header::HOST, HeaderValue::from_static("127.0.0.1:24860"));
            request
                .headers_mut()
                .insert(header::ORIGIN, HeaderValue::from_static(origin));
            request.headers_mut().insert(
                header::ACCESS_CONTROL_REQUEST_METHOD,
                HeaderValue::from_static("POST"),
            );
            let response = bounded!(dispatch(State(overlay.clone()), request));
            if accepted {
                let expected = if method == Method::OPTIONS {
                    StatusCode::NO_CONTENT
                } else {
                    StatusCode::OK
                };
                assert_eq!(response.status(), expected);
                assert_eq!(
                    response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
                    VITE
                );
                assert_eq!(
                    response.headers()[header::ACCESS_CONTROL_ALLOW_HEADERS],
                    "Content-Type"
                );
            } else {
                assert_eq!(response.status(), StatusCode::FORBIDDEN);
                assert!(
                    !response
                        .headers()
                        .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                );
            }
        }
    }

    let (dashboard, origins) = split_providers(true);
    origins.set_dev_tool_origins(&configured.config().dev_tool_origins);
    for path in [
        "/api/settingsSave",
        "/api/tools/demo/launch",
        "/api/plugins/demo.test/approval",
        "/api/catalog/status",
    ] {
        let mut request = make_request(Method::POST, path, Body::empty());
        request
            .headers_mut()
            .insert(header::ORIGIN, HeaderValue::from_static(VITE));
        request
            .headers_mut()
            .insert("x-vosu-csrf", origins.csrf.parse().unwrap());
        let response = bounded!(dispatch(State(dashboard.clone()), request));
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
    }
}

#[tokio::test]
async fn tool_routes_are_the_exact_a7_2_inventory_and_mutations_require_dashboard_csrf() {
    for (method, path) in [
        (Method::GET, "/api/tools"),
        (Method::POST, "/api/tools/open-root"),
        (Method::POST, "/api/tools/rescan"),
        (Method::GET, "/api/tools/fixture"),
        (Method::GET, "/api/tools/fixture/settings"),
        (Method::POST, "/api/tools/fixture/settings"),
        (Method::POST, "/api/tools/fixture/enable"),
        (Method::POST, "/api/tools/fixture/disable"),
        (Method::POST, "/api/tools/fixture/trust"),
        (Method::POST, "/api/tools/fixture/launch"),
    ] {
        assert_eq!(
            classify(&method, path),
            Some(Endpoint::ToolManagement),
            "{method} {path}"
        );
    }
    // Deleted service, log, data and autostart routes, near misses and the
    // CLI host and proxy routes are unknown (404), never a prefix match.
    for (method, path) in [
        (Method::PUT, "/api/tools/fixture/autostart"),
        (Method::POST, "/api/tools/fixture/start"),
        (Method::POST, "/api/tools/fixture/stop"),
        (Method::POST, "/api/tools/fixture/restart"),
        (Method::POST, "/api/tools/fixture/open-data"),
        (Method::POST, "/api/tools/fixture/clear-cache"),
        (Method::GET, "/api/tools/fixture/logs"),
        (Method::POST, "/api/tools"),
        (Method::GET, "/api/tools/open-root"),
        (Method::GET, "/api/tools/rescan"),
        (Method::HEAD, "/api/tools"),
        (Method::GET, "/api/tools/"),
        (Method::GET, "/api/tools/fixture/"),
        (Method::POST, "/api/tools/fixture/enable/"),
        (Method::POST, "/api/tools//enable"),
        (Method::POST, "/api/tools/fixture/extra/enable"),
        (Method::DELETE, "/api/tools/fixture"),
        (Method::PUT, "/api/tools/fixture/settings"),
        (Method::POST, "/tools"),
        (Method::POST, "/plugins"),
        (Method::HEAD, "/plugins"),
        (Method::POST, "/tools/_host/v1/cli/fixture"),
        (Method::POST, "/tools/_host/v1/cli/fixture/open"),
        (Method::PUT, "/tools/_host/v1/cli/fixture/autostart"),
        (Method::DELETE, "/tools/_host/v1/cli/session/x"),
        (Method::POST, "/tools/fixture/api/x"),
        (Method::PUT, "/tools/fixture/api/x"),
        (Method::DELETE, "/tools/fixture/api/x"),
        (Method::OPTIONS, "/tools/fixture/"),
        (Method::POST, "/tools/_host/v1/session/"),
        (Method::POST, "/tools/_host/v1/launch"),
    ] {
        assert_eq!(classify(&method, path), None, "{method} {path}");
    }
    assert_eq!(classify(&Method::GET, "/tools"), Some(Endpoint::Tools));
    assert_eq!(classify(&Method::GET, "/plugins"), Some(Endpoint::Plugins));
    assert_eq!(
        classify(&Method::POST, "/tools/_host/v1/session"),
        Some(Endpoint::ToolSession)
    );
    assert_eq!(
        classify(&Method::GET, "/tools/_host/v1/launch"),
        Some(Endpoint::ToolLaunch)
    );
    // Reads under `/tools/` reach only the tool host's exact registrations,
    // which answer 404 for every deleted host endpoint and `api/*` path.
    for path in [
        "/tools/fixture/",
        "/tools/_host/v2/bridge.js",
        "/tools/_host/v1/self",
        "/tools/fixture/api/x",
    ] {
        assert_eq!(
            classify(&Method::GET, path),
            Some(Endpoint::ToolHost),
            "{path}"
        );
        assert_eq!(
            classify(&Method::HEAD, path),
            Some(Endpoint::ToolHost),
            "{path}"
        );
    }
    let path = "/api/tools/fixture/enable";
    for dashboard in [false, true] {
        for csrf in [false, true] {
            for origin in ["http://localhost:24860", "http://localhost:24861"] {
                let (providers, origins) = split_providers(dashboard);
                let mut request = make_request(Method::POST, path, Body::empty());
                request.headers_mut().insert(
                    header::HOST,
                    HeaderValue::from_static(if dashboard {
                        "localhost:24861"
                    } else {
                        "localhost:24860"
                    }),
                );
                request
                    .headers_mut()
                    .insert(header::ORIGIN, HeaderValue::from_static(origin));
                if csrf {
                    request
                        .headers_mut()
                        .insert("x-vosu-csrf", HeaderValue::from_str(&origins.csrf).unwrap());
                }
                let status = bounded!(dispatch(State(providers), request)).status();
                assert_eq!(
                    status,
                    if !dashboard {
                        StatusCode::NOT_FOUND
                    } else if csrf && origin == "http://localhost:24861" {
                        StatusCode::OK
                    } else {
                        StatusCode::FORBIDDEN
                    }
                );
            }
        }
    }
}

#[tokio::test]
async fn service_worker_scripts_that_could_control_a_tool_are_never_served() {
    let fetch = async |path: &str, worker: Option<&'static str>| {
        let (providers, _) = split_providers(false);
        let mut request = make_request(Method::GET, path, Body::empty());
        request
            .headers_mut()
            .insert(header::HOST, HeaderValue::from_static("127.0.0.1:24860"));
        if let Some(value) = worker {
            request
                .headers_mut()
                .insert("service-worker", HeaderValue::from_static(value));
        }
        let response = bounded!(dispatch(State(providers), request));
        let headers = response.headers().clone();
        (headers, bounded!(body(response)))
    };
    for path in [
        "/tools/fixture/sw.js",
        "/tools/fixture/nested/sw.js?v=2",
        "/tools/fixture/s%77.js",
        "/tools/fixture/api/sw.js",
        "/tools/removed/sw.js",
        "/tools/_host/v2/bridge.js",
        // Directly under the root, so its default scope covers `/tools/`.
        "/sw.js",
    ] {
        let (headers, script) = bounded!(fetch(path, Some("script")));
        assert_eq!(
            headers[header::CONTENT_TYPE],
            "text/javascript; charset=utf-8",
            "{path}"
        );
        assert_eq!(headers[header::CACHE_CONTROL], "no-store", "{path}");
        assert_eq!(headers["service-worker-allowed"], "/", "{path}");
        let script = std::str::from_utf8(&script).unwrap();
        assert!(script.contains("registration.unregister()"), "{path}");
        // Pages, scripts and web workers keep the package's own bytes.
        let (headers, bytes) = bounded!(fetch(path, None));
        assert!(!headers.contains_key("service-worker-allowed"), "{path}");
        assert!(bytes.is_empty(), "{path}");
    }
    // An overlay's worker controls only that overlay's own folder.
    for path in [
        "/counter/sw.js",
        "/tools-like/sw.js",
        "/counter/tools/sw.js",
    ] {
        let (headers, bytes) = bounded!(fetch(path, Some("script")));
        assert!(!headers.contains_key("service-worker-allowed"), "{path}");
        assert!(bytes.is_empty(), "{path}");
    }
}

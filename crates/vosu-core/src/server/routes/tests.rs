use super::*;
use serde_json::Value;
use vosu_proptest::bounded;
#[path = "api_v1_tests.rs"]
mod api_v1;
#[path = "header_limit_tests.rs"]
mod header_limits;
#[path = "tools_tests.rs"]
mod tools;

#[test]
fn exact_methods_never_add_head_or_options() {
    for path in ["/json", "/api/calculate/pp", "/", "/ws"] {
        assert!(classify(&Method::GET, path).is_some());
        assert_eq!(classify(&Method::HEAD, path), None);
        assert_eq!(classify(&Method::OPTIONS, path), None);
        assert_eq!(classify(&Method::PUT, path), None);
    }
    assert_eq!(classify(&Method::GET, "/api/settingsSave"), None);
    assert_eq!(
        classify(&Method::POST, "/api/settingsSave"),
        Some(Endpoint::SettingsSave)
    );
}

#[test]
fn dashboard_metadata_routes_are_read_only() {
    for (path, endpoint) in [
        ("/api/dashboard/status", Endpoint::DashboardStatus),
        ("/api/counters/details/counter", Endpoint::CounterDetails),
    ] {
        assert_eq!(classify(&Method::GET, path), Some(endpoint));
        for method in [Method::POST, Method::PUT, Method::HEAD, Method::OPTIONS] {
            assert_ne!(classify(&method, path), Some(endpoint));
        }
    }
    assert_ne!(
        classify(&Method::GET, "/api/dashboard/status/"),
        Some(Endpoint::DashboardStatus)
    );
}
#[test]
fn counter_root_open_is_an_exact_post_route() {
    assert_eq!(
        classify(&Method::POST, "/api/counters/open-root"),
        Some(Endpoint::CounterOpenRoot)
    );
    assert_eq!(classify(&Method::GET, "/api/counters/open-root"), None);
    assert_eq!(classify(&Method::POST, "/api/counters/open-root/"), None);
    assert_eq!(
        classify(&Method::POST, "/api/counters/open/counter"),
        Some(Endpoint::CounterOpen)
    );
}

#[tokio::test]
async fn management_mutations_require_post_and_exact_browser_origin() {
    for path in [
        "/api/counters/delete/expendable",
        "/api/counters/download/fixture",
        "/api/counters/open/expendable",
        "/api/counters/open-root",
        "/api/runUpdates",
        "/api/generateReport",
        "/api/settingsSave",
        "/api/counters/settings/expendable",
        "/api/tools/fixture/launch",
        "/api/tools/fixture/settings",
    ] {
        for origin in [
            None,
            Some("null"),
            Some("http://evil.example"),
            Some("localhost"),
            Some("http://localhost:24862"),
            Some("https://localhost:24861"),
            Some("http://localhost:24861/path"),
            Some("http://localhost:24861"),
        ] {
            let (providers, origins) = split_providers(true);
            let mut request = make_request(Method::POST, path, Body::empty());
            request
                .headers_mut()
                .insert(header::HOST, HeaderValue::from_static("localhost:24861"));
            request
                .headers_mut()
                .insert("x-vosu-csrf", HeaderValue::from_str(&origins.csrf).unwrap());
            if let Some(origin) = origin {
                request
                    .headers_mut()
                    .insert(header::ORIGIN, HeaderValue::from_str(origin).unwrap());
            }
            let response = bounded!(dispatch(State(providers), request));
            assert_eq!(
                response.status(),
                if origin == Some("http://localhost:24861") {
                    StatusCode::OK
                } else {
                    StatusCode::FORBIDDEN
                },
                "{path}: {origin:?}",
            );
        }
        if path != "/api/counters/settings/expendable" && !path.starts_with("/api/tools/") {
            let request = make_request(Method::GET, path, Body::empty());
            assert_eq!(
                bounded!(dispatch(State(providers(CachedJson::NotReady)), request)).status(),
                StatusCode::NOT_FOUND,
                "{path}"
            );
        }
    }
}

#[test]
fn only_five_exact_websocket_paths_reach_upgrade_delegate() {
    let paths = [
        ("/ws", Endpoint::WsV1),
        ("/tokens", Endpoint::WsTokens),
        ("/websocket/v2", Endpoint::WsV2),
        ("/websocket/v2/precise", Endpoint::WsV2Precise),
        ("/websocket/commands", Endpoint::WsCommands),
    ];
    for (path, endpoint) in paths {
        assert_eq!(classify(&Method::GET, path), Some(endpoint));
        assert_eq!(classify(&Method::HEAD, path), None);
    }
    for path in [
        "/ws/",
        "/ws/extra",
        "/tokens/",
        "/websocket",
        "/websocket/",
        "/websocket/v2/near-miss",
        "/websocket/v2/subscribe/",
        "/websocket/commands/extra",
    ] {
        assert_eq!(classify(&Method::GET, path), None, "{path}");
    }
}

#[tokio::test]
async fn websocket_upgrade_headers_never_fall_through_to_http_routes() {
    for path in [
        "/",
        "/available",
        "/assets/app.js",
        "/api/counters/search/foo",
    ] {
        let mut request = make_request(Method::GET, path, Body::empty());
        request.headers_mut().insert(
            header::CONNECTION,
            HeaderValue::from_static("keep-alive, Upgrade"),
        );
        request
            .headers_mut()
            .insert(header::UPGRADE, HeaderValue::from_static("websocket"));
        let response = bounded!(dispatch(
            State(providers(CachedJson::Ready(Bytes::from_static(b"{}")))),
            request,
        ));
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        assert_eq!(bounded!(body(response)), "Not Found", "{path}");
    }
}

#[test]
fn cors_is_applied_to_error_envelopes() {
    for response in [
        not_found(),
        not_ready(),
        json(
            StatusCode::PAYLOAD_TOO_LARGE,
            error_json("payload too large"),
        ),
    ] {
        let response = cors(response);
        assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
    }
}

fn not_ready() -> Response {
    let (status, body) = CachedJson::NotReady.status_body();
    json(status, body)
}
/// The registered state and calculation routes (bundled adapters' surface
/// registrations) answering every read with one result.
struct Delegate(Option<CachedJson>);
impl RouteDelegate for Delegate {
    fn registered_http<'a>(&'a self, _: &'a Request) -> Option<ProviderFuture<'a, Response>> {
        let (status, body) = self.0.clone()?.status_body();
        Some(Box::pin(async move { json(status, body) }))
    }
    fn handle(&self, _: Endpoint, _: Request, _: Bytes) -> ProviderFuture<'_, Response> {
        Box::pin(async { Response::new(Body::empty()) })
    }
}
fn providers(state: CachedJson) -> RouteProviders {
    providers_with(Some(state))
}
fn providers_with(state: Option<CachedJson>) -> RouteProviders {
    RouteProviders {
        authorization: Arc::new(AuthorizationPolicy::new(
            "198.51.100.7,localhost,absolute",
            "dashboard.local",
        )),
        delegate: Arc::new(Delegate(state)),
    }
}

#[tokio::test]
async fn unregistered_state_and_calculation_routes_have_no_owner() {
    for path in ["/json", "/json/v2/precise", "/api/calculate/pp?mode=0"] {
        let request = make_request(Method::GET, path, Body::empty());
        let response = bounded!(dispatch(State(providers_with(None)), request));
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
        assert_eq!(bounded!(body(response)), "Not Found", "{path}");
    }
}
fn make_request(method: Method, uri: &str, body: Body) -> Request {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "127.0.0.1:24861")
        .extension(ConnectInfo(
            "127.0.0.1:41234".parse::<SocketAddr>().unwrap(),
        ))
        .body(body)
        .unwrap()
}
async fn body(response: Response) -> Bytes {
    bounded!(to_bytes(response.into_body(), usize::MAX)).unwrap()
}

#[tokio::test]
async fn dispatch_has_exact_not_found_and_not_ready_envelopes() {
    for method in [Method::HEAD, Method::OPTIONS, Method::POST] {
        let request = make_request(method, "/json", Body::empty());
        let response = bounded!(dispatch(State(providers(CachedJson::NotReady)), request));
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
        assert_eq!(bounded!(body(response)), "Not Found");
    }
    let request = make_request(Method::GET, "/json", Body::empty());
    let response = bounded!(dispatch(State(providers(CachedJson::NotReady)), request));
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        bounded!(body(response)),
        r#"{"error":"osu is not ready/running"}"#
    );

    let request = make_request(Method::GET, "/json/v2", Body::empty());
    let response = bounded!(dispatch(
        State(providers(CachedJson::Failed {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            body: Bytes::from_static(br#"{"error":"builder failed"}"#),
        })),
        request,
    ));
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
    assert_eq!(bounded!(body(response)), r#"{"error":"builder failed"}"#);
}

#[tokio::test]
async fn post_body_is_rejected_beyond_one_mibibyte() {
    let mut request = make_request(
        Method::POST,
        "/api/settingsSave",
        Body::from(vec![0_u8; MAX_POST_BODY + 1]),
    );
    request
        .headers_mut()
        .insert(header::HOST, HeaderValue::from_static("localhost:24861"));
    request.headers_mut().insert(
        header::ORIGIN,
        HeaderValue::from_static("http://localhost:24861"),
    );
    let response = bounded!(dispatch(State(providers(CachedJson::NotReady)), request));
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
    assert_eq!(bounded!(body(response)), r#"{"error":"payload too large"}"#);
}

#[tokio::test]
async fn real_request_authorization_precedes_http_and_websocket_delegation() {
    struct Case {
        peer: &'static str,
        origin: Option<&'static str>,
        referer: Option<&'static str>,
        host: Option<&'static str>,
        expected: StatusCode,
    }
    let cases = [
        Case {
            peer: "127.0.0.1:1",
            origin: None,
            referer: None,
            host: None,
            expected: StatusCode::OK,
        },
        Case {
            peer: "198.51.100.7:1",
            origin: None,
            referer: None,
            host: None,
            expected: StatusCode::OK,
        },
        Case {
            peer: "127.0.0.1:1",
            origin: Some("http://dashboard.local"),
            referer: None,
            host: Some("dashboard.local"),
            expected: StatusCode::OK,
        },
        Case {
            peer: "127.0.0.1:1",
            origin: Some("http://evil.example"),
            referer: None,
            host: Some("dashboard.local"),
            expected: StatusCode::FORBIDDEN,
        },
        Case {
            peer: "127.0.0.1:1",
            origin: Some("http://localhost:24050"),
            referer: None,
            host: Some("forwarder.internal:8080"),
            expected: StatusCode::OK,
        },
        Case {
            peer: "203.0.113.9:1",
            origin: Some("http://dashboard.local"),
            referer: None,
            host: Some("dashboard.local"),
            expected: StatusCode::FORBIDDEN,
        },
    ];
    for case in cases {
        let mut builder = Request::builder()
            .method(Method::GET)
            .uri("/json")
            .extension(ConnectInfo(case.peer.parse::<SocketAddr>().unwrap()));
        if let Some(value) = case.origin {
            builder = builder.header(header::ORIGIN, value);
        }
        if let Some(value) = case.referer {
            builder = builder.header(header::REFERER, value);
        }
        if let Some(value) = case.host {
            builder = builder.header(header::HOST, value);
        }
        let response = bounded!(dispatch(
            State(providers(CachedJson::Ready(Bytes::from_static(b"{}")))),
            builder.body(Body::empty()).unwrap(),
        ));
        assert_eq!(
            response.status(),
            case.expected,
            "{case_peer}",
            case_peer = case.peer
        );
        if case.expected == StatusCode::FORBIDDEN {
            assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
            assert_eq!(bounded!(body(response)), "Not Found");
        }
    }

    let response = bounded!(dispatch(
        State(providers(CachedJson::Ready(Bytes::from_static(b"{}")))),
        Request::builder()
            .method(Method::GET)
            .uri("/websocket/v2")
            .extension(ConnectInfo("127.0.0.1:1".parse::<SocketAddr>().unwrap()))
            .header(header::ORIGIN, "http://evil.example")
            .body(Body::empty())
            .unwrap(),
    ));
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");

    for path in ["/ws/", "/tokens/", "/websocket", "/websocket/v2/near-miss"] {
        let response = bounded!(dispatch(
            State(providers(CachedJson::Ready(Bytes::from_static(b"{}")))),
            Request::builder()
                .method(Method::GET)
                .uri(path)
                .extension(ConnectInfo("127.0.0.1:1".parse::<SocketAddr>().unwrap()))
                .body(Body::empty())
                .unwrap(),
        ));
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
        assert_eq!(bounded!(body(response)), "Not Found");
    }
}

#[test]
fn response_flush_barrier_remembers_disconnect_before_arm() {
    let barrier = ResponseFlushBarrier::default();
    barrier.disconnect();
    let fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = Arc::clone(&fired);
    barrier.arm(Box::new(move || {
        observed.store(true, std::sync::atomic::Ordering::SeqCst);
    }));
    assert!(fired.load(std::sync::atomic::Ordering::SeqCst));
}

#[test]
fn response_flush_barrier_preserves_keep_alive_and_pipelined_callbacks() {
    let barrier = ResponseFlushBarrier::default();
    let fired = Arc::new(std::sync::atomic::AtomicUsize::new(0));

    for expected in 1..=2 {
        let observed = Arc::clone(&fired);
        barrier.arm(Box::new(move || {
            observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }));
        assert_eq!(
            fired.load(std::sync::atomic::Ordering::SeqCst),
            expected - 1
        );
        barrier.flushed();
        assert_eq!(fired.load(std::sync::atomic::Ordering::SeqCst), expected);
    }

    for _ in 0..2 {
        let observed = Arc::clone(&fired);
        barrier.arm(Box::new(move || {
            observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }));
    }
    assert_eq!(fired.load(std::sync::atomic::Ordering::SeqCst), 2);
    barrier.flushed();
    assert_eq!(fired.load(std::sync::atomic::Ordering::SeqCst), 4);

    let registry = ResponseFlushRegistry::default();
    let peer: SocketAddr = "127.0.0.1:24050".parse().unwrap();
    let barrier = Arc::new(barrier);
    registry.register(peer, &barrier);
    assert!(Arc::ptr_eq(&registry.barrier(peer).unwrap(), &barrier));
    registry.remove(peer);
    assert!(registry.barrier(peer).is_none());
}

fn split_providers(dashboard: bool) -> (RouteProviders, Arc<super::super::origins::Origins>) {
    let mut providers = providers(CachedJson::NotReady);
    let origins = Arc::new(
        super::super::origins::Origins::new(
            "http://127.0.0.1:24860".into(),
            "http://127.0.0.1:24861".into(),
        )
        .unwrap(),
    );
    providers.authorization = Arc::new(super::super::origins::OriginAuthorizer {
        inner: providers.authorization.clone(),
        origins: origins.clone(),
        dashboard,
    });
    (providers, origins)
}

#[tokio::test]
async fn overlay_rejects_every_browser_management_mutation_even_with_same_origin() {
    for path in [
        "/api/counters/delete/expendable",
        "/api/counters/download/fixture",
        "/api/counters/open/expendable",
        "/api/counters/open-root",
        "/api/runUpdates",
        "/api/generateReport",
        "/api/settingsSave",
        "/api/counters/settings/expendable",
        "/api/counters/settings/expendable?update=yes",
        "/api/counters/profiles",
        "/api/keys",
    ] {
        let (providers, origins) = split_providers(false);
        let mut request = make_request(Method::POST, path, Body::empty());
        request
            .headers_mut()
            .insert(header::HOST, HeaderValue::from_static("127.0.0.1:24860"));
        request.headers_mut().insert(
            header::ORIGIN,
            HeaderValue::from_static("http://127.0.0.1:24860"),
        );
        request
            .headers_mut()
            .insert("x-vosu-csrf", HeaderValue::from_str(&origins.csrf).unwrap());
        assert_eq!(
            bounded!(dispatch(State(providers), request)).status(),
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }
}

#[tokio::test]
async fn dashboard_requires_token_and_provenance_and_never_serves_overlay_files() {
    for (origin, token, expected) in [
        ("http://127.0.0.1:24861", true, StatusCode::OK),
        ("http://127.0.0.1:24861", false, StatusCode::FORBIDDEN),
        ("http://127.0.0.1:24860", true, StatusCode::FORBIDDEN),
    ] {
        let (providers, origins) = split_providers(true);
        let mut request = make_request(Method::POST, "/api/settingsSave", Body::empty());
        request
            .headers_mut()
            .insert(header::HOST, HeaderValue::from_static("127.0.0.1:24861"));
        request
            .headers_mut()
            .insert(header::ORIGIN, HeaderValue::from_str(origin).unwrap());
        if token {
            request
                .headers_mut()
                .insert("x-vosu-csrf", HeaderValue::from_str(&origins.csrf).unwrap());
        }
        assert_eq!(
            bounded!(dispatch(State(providers), request)).status(),
            expected
        );
    }
    for path in [
        "/sample/",
        "/sample/index.html",
        "/sample/overlay.js",
        "/sample/settings.json",
        "/Songs/untrusted.html",
        "/files/skin/untrusted.html",
        "/files/beatmap/untrusted.html",
        "/websocket/commands",
    ] {
        let (providers, _) = split_providers(true);
        assert_eq!(
            bounded!(dispatch(
                State(providers),
                make_request(Method::GET, path, Body::empty())
            ))
            .status(),
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
}

#[tokio::test]
async fn only_the_dashboard_with_one_wrong_csrf_token_gets_the_stale_page_code() {
    let dashboard = "http://127.0.0.1:24861";
    let wrong = "wrong-token";
    for (origin, tokens, refusal) in [
        (dashboard, &[][..], "Not Found"),
        (dashboard, &[wrong][..], r#"{"error":"csrf_token_stale"}"#),
        (dashboard, &[wrong, wrong][..], "Not Found"),
        ("http://127.0.0.1:24860", &[wrong][..], "Not Found"),
    ] {
        let (providers, _) = split_providers(true);
        let mut request = make_request(Method::POST, "/api/counters/import", Body::empty());
        let headers = request.headers_mut();
        headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:24861"));
        headers.insert(header::ORIGIN, HeaderValue::from_static(origin));
        for token in tokens {
            headers.append("x-vosu-csrf", HeaderValue::from_static(token));
        }
        let response = bounded!(dispatch(State(providers), request));
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(bounded!(body(response)), refusal, "{origin} {tokens:?}");
    }
}

#[tokio::test]
async fn redirects_preserve_path_query_without_trusting_attacker_host() {
    for (host, expected) in [
        ("127.0.0.1:24860", "http://127.0.0.1:24861"),
        ("localhost:24860", "http://localhost:24861"),
        ("attacker.example:24860", "http://127.0.0.1:24861"),
        ("user@attacker.example", "http://127.0.0.1:24861"),
    ] {
        for path in [
            "/?q=one%20two",
            "/available?x=1",
            "/settings?overlay=sample&profile=other&embed=1",
            "/tools",
            "/plugins",
            "/settings?tool=fixture",
        ] {
            let (providers, _) = split_providers(false);
            let mut request = make_request(Method::GET, path, Body::empty());
            request
                .headers_mut()
                .insert(header::HOST, HeaderValue::from_str(host).unwrap());
            let response = bounded!(dispatch(State(providers), request));
            assert_eq!(response.status(), StatusCode::FOUND);
            assert_eq!(
                response.headers()[header::LOCATION],
                format!("{expected}{path}")
            );
        }
    }
}

#[tokio::test]
async fn discovery_publishes_effective_dashboard_origin_and_no_csrf_secret() {
    let (providers, origins) = split_providers(false);
    let response = bounded!(dispatch(
        State(providers.clone()),
        make_request(Method::GET, "/api/dashboard", Body::empty()),
    ));
    let value: Value = serde_json::from_slice(&bounded!(body(response))).unwrap();
    assert_eq!(
        value,
        serde_json::json!({"origin":"http://127.0.0.1:24861"})
    );
    *origins.dashboard.write() = crate::desktop::dashboard_url("0.0.0.0", 24862)
        .trim_end_matches('/')
        .to_owned();
    let response = bounded!(dispatch(
        State(providers),
        make_request(Method::GET, "/api/dashboard", Body::empty()),
    ));
    assert_eq!(
        serde_json::from_slice::<Value>(&bounded!(body(response))).unwrap(),
        serde_json::json!({"origin":"http://127.0.0.1:24862"})
    );
}

#[tokio::test]
async fn dashboard_ux_reads_are_not_overlay_management_routes() {
    for path in [
        "/api/dashboard/status",
        "/api/counters/details/sample",
        "/api/counters/search/sample",
        "/api/counters/updates",
        "/api/tools",
    ] {
        let (providers, _) = split_providers(false);
        assert_eq!(
            bounded!(dispatch(
                State(providers),
                make_request(Method::GET, path, Body::empty())
            ))
            .status(),
            StatusCode::NOT_FOUND,
        );
    }
    let (providers, _) = split_providers(true);
    let response = bounded!(dispatch(
        State(providers),
        make_request(Method::OPTIONS, "/api/dashboard", Body::empty()),
    ));
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(
        !response
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_HEADERS)
            .is_some_and(|value| value.to_str().unwrap().contains("X-Vosu-CSRF"))
    );
}

#[tokio::test]
async fn dashboard_refuses_all_websocket_upgrades_and_untrusted_hosts() {
    for path in [
        "/ws",
        "/tokens",
        "/websocket/v2",
        "/websocket/v2/precise",
        "/websocket/v2/subscribe",
        "/websocket/commands",
    ] {
        let (providers, _) = split_providers(true);
        let mut request = make_request(Method::GET, path, Body::empty());
        request
            .headers_mut()
            .insert(header::UPGRADE, HeaderValue::from_static("websocket"));
        request.headers_mut().insert(
            header::ORIGIN,
            HeaderValue::from_static("http://evil.example"),
        );
        assert_eq!(
            bounded!(dispatch(State(providers), request)).status(),
            StatusCode::FORBIDDEN
        );
    }
    for path in [
        "/",
        "/settings",
        "/api/dashboard",
        "/api/dashboard/status",
        "/api/counters/details/sample",
    ] {
        for host in [None, Some("rebind.attacker:24861"), Some("127.0.0.1:24860")] {
            let (providers, _) = split_providers(true);
            let mut request = make_request(Method::GET, path, Body::empty());
            request.headers_mut().remove(header::HOST);
            if let Some(host) = host {
                request
                    .headers_mut()
                    .insert(header::HOST, HeaderValue::from_str(host).unwrap());
            }
            assert_eq!(
                bounded!(dispatch(State(providers), request)).status(),
                StatusCode::FORBIDDEN
            );
        }
    }
}

#[tokio::test]
async fn dashboard_html_has_inert_context_csp_and_never_allows_framing() {
    struct Html;
    impl RouteDelegate for Html {
        fn handle(&self, _: Endpoint, _: Request, _: Bytes) -> ProviderFuture<'_, Response> {
            Box::pin(async {
                Response::builder()
                    .header(header::CONTENT_TYPE, "text/html")
                    .body(Body::from("<html><head><!--vosu-context--></head><body><!--vosu-context--></body></html>"))
                    .unwrap()
            })
        }
    }
    for (path, framed) in [
        ("/", false),
        ("/tools", false),
        ("/plugins", false),
        ("/settings", false),
        ("/settings?embed=1", false),
        ("/settings?embed=1&overlay=", false),
        ("/settings?embed=0&embed=1&overlay=sample", false),
        ("/settings?embed=1&overlay=&overlay=sample", false),
        ("/settings?embed=1&overlay=sample", false),
        ("/settings?embed=1&embed=0&overlay=sample", false),
    ] {
        let (mut providers, _) = split_providers(true);
        providers.delegate = Arc::new(Html);
        let response = bounded!(dispatch(
            State(providers),
            make_request(Method::GET, path, Body::empty()),
        ));
        let csp = response.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap();
        assert!(csp.contains("script-src 'self';"));
        assert_eq!(csp.contains("frame-ancestors 'none'"), !framed);
        assert_eq!(
            response.headers()[header::X_CONTENT_TYPE_OPTIONS],
            "nosniff"
        );
        let html = String::from_utf8(bounded!(body(response)).to_vec()).unwrap();
        assert!(html.contains("type=\"application/json\""));
        assert!(!html.contains("<script>"));
        assert!(!html.contains("window.VOSU_CSRF"));
        // Only the first marker is replaced (A7.1).
        assert_eq!(html.matches("type=\"application/json\"").count(), 1);
        assert!(html.contains("<body><!--vosu-context--></body>"));
    }
    // A shell without the marker gets no context at all.
    struct Plain;
    impl RouteDelegate for Plain {
        fn handle(&self, _: Endpoint, _: Request, _: Bytes) -> ProviderFuture<'_, Response> {
            Box::pin(async {
                Response::builder()
                    .header(header::CONTENT_TYPE, "text/html")
                    .body(Body::from("<html><head></head><body></body></html>"))
                    .unwrap()
            })
        }
    }
    let (mut providers, _) = split_providers(true);
    providers.delegate = Arc::new(Plain);
    let response = bounded!(dispatch(
        State(providers),
        make_request(Method::GET, "/", Body::empty()),
    ));
    let html = String::from_utf8(bounded!(body(response)).to_vec()).unwrap();
    assert_eq!(html, "<html><head></head><body></body></html>");
}

#[tokio::test]
async fn broker_http_permissions_are_exact_and_loopback_only() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("broker.json");
    let broker = Arc::new(super::super::broker::BrokerToken::new(path.clone()).unwrap());
    broker.publish("127.0.0.1:24860".parse().unwrap()).unwrap();
    let published: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let token = published["token"].as_str().unwrap();
    for (route, permitted) in [
        ("/api/counters/settings/sample", true),
        ("/api/counters/settings/sample?profile=stream", true),
        ("/api/counters/profiles", true),
        ("/api/counters/settings/sample?update=yes", false),
        ("/api/counters/settings/sample?update=no&update=yes", false),
        ("/api/settingsSave", false),
        ("/api/keys", false),
        ("/api/counters/delete/sample", false),
        ("/api/counters/open-root", false),
        ("/api/runUpdates", false),
    ] {
        for (peer, credential) in [
            ("127.0.0.1:41234", token),
            ("198.51.100.7:41234", token),
            ("127.0.0.1:41234", "wrong"),
        ] {
            let (providers, _) = split_providers(false);
            let mut request = make_request(Method::POST, route, Body::from("{}"));
            request
                .extensions_mut()
                .insert(ConnectInfo(PeerAddress(peer.parse().unwrap())));
            request.extensions_mut().insert(Some(broker.clone()));
            request.headers_mut().insert(
                header::AUTHORIZATION,
                HeaderValue::from_str(&format!("Bearer {credential}")).unwrap(),
            );
            let response = bounded!(dispatch(State(providers), request));
            assert_eq!(
                response.status(),
                if permitted && peer.starts_with("127.") && credential == token {
                    StatusCode::OK
                } else {
                    StatusCode::UNAUTHORIZED
                },
                "{route} {peer}"
            );
        }
    }
}

#[tokio::test]
async fn broker_http_revalidates_after_body_read_and_restart_rotates_token() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("broker.json");
    let broker = Arc::new(super::super::broker::BrokerToken::new(path.clone()).unwrap());
    broker.publish("127.0.0.1:24860".parse().unwrap()).unwrap();
    let published: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let credential =
        HeaderValue::from_str(&format!("Bearer {}", published["token"].as_str().unwrap())).unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let stream = futures_util::stream::once(async move {
        bounded!(rx).unwrap();
        Ok::<_, std::io::Error>(Bytes::from_static(b"{}"))
    });
    let (providers, _) = split_providers(false);
    let mut request = make_request(
        Method::POST,
        "/api/counters/settings/sample",
        Body::from_stream(stream),
    );
    request.extensions_mut().insert(Some(broker.clone()));
    request
        .headers_mut()
        .insert(header::AUTHORIZATION, credential.clone());
    let pending = dispatch(State(providers), request);
    tokio::pin!(pending);
    assert!(futures_util::poll!(&mut pending).is_pending());
    broker.disable();
    tx.send(()).unwrap();
    assert_eq!(bounded!(pending).status(), StatusCode::UNAUTHORIZED);

    let replacement = Arc::new(super::super::broker::BrokerToken::new(path).unwrap());
    replacement
        .publish("127.0.0.1:24860".parse().unwrap())
        .unwrap();
    let (providers, _) = split_providers(false);
    let mut request = make_request(Method::POST, "/api/counters/profiles", Body::from("{}"));
    request.extensions_mut().insert(Some(replacement));
    request
        .headers_mut()
        .insert(header::AUTHORIZATION, credential);
    assert_eq!(
        bounded!(dispatch(State(providers), request)).status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn updater_and_migration_endpoints_are_dashboard_only_post_csrf_protected() {
    for (path, expected) in [
        ("/api/updater/check", Endpoint::UpdaterCheck),
        (
            "/api/updater/clear-quarantine",
            Endpoint::UpdaterClearQuarantine,
        ),
        ("/api/migration/dismiss", Endpoint::MigrationDismiss),
        ("/api/setup/capabilities", Endpoint::CapabilitySetup),
    ] {
        assert_eq!(classify(&Method::POST, path), Some(expected), "{path}");
        for method in [Method::GET, Method::HEAD, Method::OPTIONS, Method::DELETE] {
            assert_eq!(classify(&method, path), None, "{method} {path}");
        }
        assert_eq!(classify(&Method::POST, &format!("{path}/")), None);

        // Overlay listener never exposes these dashboard-only routes even when
        // the request passes the overlay Origin check.
        let (overlay_providers, origins) = split_providers(false);
        let mut overlay_request = make_request(Method::POST, path, Body::empty());
        overlay_request
            .headers_mut()
            .insert(header::HOST, HeaderValue::from_static("localhost:24860"));
        overlay_request.headers_mut().insert(
            header::ORIGIN,
            HeaderValue::from_static("http://localhost:24860"),
        );
        overlay_request
            .headers_mut()
            .insert("x-vosu-csrf", HeaderValue::from_str(&origins.csrf).unwrap());
        assert_eq!(
            bounded!(dispatch(State(overlay_providers), overlay_request)).status(),
            StatusCode::NOT_FOUND,
            "overlay must return 404 for {path}"
        );

        // Dashboard listener rejects missing CSRF and accepts exact origin + CSRF.
        for with_csrf in [false, true] {
            let (dash_providers, origins) = split_providers(true);
            let mut dash_request = make_request(Method::POST, path, Body::empty());
            dash_request
                .headers_mut()
                .insert(header::HOST, HeaderValue::from_static("127.0.0.1:24861"));
            dash_request.headers_mut().insert(
                header::ORIGIN,
                HeaderValue::from_static("http://127.0.0.1:24861"),
            );
            if with_csrf {
                dash_request
                    .headers_mut()
                    .insert("x-vosu-csrf", HeaderValue::from_str(&origins.csrf).unwrap());
            }
            assert_eq!(
                bounded!(dispatch(State(dash_providers), dash_request)).status(),
                if with_csrf {
                    StatusCode::OK
                } else {
                    StatusCode::FORBIDDEN
                },
                "{path} csrf={with_csrf}"
            );
        }
    }
}

#[tokio::test]
async fn state_route_fast_path_preserves_upgrade_rejection_and_cors() {
    let payload = Bytes::from_static(br#"{"play":{"score":42}}"#);
    let mut keep_alive = Request::builder()
        .method(Method::GET)
        .uri("/json/v2")
        .header(header::HOST, "127.0.0.1")
        .header(header::CONNECTION, "keep-alive")
        .extension(ConnectInfo(ConnectionAddresses {
            peer: "127.0.0.1:41234".parse().unwrap(),
            local: Some("127.0.0.1:24050".parse().unwrap()),
        }))
        .body(Body::empty())
        .unwrap();
    let response = bounded!(dispatch(
        State(providers(CachedJson::Ready(payload.clone()))),
        keep_alive,
    ));
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
    assert_eq!(bounded!(body(response)), payload);

    keep_alive = make_request(Method::GET, "/json/v2", Body::empty());
    keep_alive.headers_mut().insert(
        header::CONNECTION,
        HeaderValue::from_static("keep-alive, Upgrade"),
    );
    keep_alive
        .headers_mut()
        .insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    let upgrade = bounded!(dispatch(
        State(providers(CachedJson::Ready(payload))),
        keep_alive,
    ));
    assert_eq!(upgrade.status(), StatusCode::NOT_FOUND);
    assert_eq!(upgrade.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
    assert_eq!(bounded!(body(upgrade)), "Not Found");
}

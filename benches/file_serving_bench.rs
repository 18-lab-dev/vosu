#![expect(
    clippy::disallowed_methods,
    reason = "disposable serving fixture files"
)]

#[path = "../crates/vosu-adapter-upstream/tests/support/mod.rs"]
mod declared_roots;
#[path = "support/io_fixture.rs"]
mod io_fixture;

use axum::{
    body::{Body, Bytes},
    extract::{ConnectInfo, State},
    response::Response,
};
use criterion::{Criterion, criterion_group, criterion_main};
use futures_util::StreamExt;
use http::{HeaderMap, Method, Request, StatusCode, header};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    sync::Arc,
    time::{Duration, Instant},
};
use vosu_core::{
    plugin::{ProcessRecord, ProcessSource},
    runtime::TestDaemon,
    server::{
        auth::AuthorizationPolicy,
        routes::{
            self, CachedJson, PeerAddress, ProviderFuture, RouteProviders, StateJsonProvider,
            StateRoute,
        },
        service::SurfaceRouter,
        websocket::{Schema, StateProvider, StateSnapshot, WebSocketHub},
    },
};

const FILE: &str = "/files/beatmap/Set/audio.mp3";
const TREE: &str = "/Songs/Listing/";
const FILE_LEN: usize = 16 * 1024 * 1024;
const OFFSET: usize = 3 * 1024 * 1024 + 37;
const RANGE_LEN: usize = 64 * 1024;
const WAIT: Duration = Duration::from_secs(10);
type Hash = [u8; 32];
// The baseline directory template with the 256 independent seeded links.
const TREE_BODY: Hash = [
    0x16, 0x0f, 0xd9, 0x7b, 0x78, 0xc0, 0xfd, 0xdc, 0x2e, 0x8b, 0xae, 0x2b, 0x45, 0x49, 0x07, 0xfa,
    0x11, 0xfe, 0x2a, 0x27, 0x6c, 0xcd, 0xbd, 0xec, 0x7e, 0x60, 0x66, 0xa4, 0x9e, 0x84, 0x63, 0x3e,
];

struct NoState;
impl StateJsonProvider for NoState {
    fn cached_json(&self, _: StateRoute) -> ProviderFuture<'_, CachedJson> {
        Box::pin(async { CachedJson::NotReady })
    }
}
impl StateProvider for NoState {
    fn poll_rate(&self, _: Schema) -> Duration {
        Duration::from_millis(100)
    }
    fn subscribe(&self, _: Schema) -> tokio::sync::watch::Receiver<u64> {
        tokio::sync::watch::channel(0).1
    }
    fn capture(&self, _: Schema) -> Option<Arc<dyn StateSnapshot>> {
        None
    }
}

struct NoProcesses;
impl ProcessSource for NoProcesses {
    fn enumerate(&self) -> io::Result<Vec<ProcessRecord>> {
        Ok(Vec::new())
    }
}

fn request(method: Method, path: &str, headers: &[(&str, &str)]) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "127.0.0.1");
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let mut request = builder.body(Body::empty()).unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo(PeerAddress("127.0.0.1:12345".parse().unwrap())));
    request
}

// Retain body chunks without copying their data. Hash after the timed read so
// the full stream is consumed without making SHA-256 throughput the score.
async fn chunks(response: Response) -> (StatusCode, HeaderMap, Vec<Bytes>) {
    let (parts, body) = response.into_parts();
    let mut stream = body.into_data_stream();
    let mut chunks = Vec::new();
    let mut size = 0;
    while let Some(next) = stream.next().await {
        let bytes = next.unwrap();
        size += bytes.len();
        assert!(size <= FILE_LEN);
        chunks.push(bytes);
    }
    (parts.status, parts.headers, chunks)
}

fn body_identity(chunks: &[Bytes]) -> (usize, Hash) {
    let mut digest = Sha256::new();
    let mut size = 0;
    for bytes in chunks {
        size += bytes.len();
        digest.update(bytes);
    }
    (size, digest.finalize().into())
}

struct Expected<'a> {
    status: StatusCode,
    size: usize,
    digest: Hash,
    range: Option<String>,
    content_length: Option<usize>,
    accept_range: bool,
    content_type: Option<&'static str>,
    etag: Option<&'a str>,
}
impl Expected<'_> {
    fn check(&self, status: StatusCode, headers: &HeaderMap, chunks: &[Bytes]) {
        let get = |name| headers.get(name).map(|v| v.to_str().unwrap());
        assert_eq!(status, self.status);
        assert_eq!(get(header::CONTENT_RANGE), self.range.as_deref());
        assert_eq!(get(header::CONTENT_TYPE), self.content_type);
        assert_eq!(
            get(header::ACCEPT_RANGES),
            self.accept_range.then_some("bytes")
        );
        assert_eq!(
            get(header::CONTENT_LENGTH).map(|v| v.parse().unwrap()),
            self.content_length
        );
        assert_eq!(get(header::CONTENT_SECURITY_POLICY), Some("sandbox"));
        assert_eq!(get(header::X_CONTENT_TYPE_OPTIONS), Some("nosniff"));
        if let Some(etag) = self.etag {
            assert_eq!(get(header::ETAG), Some(etag));
            assert!(
                get(header::LAST_MODIFIED).is_some_and(|v| httpdate::parse_http_date(v).is_ok())
            );
            assert_eq!(get(header::CACHE_CONTROL), Some("no-cache"));
        }
        assert_eq!(body_identity(chunks), (self.size, self.digest));
    }
}

fn files(c: &mut Criterion) {
    let case = declared_roots::Case::new(false);
    let mut data = Vec::with_capacity(FILE_LEN);
    let mut seed = 0x6be1_36d5_u32;
    for _ in 0..FILE_LEN / 4 {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        data.extend_from_slice(&seed.to_le_bytes());
    }
    fs::write(case.songs().join("Set/audio.mp3"), &data).unwrap();
    let directory = case.songs().join("Listing");
    fs::create_dir(&directory).unwrap();
    for i in 0..256 {
        fs::write(directory.join(format!("entry-{i:03}.txt")), [i as u8]).unwrap();
    }
    io_fixture::report("file-serving", case.root.path());

    let state = Arc::new(NoState);
    let [entries, _, _] = vosu::BUNDLE.hosts.adapter_routes(
        std::array::from_fn(|_| state.clone() as Arc<dyn StateJsonProvider>),
        [
            Schema::V1,
            Schema::StreamCompanion,
            Schema::V2,
            Schema::V2Precise,
        ]
        .map(|schema| WebSocketHub::new(schema, state.clone())),
        case.requester.clone(),
    );
    let _lease = case.requester.register_routes(entries).unwrap();
    let providers = RouteProviders {
        authorization: Arc::new(AuthorizationPolicy::new("", "127.0.0.1")),
        delegate: Arc::new(SurfaceRouter::new(
            case.host.clone(),
            case.requester.clone(),
        )),
    };
    let serve = |request| {
        case.run(async { chunks(routes::dispatch(State(providers.clone()), request).await).await })
    };
    let (_, header, _) = serve(request(Method::HEAD, FILE, &[]));
    let etag = header[header::ETAG].to_str().unwrap();
    assert!(etag.starts_with('"') && etag.ends_with('"'));
    let file = |status, start, end, with_body, ranged: bool, typed: bool, length| Expected {
        status,
        size: if with_body { end - start } else { 0 },
        digest: Sha256::digest(if with_body { &data[start..end] } else { &[] }).into(),
        range: ranged.then(|| format!("bytes {start}-{}/{FILE_LEN}", end - 1)),
        content_length: length,
        accept_range: typed,
        content_type: typed.then_some("audio/mpeg; charset=utf-8"),
        etag: Some(etag),
    };
    for (range, start, end) in [
        ("bytes=0-15".into(), 0, 16),
        (
            format!("bytes={}-{}", FILE_LEN - 1, FILE_LEN - 1),
            FILE_LEN - 1,
            FILE_LEN,
        ),
        ("bytes=-47".into(), FILE_LEN - 47, FILE_LEN),
        (format!("bytes={}-", FILE_LEN - 4), FILE_LEN - 4, FILE_LEN),
    ] {
        let expected = file(
            StatusCode::PARTIAL_CONTENT,
            start,
            end,
            true,
            true,
            true,
            Some(end - start),
        );
        let (status, headers, body) = serve(request(Method::GET, FILE, &[("range", &range)]));
        expected.check(status, &headers, &body);
    }
    let mut unsatisfied = file(
        StatusCode::RANGE_NOT_SATISFIABLE,
        0,
        0,
        false,
        false,
        false,
        None,
    );
    unsatisfied.range = Some(format!("bytes */{FILE_LEN}"));
    // The compatibility route rejects an explicit end beyond EOF rather
    // than clamping it, even when the start would otherwise be valid.
    for invalid in [
        format!("bytes={}-{}", FILE_LEN - 4, FILE_LEN + 100),
        format!("bytes={FILE_LEN}-"),
    ] {
        let (status, headers, body) = serve(request(Method::GET, FILE, &[("range", &invalid)]));
        unsatisfied.check(status, &headers, &body);
    }

    let (status, headers, body) = serve(request(Method::GET, TREE, &[]));
    let listing = body.iter().flatten().copied().collect::<Vec<_>>();
    let listing = std::str::from_utf8(&listing).unwrap();
    let distinguish_entries = |html: &str| {
        html.matches("<li><a ").count() == 256
            && (0..256).all(|i| {
                html.contains(&format!(
                    "<li><a href=\"{TREE}entry-{i:03}.txt\">entry-{i:03}.txt</a></li>"
                ))
            })
    };
    assert!(distinguish_entries(listing));
    assert!(!distinguish_entries(
        &listing.replace("entry-154.txt", "entry-155.txt")
    ));
    let tree = Expected {
        status: StatusCode::OK,
        size: 19_261,
        digest: TREE_BODY,
        range: None,
        content_length: None,
        accept_range: false,
        content_type: Some("text/html; charset=utf-8"),
        etag: None,
    };
    tree.check(status, &headers, &body);
    assert_ne!(
        body_identity(&[Bytes::copy_from_slice(
            &data[OFFSET + 1..OFFSET + RANGE_LEN + 1]
        )]),
        (
            RANGE_LEN,
            Sha256::digest(&data[OFFSET..OFFSET + RANGE_LEN]).into()
        )
    );

    let range = format!("bytes={OFFSET}-{}", OFFSET + RANGE_LEN - 1);
    let mut group = c.benchmark_group("file_serving");
    for (name, method, path, request_headers, expected) in [
        (
            "range_64k_from_16mib",
            Method::GET,
            FILE,
            &[("range", range.as_str())][..],
            file(
                StatusCode::PARTIAL_CONTENT,
                OFFSET,
                OFFSET + RANGE_LEN,
                true,
                true,
                true,
                Some(RANGE_LEN),
            ),
        ),
        (
            "stream_16mib",
            Method::GET,
            FILE,
            &[],
            file(
                StatusCode::OK,
                0,
                FILE_LEN,
                true,
                false,
                true,
                Some(FILE_LEN),
            ),
        ),
        (
            "head_16mib",
            Method::HEAD,
            FILE,
            &[],
            file(
                StatusCode::OK,
                0,
                FILE_LEN,
                false,
                false,
                true,
                Some(FILE_LEN),
            ),
        ),
        (
            "etag_304",
            Method::GET,
            FILE,
            &[("if-none-match", etag)][..],
            file(StatusCode::NOT_MODIFIED, 0, 0, false, false, false, None),
        ),
        ("tree_256_entries", Method::GET, TREE, &[], tree),
    ] {
        group.bench_function(name, |b| {
            b.iter_custom(|iters| {
                let mut elapsed = Duration::ZERO;
                for _ in 0..iters {
                    let req = request(method.clone(), path, request_headers);
                    let start = Instant::now();
                    let (status, headers, body) = serve(req);
                    elapsed += start.elapsed();
                    expected.check(status, &headers, &body);
                }
                elapsed
            });
        });
    }
    group.finish();
}

async fn host_get(client: &reqwest::Client, url: &str) -> (StatusCode, HeaderMap, Vec<Bytes>) {
    let mut response = client.get(url).send().await.unwrap();
    let mut parts = Vec::new();
    let mut size = 0;
    while let Some(chunk) = response.chunk().await.unwrap() {
        size += chunk.len();
        assert!(size <= 4 * 1024 * 1024);
        parts.push(chunk);
    }
    (response.status(), response.headers().clone(), parts)
}

struct Hosts {
    _root: tempfile::TempDir,
    runtime: tokio::runtime::Runtime,
    daemon: TestDaemon,
    overlay: std::net::SocketAddr,
    dashboard: std::net::SocketAddr,
    client: reqwest::Client,
}

fn start_hosts() -> Hosts {
    let root = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let (daemon, overlay, dashboard) = runtime.block_on(async {
        let mut daemon = TestDaemon::new(root.path(), &vosu::BUNDLE).await;
        daemon.config().update(|config| {
            config.server_ip = "127.0.0.1".into();
            config.dashboard_ip = "127.0.0.1".into();
            config.server_port = 0.0;
            config.dashboard_port = 0.0;
        });
        tokio::time::timeout(WAIT, daemon.compose(Arc::new(NoProcesses)))
            .await
            .unwrap()
            .unwrap();
        let (overlay, dashboard) = daemon.listener_addresses().await;
        (daemon, overlay, dashboard)
    });
    let client = reqwest::Client::builder()
        .timeout(WAIT)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    Hosts {
        _root: root,
        runtime,
        daemon,
        overlay,
        dashboard,
        client,
    }
}

fn hosts(c: &mut Criterion) {
    let mut hosts = None;
    let mut group = c.benchmark_group("host_serving");
    for (name, path, content_type) in [
        ("dashboard_page", "/", "text/html; charset=utf-8"),
        (
            "dashboard_asset",
            "/assets/homepage.js",
            "text/javascript; charset=utf-8",
        ),
        (
            "tool_asset",
            "/tools/_host/v2/bridge.js",
            "text/javascript; charset=utf-8",
        ),
    ] {
        group.bench_function(name, |b| {
            let Hosts {
                runtime,
                dashboard,
                overlay,
                client,
                ..
            } = hosts.get_or_insert_with(start_hosts);
            let addr = if name == "tool_asset" {
                &*overlay
            } else {
                &*dashboard
            };
            let url = format!("http://{addr}{path}");
            let (status, headers, initial) = runtime.block_on(host_get(client, &url));
            assert_eq!(status, StatusCode::OK);
            assert_eq!(headers[header::CONTENT_TYPE], content_type);
            let expected = match name {
                "dashboard_asset" => {
                    let source = include_bytes!("../assets/server/homepage.js");
                    (source.len(), Sha256::digest(source).into())
                }
                "tool_asset" => {
                    let source = format!(
                        "const metadata = [];\nconst dashboardUrl = \"http://{dashboard}\";\n{}",
                        include_str!("../assets/server/tool-bridge.js")
                    );
                    (source.len(), Sha256::digest(source).into())
                }
                _ => {
                    // Per-launch CSRF context precludes a constant digest.
                    // Verify the stable page contract, then pin this body.
                    let page = initial.iter().flatten().copied().collect::<Vec<_>>();
                    let html = std::str::from_utf8(&page).unwrap();
                    for expected in ["/assets/homepage.js", "/assets/homepage.css", "vosu"] {
                        assert!(html.contains(expected), "dashboard lost {expected}");
                    }
                    body_identity(&initial)
                }
            };
            assert_eq!(body_identity(&initial), expected);
            let mut incomplete = initial;
            incomplete.pop().unwrap();
            assert_ne!(body_identity(&incomplete), expected);
            b.iter_custom(|iters| {
                let mut elapsed = Duration::ZERO;
                for _ in 0..iters {
                    let start = Instant::now();
                    let (status, headers, body) = runtime.block_on(host_get(client, &url));
                    elapsed += start.elapsed();
                    assert_eq!(status, StatusCode::OK);
                    assert_eq!(headers[header::CONTENT_TYPE], content_type);
                    assert_eq!(body_identity(&body), expected);
                }
                elapsed
            });
        });
    }
    group.finish();
    if let Some(Hosts {
        runtime,
        daemon,
        _root,
        ..
    }) = hosts
    {
        runtime.block_on(async {
            tokio::time::timeout(WAIT, daemon.shutdown())
                .await
                .unwrap()
                .unwrap()
        });
    }
}

criterion_group!(benches, files, hosts);
criterion_main!(benches);

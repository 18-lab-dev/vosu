use super::super::{
    auth::AuthorizationPolicy,
    routes::{CachedJson, Endpoint, ProviderFuture, RouteDelegate, StateJsonProvider, StateRoute},
};
use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{Mutex, Notify},
};
use vosu_proptest::bounded;

struct ProductionState;
impl StateJsonProvider for ProductionState {
    fn cached_json(&self, _: StateRoute) -> ProviderFuture<'_, CachedJson> {
        Box::pin(async { CachedJson::Ready(bytes::Bytes::from_static(br#"{"ok":true}"#)) })
    }
}
struct HangingState;
impl StateJsonProvider for HangingState {
    fn cached_json(&self, _: StateRoute) -> ProviderFuture<'_, CachedJson> {
        Box::pin(std::future::pending())
    }
}
/// The state route as a bundled adapter registers it.
struct ProductionDelegate(Arc<dyn StateJsonProvider>);
impl RouteDelegate for ProductionDelegate {
    fn registered_http<'a>(
        &'a self,
        _: &'a axum::extract::Request,
    ) -> Option<ProviderFuture<'a, axum::response::Response>> {
        Some(Box::pin(async move {
            let (status, body) = self.0.cached_json(StateRoute::V1).await.status_body();
            axum::response::Response::builder()
                .status(status)
                .header(axum::http::header::CONTENT_TYPE, "application/json")
                .body(axum::body::Body::from(body))
                .unwrap()
        }))
    }
    fn handle(
        &self,
        _: Endpoint,
        _: axum::extract::Request,
        _: bytes::Bytes,
    ) -> ProviderFuture<'_, axum::response::Response> {
        Box::pin(async { axum::response::Response::new(axum::body::Body::empty()) })
    }
}
fn production_providers(state: Arc<dyn StateJsonProvider>) -> RouteProviders {
    RouteProviders {
        authorization: Arc::new(AuthorizationPolicy::new("127.0.0.1,localhost", "localhost")),
        delegate: Arc::new(ProductionDelegate(state)),
    }
}
async fn http_get(address: SocketAddr, path: &str) -> io::Result<Vec<u8>> {
    http_request(address, "GET", path).await
}
async fn http_request(address: SocketAddr, method: &str, path: &str) -> io::Result<Vec<u8>> {
    let mut stream = bounded!(TcpStream::connect(address))?;
    bounded!(
        stream.write_all(
            format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
    )?;
    let mut response = Vec::new();
    bounded!(stream.read_to_end(&mut response))?;
    Ok(response)
}

struct Resolver(Vec<SocketAddr>);
impl HostResolver for Resolver {
    fn resolve<'a>(
        &'a self,
        _: &'a ListenTarget,
    ) -> RuntimeFuture<'a, io::Result<Vec<SocketAddr>>> {
        Box::pin(async move { Ok(self.0.clone()) })
    }
}
struct CancelGuard<'a>(&'a AtomicBool);
impl Drop for CancelGuard<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}
struct RacingResolver {
    address: SocketAddr,
    started: Notify,
    cancelled: AtomicBool,
}
impl HostResolver for RacingResolver {
    fn resolve<'a>(
        &'a self,
        target: &'a ListenTarget,
    ) -> RuntimeFuture<'a, io::Result<Vec<SocketAddr>>> {
        Box::pin(async move {
            if target.host == "slow.test" {
                let guard = CancelGuard(&self.cancelled);
                self.started.notify_one();
                std::future::pending::<()>().await;
                drop(guard);
            }
            Ok(vec![self.address])
        })
    }
}

struct Handle {
    address: SocketAddr,
    began: AtomicBool,
    cancelled: AtomicBool,
    hold: bool,
    released: CancellationToken,
}
impl BoundListener for Handle {
    fn address(&self) -> SocketAddr {
        self.address
    }
    fn begin_drain(&self) {
        self.began.store(true, Ordering::SeqCst);
    }
    fn drained(&self) -> RuntimeFuture<'_, ()> {
        Box::pin(async move {
            if self.hold {
                self.released.cancelled().await;
            }
        })
    }
    fn cancel_survivors(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.released.cancel();
    }
}
struct Binder {
    calls: AtomicUsize,
    fail_call: AtomicUsize,
    handles: Mutex<Vec<Arc<Handle>>>,
}
impl ListenerBinder for Binder {
    fn bind<'a>(
        &'a self,
        _: &'a ListenTarget,
        address: SocketAddr,
    ) -> RuntimeFuture<'a, io::Result<Arc<dyn BoundListener>>> {
        Box::pin(async move {
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if self.fail_call.load(Ordering::SeqCst) == call {
                return Err(io::Error::new(io::ErrorKind::AddrInUse, "busy"));
            }
            let handle = Arc::new(Handle {
                address,
                began: AtomicBool::new(false),
                cancelled: AtomicBool::new(false),
                hold: true,
                released: CancellationToken::new(),
            });
            self.handles.lock().await.push(handle.clone());
            Ok(handle as Arc<dyn BoundListener>)
        })
    }
}
struct RebindBinder {
    calls: AtomicUsize,
    handles: Mutex<Vec<Arc<Handle>>>,
}
impl ListenerBinder for RebindBinder {
    fn bind<'a>(
        &'a self,
        _: &'a ListenTarget,
        address: SocketAddr,
    ) -> RuntimeFuture<'a, io::Result<Arc<dyn BoundListener>>> {
        Box::pin(async move {
            let hold = self.calls.fetch_add(1, Ordering::SeqCst) == 0;
            let handle = Arc::new(Handle {
                address,
                began: AtomicBool::new(false),
                cancelled: AtomicBool::new(false),
                hold,
                released: CancellationToken::new(),
            });
            self.handles.lock().await.push(handle.clone());
            Ok(handle as Arc<dyn BoundListener>)
        })
    }
}

struct PortResolver;
impl HostResolver for PortResolver {
    fn resolve<'a>(
        &'a self,
        target: &'a ListenTarget,
    ) -> RuntimeFuture<'a, io::Result<Vec<SocketAddr>>> {
        Box::pin(async move { Ok(vec![SocketAddr::from(([127, 0, 0, 1], target.port))]) })
    }
}
async fn unused_port() -> u16 {
    let listener = bounded!(TcpListener::bind("127.0.0.1:0")).unwrap();
    listener.local_addr().unwrap().port()
}
async fn wait_effective(state: &mut watch::Receiver<ListenerState>, host: &str) -> SocketAddr {
    loop {
        if let Some(value) = state
            .borrow()
            .effective
            .as_ref()
            .filter(|value| value.target.host == host)
        {
            return value.address;
        }
        bounded!(state.changed()).unwrap();
    }
}

fn broker_listener_runtime(
    broker: Arc<crate::server::broker::BrokerToken>,
) -> (ListenerRuntime, watch::Receiver<ListenerState>) {
    let factory = AxumListenerFactory::new(production_providers(Arc::new(ProductionState)))
        .with_broker(Some(broker), None);
    ListenerRuntime::new(Arc::new(PortResolver), Arc::new(TokioBinder(factory)))
}

fn broker_descriptor(path: &std::path::Path) -> serde_json::Value {
    serde_json::from_slice(&vosu_sys::platform::read_published(path).unwrap()).unwrap()
}

fn broker_headers(descriptor: &serde_json::Value) -> axum::http::HeaderMap {
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        axum::http::header::AUTHORIZATION,
        format!("Bearer {}", descriptor["token"].as_str().unwrap())
            .parse()
            .unwrap(),
    );
    headers
}

#[tokio::test]
async fn broker_publication_failure_keeps_effective_rebind_and_disables_writes() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("broker.json");
    let broker = Arc::new(crate::server::broker::BrokerToken::new(path.clone()).unwrap());
    let (runtime, mut state) = broker_listener_runtime(Arc::clone(&broker));
    let (desired, rx) = watch::channel(ListenTarget::new("first.test", 0));
    let stop = CancellationToken::new();
    let task = tokio::spawn(runtime.run(rx, stop.clone()));
    let original = bounded!(wait_effective(&mut state, "first.test"));
    let headers = broker_headers(&broker_descriptor(&path));
    let peer = Some("127.0.0.1".parse().unwrap());
    assert_eq!(broker.authorize(&headers, peer), Ok(true));

    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let target = ListenTarget::new("second.test", 0);
    desired.send(target.clone()).unwrap();
    let address = bounded!(wait_effective(&mut state, "second.test"));
    assert_ne!(address, original);
    assert_eq!(state.borrow().effective.as_ref().unwrap().target, target);
    assert_eq!(broker.authorize(&headers, peer), Err(()));
    let response = bounded!(http_get(address, "/json/v2")).unwrap();
    assert!(response.starts_with(b"HTTP/1.1 200"));
    stop.cancel();
    bounded!(task).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn restarted_listener_publishes_fresh_broker_before_first_http_answer() {
    // Holding the only blocking worker keeps the real publication queued,
    // giving the connected client a deterministic pre-publication window.
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap()
        .block_on(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("broker.json");
            let broker = Arc::new(crate::server::broker::BrokerToken::new(path.clone()).unwrap());
            let (runtime, mut state) = broker_listener_runtime(broker);
            let (_desired, rx) = watch::channel(ListenTarget::new("localhost", 0));
            let stop = CancellationToken::new();
            let task = tokio::spawn(runtime.run(rx, stop.clone()));
            let address = bounded!(wait_effective(&mut state, "localhost"));
            let old = broker_descriptor(&path);
            stop.cancel();
            bounded!(task).unwrap();

            let broker = Arc::new(crate::server::broker::BrokerToken::new(path.clone()).unwrap());
            let (runtime, _) = broker_listener_runtime(Arc::clone(&broker));
            let (entered, running) = tokio::sync::oneshot::channel();
            let (release, blocked) = std::sync::mpsc::channel();
            let blocking = tokio::task::spawn_blocking(move || {
                entered.send(()).unwrap();
                blocked.recv().unwrap();
            });
            bounded!(running).unwrap();
            let (_desired, rx) = watch::channel(ListenTarget::new("localhost", address.port()));
            let stop = CancellationToken::new();
            let task = tokio::spawn(runtime.run(rx, stop.clone()));
            let mut stream = bounded!(async {
                loop {
                    match TcpStream::connect(address).await {
                        Ok(stream) => break stream,
                        Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                            time::sleep(Duration::from_millis(1)).await;
                        }
                        Err(error) => panic!("could not connect to restarted listener: {error}"),
                    }
                }
            });
            bounded!(stream.write_all(
                b"GET /json/v2 HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
            ))
            .unwrap();
            let mut response = Vec::new();
            let early =
                time::timeout(Duration::from_millis(75), stream.read_to_end(&mut response)).await;
            release.send(()).unwrap();
            bounded!(blocking).unwrap();
            assert!(
                early.is_err(),
                "the first response preceded broker publication"
            );
            bounded!(stream.read_to_end(&mut response)).unwrap();
            assert!(response.starts_with(b"HTTP/1.1 200"));
            let fresh = broker_descriptor(&path);
            let peer = Some(address.ip());
            assert_ne!(fresh["token"], old["token"]);
            assert_eq!(broker.authorize(&broker_headers(&fresh), peer), Ok(true));
            assert_eq!(broker.authorize(&broker_headers(&old), peer), Err(()));
            stop.cancel();
            bounded!(task).unwrap();
        });
}

#[tokio::test]
async fn connection_registry_observes_the_last_connection_removal() {
    let listener = bounded!(TcpListener::bind("127.0.0.1:0")).unwrap();
    let address = listener.local_addr().unwrap();
    let connect = tokio::spawn(async move { bounded!(TcpStream::connect(address)).unwrap() });
    let (server, _) = bounded!(listener.accept()).unwrap();
    let client = bounded!(connect).unwrap();
    let registry = Arc::new(ConnectionRegistry::default());
    let id = registry.insert(server.into_std().unwrap());
    let waiting = tokio::spawn({
        let registry = registry.clone();
        async move { bounded!(registry.wait_empty()) }
    });

    tokio::task::yield_now().await;
    registry.remove(id);
    bounded!(time::timeout(Duration::from_millis(50), waiting))
        .unwrap()
        .unwrap();
    drop(client);
}

#[tokio::test]
async fn accepted_connections_disable_nagle_for_small_state_frames() {
    use axum::serve::Listener as _;

    let listener = bounded!(TcpListener::bind("127.0.0.1:0")).unwrap();
    let address = listener.local_addr().unwrap();
    let mut tracked = TrackedListener {
        listener: Arc::new(listener),
        fixed_local: (!address.ip().is_unspecified()).then_some(address),
        registry: Arc::new(ConnectionRegistry::default()),
        flushes: Arc::new(ResponseFlushRegistry::default()),
    };
    let connect = tokio::spawn(async move { bounded!(TcpStream::connect(address)).unwrap() });
    let (io, _) = bounded!(tracked.accept());
    let _client = bounded!(connect).unwrap();
    assert!(io.stream.nodelay().unwrap());
}

#[tokio::test]
async fn production_factory_binds_effective_address_and_serves_requests() {
    let binder = TokioBinder(AxumListenerFactory::new(production_providers(Arc::new(
        ProductionState,
    ))));
    let listener = bounded!(binder.bind(
        &ListenTarget::new("localhost", 0),
        "127.0.0.1:0".parse().unwrap(),
    ))
    .unwrap();
    assert_ne!(listener.address().port(), 0);
    let response = bounded!(http_get(listener.address(), "/json")).unwrap();
    let response = String::from_utf8(response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200 OK"));
    assert!(response.contains(r#"{"ok":true}"#));
    assert!(
        response
            .to_ascii_lowercase()
            .contains("access-control-allow-origin: *")
    );
    listener.begin_drain();
    bounded!(time::timeout(
        Duration::from_millis(100),
        listener.drained()
    ))
    .unwrap();
}

#[tokio::test]
async fn production_runtime_rebinds_before_old_drain_and_shutdown_stops_new_accepts() {
    let first_port = bounded!(unused_port());
    let second_port = bounded!(unused_port());
    let binder = Arc::new(TokioBinder(AxumListenerFactory::new(production_providers(
        Arc::new(ProductionState),
    ))));
    let (runtime, mut state) = ListenerRuntime::with_policy(
        Arc::new(PortResolver),
        binder,
        vec![Duration::from_millis(1)].into(),
        Duration::from_millis(20),
    );
    let (tx, rx) = watch::channel(ListenTarget::new("first.test", first_port));
    let stop = CancellationToken::new();
    let task = tokio::spawn(runtime.run(rx, stop.clone()));
    let first = bounded!(wait_effective(&mut state, "first.test"));
    assert!(
        String::from_utf8(bounded!(http_get(first, "/json")).unwrap())
            .unwrap()
            .contains(r#"{"ok":true}"#)
    );

    tx.send(ListenTarget::new("second.test", second_port))
        .unwrap();
    let second = bounded!(wait_effective(&mut state, "second.test"));
    assert!(
        String::from_utf8(bounded!(http_get(second, "/json")).unwrap())
            .unwrap()
            .contains(r#"{"ok":true}"#)
    );
    for _ in 0..20 {
        if bounded!(TcpStream::connect(first)).is_err() {
            break;
        }
        bounded!(time::sleep(Duration::from_millis(2)));
    }
    assert!(bounded!(TcpStream::connect(first)).is_err());

    stop.cancel();
    bounded!(task).unwrap();
    assert!(bounded!(TcpStream::connect(second)).is_err());
}

#[tokio::test]
async fn production_drain_deadline_force_closes_active_connection() {
    let binder = TokioBinder(AxumListenerFactory::new(production_providers(Arc::new(
        HangingState,
    ))));
    let listener = bounded!(binder.bind(
        &ListenTarget::new("localhost", 0),
        "127.0.0.1:0".parse().unwrap(),
    ))
    .unwrap();
    let mut stream = bounded!(TcpStream::connect(listener.address())).unwrap();
    bounded!(stream.write_all(b"GET /json HTTP/1.1\r\nHost: localhost\r\n\r\n")).unwrap();
    bounded!(time::sleep(Duration::from_millis(5)));
    bounded!(drain(listener, Duration::from_millis(5)));
    let mut byte = [0_u8; 1];
    let read = bounded!(time::timeout(
        Duration::from_millis(50),
        stream.read(&mut byte)
    ))
    .unwrap();
    assert!(read.is_err() || read.unwrap() == 0);
}

#[tokio::test]
async fn drain_deadline_does_not_wait_for_broken_completion_signal() {
    struct StuckListener {
        cancelled: AtomicBool,
    }

    impl BoundListener for StuckListener {
        fn address(&self) -> SocketAddr {
            "127.0.0.1:0".parse().unwrap()
        }

        fn begin_drain(&self) {}

        fn drained(&self) -> RuntimeFuture<'_, ()> {
            Box::pin(std::future::pending())
        }

        fn cancel_survivors(&self) {
            self.cancelled.store(true, Ordering::SeqCst);
        }
    }

    let listener = Arc::new(StuckListener {
        cancelled: AtomicBool::new(false),
    });
    bounded!(time::timeout(
        Duration::from_millis(50),
        drain(listener.clone(), Duration::from_millis(5)),
    ))
    .unwrap();
    assert!(listener.cancelled.load(Ordering::SeqCst));
}

#[tokio::test]
async fn hostname_resolution_preserves_first_ordered_address() {
    let first: SocketAddr = "[::1]:24050".parse().unwrap();
    let second = "127.0.0.1:24050".parse().unwrap();
    let target = ListenTarget::new("localhost", 24050);
    assert_eq!(
        bounded!(resolve_first(&Resolver(vec![first, second]), &target)).unwrap(),
        first
    );
    assert_eq!(target.host, "localhost");
}

#[tokio::test]
async fn failed_rebind_retains_old_then_retry_binds_before_drain() {
    let binder = Arc::new(Binder {
        calls: AtomicUsize::new(0),
        fail_call: AtomicUsize::new(2),
        handles: Mutex::new(Vec::new()),
    });
    let (runtime, state) = ListenerRuntime::with_policy(
        Arc::new(PortResolver),
        binder.clone(),
        vec![Duration::from_millis(10)].into(),
        Duration::from_millis(1),
    );
    let (tx, rx) = watch::channel(ListenTarget::new("one.test", 24050));
    let stop = CancellationToken::new();
    let task = tokio::spawn(runtime.run(rx, stop.clone()));
    tokio::task::yield_now().await;
    assert_eq!(
        state.borrow().effective.as_ref().unwrap().target.host,
        "one.test"
    );
    tx.send(ListenTarget::new("two.test", 24051)).unwrap();
    tokio::task::yield_now().await;
    assert_eq!(
        state.borrow().effective.as_ref().unwrap().target.host,
        "one.test"
    );
    assert!(state.borrow().last_error.is_some());
    assert!(
        !bounded!(binder.handles.lock())[0]
            .began
            .load(Ordering::SeqCst)
    );
    bounded!(time::sleep(Duration::from_millis(15)));
    tokio::task::yield_now().await;
    assert_eq!(
        state.borrow().effective.as_ref().unwrap().target.host,
        "two.test"
    );
    assert!(
        bounded!(binder.handles.lock())[0]
            .began
            .load(Ordering::SeqCst)
    );
    stop.cancel();
    bounded!(task).unwrap();
}

#[tokio::test]
async fn hostname_change_resolving_to_active_address_reuses_listener() {
    let address = "127.0.0.1:24050".parse().unwrap();
    let binder = Arc::new(Binder {
        calls: AtomicUsize::new(0),
        fail_call: AtomicUsize::new(usize::MAX),
        handles: Mutex::new(Vec::new()),
    });
    let (runtime, mut state) = ListenerRuntime::with_policy(
        Arc::new(Resolver(vec![address])),
        binder.clone(),
        vec![Duration::from_millis(1)].into(),
        Duration::from_millis(1),
    );
    let (tx, rx) = watch::channel(ListenTarget::new("first.test", 24050));
    let stop = CancellationToken::new();
    let task = tokio::spawn(runtime.run(rx, stop.clone()));
    bounded!(wait_effective(&mut state, "first.test"));

    tx.send(ListenTarget::new("second.test", 24050)).unwrap();
    assert_eq!(bounded!(wait_effective(&mut state, "second.test")), address);
    bounded!(time::sleep(Duration::from_millis(5)));

    let current = state.borrow().clone();
    assert_eq!(
        current.desired,
        Some(ListenTarget::new("second.test", 24050))
    );
    assert_eq!(
        current.effective.as_ref().unwrap().target,
        ListenTarget::new("second.test", 24050),
    );
    assert_eq!(current.effective.as_ref().unwrap().address, address);
    assert!(current.last_error.is_none());
    assert_eq!(binder.calls.load(Ordering::SeqCst), 1);
    assert_eq!(bounded!(binder.handles.lock()).len(), 1);

    stop.cancel();
    bounded!(task).unwrap();
}

#[tokio::test]
async fn immediate_shutdown_awaits_the_obsolete_listener_drain() {
    let binder = Arc::new(RebindBinder {
        calls: AtomicUsize::new(0),
        handles: Mutex::new(Vec::new()),
    });
    let (runtime, mut state) = ListenerRuntime::with_policy(
        Arc::new(PortResolver),
        binder.clone(),
        vec![Duration::from_millis(1)].into(),
        Duration::from_millis(5),
    );
    let (tx, rx) = watch::channel(ListenTarget::new("old.test", 24050));
    let stop = CancellationToken::new();
    let task = tokio::spawn(runtime.run(rx, stop.clone()));
    bounded!(wait_effective(&mut state, "old.test"));
    tx.send(ListenTarget::new("new.test", 24051)).unwrap();
    bounded!(wait_effective(&mut state, "new.test"));
    stop.cancel();
    bounded!(time::timeout(Duration::from_millis(50), task))
        .unwrap()
        .unwrap();

    let handles = bounded!(binder.handles.lock());
    assert_eq!(handles.len(), 2);
    assert!(handles[0].began.load(Ordering::SeqCst));
    assert!(handles[0].cancelled.load(Ordering::SeqCst));
    assert!(handles[1].began.load(Ordering::SeqCst));
    assert!(!handles[1].cancelled.load(Ordering::SeqCst));
}

#[tokio::test]
async fn config_change_cancels_and_discards_obsolete_bind_attempt() {
    let address = "127.0.0.1:24050".parse().unwrap();
    let resolver = Arc::new(RacingResolver {
        address,
        started: Notify::new(),
        cancelled: AtomicBool::new(false),
    });
    let binder = Arc::new(Binder {
        calls: AtomicUsize::new(0),
        fail_call: AtomicUsize::new(usize::MAX),
        handles: Mutex::new(Vec::new()),
    });
    let (runtime, mut state) = ListenerRuntime::with_policy(
        resolver.clone(),
        binder,
        vec![Duration::from_millis(1)].into(),
        Duration::from_millis(1),
    );
    let (tx, rx) = watch::channel(ListenTarget::new("slow.test", 24050));
    let stop = CancellationToken::new();
    let task = tokio::spawn(runtime.run(rx, stop.clone()));
    bounded!(resolver.started.notified());
    tx.send(ListenTarget::new("fast.test", 24050)).unwrap();
    loop {
        if state
            .borrow()
            .effective
            .as_ref()
            .is_some_and(|value| value.target.host == "fast.test")
        {
            break;
        }
        bounded!(state.changed()).unwrap();
    }
    assert!(resolver.cancelled.load(Ordering::SeqCst));
    stop.cancel();
    bounded!(task).unwrap();
}

#[tokio::test]
async fn shutdown_cancels_in_flight_resolution_without_waiting_for_it() {
    let resolver = Arc::new(RacingResolver {
        address: "127.0.0.1:24050".parse().unwrap(),
        started: Notify::new(),
        cancelled: AtomicBool::new(false),
    });
    let binder = Arc::new(Binder {
        calls: AtomicUsize::new(0),
        fail_call: AtomicUsize::new(usize::MAX),
        handles: Mutex::new(Vec::new()),
    });
    let (runtime, _) = ListenerRuntime::with_policy(
        resolver.clone(),
        binder,
        vec![Duration::from_millis(1)].into(),
        Duration::from_millis(1),
    );
    let (_tx, rx) = watch::channel(ListenTarget::new("slow.test", 24050));
    let stop = CancellationToken::new();
    let task = tokio::spawn(runtime.run(rx, stop.clone()));
    bounded!(resolver.started.notified());
    stop.cancel();
    bounded!(time::timeout(Duration::from_millis(50), task))
        .unwrap()
        .unwrap();
    assert!(resolver.cancelled.load(Ordering::SeqCst));
}

#[tokio::test]
async fn drain_deadline_cancels_survivors() {
    let handle = Arc::new(Handle {
        address: "127.0.0.1:1".parse().unwrap(),
        began: AtomicBool::new(false),
        cancelled: AtomicBool::new(false),
        hold: true,
        released: CancellationToken::new(),
    });
    let copy = handle.clone();
    let task = tokio::spawn(drain(handle, Duration::from_millis(5)));
    tokio::task::yield_now().await;
    assert!(copy.began.load(Ordering::SeqCst));
    assert!(!copy.cancelled.load(Ordering::SeqCst));
    bounded!(time::sleep(Duration::from_millis(10)));
    bounded!(task).unwrap();
    assert!(copy.cancelled.load(Ordering::SeqCst));
}

#[tokio::test]
async fn direct_listener_matches_router_response_framing() {
    use axum::{
        body::Body,
        http::{StatusCode, header},
        response::Response,
    };

    struct RedirectingDelegate;
    impl RouteDelegate for RedirectingDelegate {
        fn registered_http<'a>(
            &'a self,
            _: &'a axum::extract::Request,
        ) -> Option<ProviderFuture<'a, Response>> {
            Some(Box::pin(async {
                Response::builder()
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"ok":true}"#))
                    .unwrap()
            }))
        }
        fn handle(
            &self,
            endpoint: Endpoint,
            _: axum::extract::Request,
            _: bytes::Bytes,
        ) -> ProviderFuture<'_, Response> {
            Box::pin(async move {
                assert_eq!(endpoint, Endpoint::ToolHost);
                Response::builder()
                    .status(StatusCode::FOUND)
                    .header(header::LOCATION, "/tools/example/")
                    .body(Body::empty())
                    .unwrap()
            })
        }
    }

    // The Router still runs axum's top-level RouteFuture, as the listener did
    // before switching to the direct handler service.
    let providers = RouteProviders {
        authorization: Arc::new(AuthorizationPolicy::new("127.0.0.1,localhost", "localhost")),
        delegate: Arc::new(RedirectingDelegate),
    };
    let addr = "127.0.0.1:0".parse().unwrap();
    let oracle = bounded!(TcpListener::bind(addr)).unwrap();
    let oracle_addr = oracle.local_addr().unwrap();
    let stop = CancellationToken::new();
    let oracle_task = tokio::spawn({
        let stopped = stop.clone();
        let service =
            routes::router(providers.clone()).into_make_service_with_connect_info::<SocketAddr>();
        async move {
            axum::serve(oracle, service)
                .with_graceful_shutdown(stopped.cancelled_owned())
                .await
                .unwrap();
        }
    });
    let binder = TokioBinder(AxumListenerFactory::new(providers));
    let listener = bounded!(binder.bind(&ListenTarget::new("localhost", 0), addr)).unwrap();

    fn framing(bytes: &[u8]) -> (Vec<&str>, &str) {
        let (headers, body) = std::str::from_utf8(bytes)
            .unwrap()
            .split_once("\r\n\r\n")
            .unwrap();
        (
            headers
                .split("\r\n")
                .filter(|line| !line.starts_with("date:"))
                .collect(),
            body,
        )
    }
    for path in ["/tools/example", "/json/v2", "/api/missing"] {
        for method in ["GET", "HEAD"] {
            let direct = bounded!(http_request(listener.address(), method, path)).unwrap();
            let oracle = bounded!(http_request(oracle_addr, method, path)).unwrap();
            let (headers, body) = framing(&direct);
            assert_eq!(framing(&oracle), (headers.clone(), body), "{method} {path}");
            if method == "HEAD" {
                assert!(body.is_empty(), "{path}");
                if path == "/tools/example" {
                    assert_eq!(headers[0], "HTTP/1.1 302 Found");
                    assert!(headers.contains(&"content-length: 0"));
                }
            } else if path == "/json/v2" {
                assert_eq!(body, r#"{"ok":true}"#);
            }
        }
    }

    listener.begin_drain();
    stop.cancel();
    bounded!(listener.drained());
    bounded!(oracle_task).unwrap();
}

/// ADR 0028: a restart duplicates the live listener before shutdown, a
/// client connecting while no image accepts is queued rather than refused,
/// and the next image's bind claims the same socket and serves it.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn restart_handoff_serves_connections_queued_while_no_image_accepts() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let binder = TokioBinder(AxumListenerFactory::new(production_providers(Arc::new(
        ProductionState,
    ))));
    let target = ListenTarget::new("localhost", 0);
    let first = bounded!(binder.bind(&target, "127.0.0.1:0".parse().unwrap())).unwrap();
    let address = first.address();
    let handed = handoff::capture()
        .into_iter()
        .find(|(captured, _)| *captured == address)
        .map(|(_, fd)| fd)
        .expect("the live listener is captured");
    first.begin_drain();
    bounded!(first.drained());
    first.cancel_survivors();
    drop(first);
    assert!(
        handoff::capture()
            .iter()
            .all(|(captured, _)| *captured != address),
        "a closed listener is no longer captured"
    );
    let mut client = bounded!(TcpStream::connect(address)).unwrap();
    bounded!(
        client.write_all(b"GET /json HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
    )
    .unwrap();
    handoff::install_inherited(vec![(address, std::net::TcpListener::from(handed))]);
    let next = bounded!(binder.bind(&target, address)).unwrap();
    assert_eq!(next.address(), address);
    let mut response = Vec::new();
    bounded!(client.read_to_end(&mut response)).unwrap();
    let response = String::from_utf8(response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
    assert!(
        handoff::discard_unclaimed()
            .iter()
            .all(|unclaimed| *unclaimed != address)
    );
    next.begin_drain();
    next.cancel_survivors();
}

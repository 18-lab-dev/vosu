
    #[tokio::test]
    async fn bridge_sends_exactly_one_close_for_cleanup_peer_close_and_refused_session() {
        use axum::{Router, extract::ws::WebSocketUpgrade, routing::get};
        use tokio::io::AsyncWriteExt as _;

        for (namespace, peer_close) in [
            (COMMANDS_NAMESPACE, false),
            (COMMANDS_NAMESPACE, true),
            (u64::MAX, false),
        ] {
            let (_, events) = tokio::sync::watch::channel(0);
            let hub = WebSocketHub::new(websocket::Schema::V1, Arc::new(NoState { events }));
            let (admitted, mut client_state) = tokio::sync::mpsc::channel(1);
            let router = Router::new().route(
                "/",
                get({
                    let hub = hub.clone();
                    move |upgrade: WebSocketUpgrade| {
                        let feed = hub.surface_feed(true);
                        let admitted = admitted.clone();
                        async move {
                            upgrade.on_upgrade(move |socket| async move {
                                admitted.send(Arc::clone(&feed.state)).await.unwrap();
                                bridge_socket(
                                    socket,
                                    feed,
                                    Arc::new(TestOverlay::default()),
                                    namespace,
                                    (None, false, Default::default(), None),
                                )
                                .await;
                            })
                        }
                    }
                }),
            );
            let listener = bounded!(tokio::net::TcpListener::bind(("127.0.0.1", 0))).unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
            let mut client = bounded!(tokio::net::TcpStream::connect(address)).unwrap();
            bounded!(client.write_all(
                b"GET / HTTP/1.1\r\n\
Host: localhost\r\n\
Connection: Upgrade\r\n\
Upgrade: websocket\r\n\
Sec-WebSocket-Version: 13\r\n\
Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
            ))
            .unwrap();
            let control = bounded!(client_state.recv()).unwrap();
            if peer_close {
                // Normal Close with a masked 1000 status.
                bounded!(client.write_all(&[0x88, 0x82, 0x12, 0x34, 0x56, 0x78, 0x11, 0xdc]))
                    .unwrap();
            } else if namespace == COMMANDS_NAMESPACE {
                control.close();
            }
            // The overflowing namespace instead refuses the command session
            // inside the already-upgraded bridge.
            let mut response = Vec::new();
            bounded!(client.read_to_end(&mut response)).unwrap();
            assert!(response.starts_with(b"HTTP/1.1 101"));
            let header_end = response
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .unwrap()
                + 4;
            assert_eq!(&response[header_end..], &[0x88, 2, 0x03, 0xe8]);
            assert_eq!(hub.client_count(), 0);
            server.abort();
        }
    }

    #[tokio::test]
    async fn forced_listener_drain_drops_idle_production_bridge_children() {
        use crate::server::runtime::{
            AxumListenerFactory, ListenTarget, ListenerBinder, TokioBinder,
        };
        use tokio::io::AsyncWriteExt as _;

        let (_, events) = tokio::sync::watch::channel(0);
        let state = Arc::new(NoState { events });
        let v1 = WebSocketHub::new(websocket::Schema::V1, state.clone());
        let sc = WebSocketHub::new(websocket::Schema::StreamCompanion, state.clone());
        let v2 = WebSocketHub::new(websocket::Schema::V2, state.clone());
        let precise = WebSocketHub::new(websocket::Schema::V2Precise, state.clone());
        let commands = WebSocketHub::new(websocket::Schema::V1, state.clone());
        let unused = Arc::new(UnusedServices);
        let delegate = Arc::new(ProductionRouteDelegate::new(
            ProductionServices::with_native_report_probe(
                Arc::new(TestOverlay::default()),
                unused.clone(),
                unused.clone(),
                unused,
                WebSocketEndpoints {
                    v1,
                    sc,
                    v2,
                    precise,
                    commands: commands.clone(),
                },
            ),
        ));
        let providers = crate::server::routes::RouteProviders {
            authorization: Arc::new(AllowAll),
            delegate,
        };
        let binder = TokioBinder(AxumListenerFactory::new(providers));
        let listener = bounded!(binder
            .bind(
                &ListenTarget::new("127.0.0.1", 0),
                "127.0.0.1:0".parse().unwrap(),
            ))
            .unwrap();

        let mut client = bounded!(tokio::net::TcpStream::connect(listener.address()))
            .unwrap();
        bounded!(client
            .write_all(
                b"GET /websocket/commands?l=counter HTTP/1.1\r\n\
Host: localhost\r\n\
Connection: Upgrade\r\n\
Upgrade: websocket\r\n\
Sec-WebSocket-Version: 13\r\n\
Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
            ))
            .unwrap();
        let mut response = Vec::new();
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while !response.windows(4).any(|window| window == b"\r\n\r\n") {
                let mut chunk = [0_u8; 512];
                let read = client.read(&mut chunk).await.unwrap();
                assert_ne!(read, 0);
                response.extend_from_slice(&chunk[..read]);
            }
        })
        .await
        .expect("WebSocket upgrade must complete");
        assert!(response.starts_with(b"HTTP/1.1 101"));
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while commands.client_count() == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();

        listener.begin_drain();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(5), listener.drained())
                .await
                .is_err()
        );
        listener.cancel_survivors();
        tokio::time::timeout(std::time::Duration::from_secs(1), listener.drained())
            .await
            .expect("forced drain must release callback and tracked transport");
        let mut byte = [0_u8; 1];
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(1), client.read(&mut byte))
                .await
                .expect("client must observe shutdown")
                .unwrap(),
            0,
        );
        assert_eq!(commands.client_count(), 0);
    }



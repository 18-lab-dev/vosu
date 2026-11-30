    #[tokio::test]
    async fn update_outcomes_are_terminal_status_200_envelopes() {
        let cases = [
            (Ok(UpdateRouteResult::Latest), json!({ "status": "latest" })),
            (
                Ok(UpdateRouteResult::NoFiles),
                json!({ "status": "noFiles" }),
            ),
            (
                Ok(UpdateRouteResult::MajorAvailable {
                    version: "2.0.0".into(),
                    release_url: "https://example.com/releases/v2.0.0".into(),
                }),
                json!({
                    "status": "majorAvailable",
                    "version": "2.0.0",
                    "releaseUrl": "https://example.com/releases/v2.0.0",
                }),
            ),
            (
                Err("update already in progress".into()),
                json!({ "error": "update already in progress" }),
            ),
        ];
        for (result, expected) in cases {
            let response = update_response(result, None);
            assert_eq!(response.status(), StatusCode::OK);
            let body = bounded!(axum::body::to_bytes(response.into_body(), usize::MAX))
                .unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), expected);
        }
    }

    #[tokio::test]
    async fn updated_handoff_waits_for_terminal_body_poll() {
        let fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed = Arc::clone(&fired);
        let trigger = DeferredUpdateTrigger::new(move || {
            observed.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let mut body =
            DeferredUpdateBody::new(json_bytes(json!({ "status": "updated" })), trigger, None);

        assert!(!fired.load(std::sync::atomic::Ordering::SeqCst));
        let payload = bounded!(body.next()).unwrap().unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&payload).unwrap(),
            json!({ "status": "updated" })
        );
        assert!(!fired.load(std::sync::atomic::Ordering::SeqCst));
        assert!(bounded!(body.next()).is_none());
        assert!(fired.load(std::sync::atomic::Ordering::SeqCst));

        let disconnected = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed = Arc::clone(&disconnected);
        let body = DeferredUpdateBody::new(
            Bytes::from_static(b"payload"),
            DeferredUpdateTrigger::new(move || {
                observed.store(true, std::sync::atomic::Ordering::SeqCst);
            }),
            None,
        );
        drop(body);
        assert!(disconnected.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn production_update_flush_precedes_websocket_shutdown_and_listener_drain() {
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
        let update_started = CancellationToken::new();
        let updater = Arc::new(UpdatedServices(update_started.clone()));
        let delegate = Arc::new(ProductionRouteDelegate::new(
            ProductionServices::with_native_report_probe(
                Arc::new(TestOverlay::default()),
                unused.clone(),
                unused.clone(),
                updater,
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
        while !response.windows(4).any(|window| window == b"\r\n\r\n") {
            let mut chunk = [0_u8; 512];
            let read =
                tokio::time::timeout(std::time::Duration::from_secs(1), client.read(&mut chunk))
                    .await
                    .unwrap()
                    .unwrap();
            assert_ne!(read, 0);
            response.extend_from_slice(&chunk[..read]);
        }
        assert!(response.starts_with(b"HTTP/1.1 101"));
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while commands.client_count() == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();

        // Bound the peer's buffers rather than flooding the OS defaults with
        // megabytes of tiny control frames. Windows takes several seconds to
        // drain the old 50,000-ping fixture even when this test runs alone.
        let closing_socket = tokio::net::TcpSocket::new_v4().unwrap();
        closing_socket.set_recv_buffer_size(4096).unwrap();
        closing_socket.set_send_buffer_size(4096).unwrap();
        let mut closing_client = bounded!(closing_socket.connect(listener.address())).unwrap();
        closing_client.set_nodelay(true).unwrap();
        bounded!(closing_client
            .write_all(
                b"GET /websocket/commands?l=counter HTTP/1.1\r\n\
Host: localhost\r\n\
Connection: Upgrade\r\n\
Upgrade: websocket\r\n\
Sec-WebSocket-Version: 13\r\n\
Sec-WebSocket-Key: MDEyMzQ1Njc4OWFiY2RlZg==\r\n\r\n",
            ))
            .unwrap();
        let mut closing_response = Vec::new();
        while !closing_response
            .windows(4)
            .any(|window| window == b"\r\n\r\n")
        {
            let mut chunk = [0_u8; 512];
            let read = bounded!(closing_client.read(&mut chunk)).unwrap();
            assert_ne!(read, 0);
            closing_response.extend_from_slice(&chunk[..read]);
        }
        assert!(closing_response.starts_with(b"HTTP/1.1 101"));
        let mask = [1_u8, 2, 3, 4];
        let mut pings = Vec::with_capacity(131 * 64);
        for _ in 0..64 {
            pings.extend_from_slice(&[0x89, 0xfd]);
            pings.extend_from_slice(&mask);
            for index in 0..125 {
                pings.push(mask[index % mask.len()]);
            }
        }
        // Do not read pongs until the full-duplex connection actually stalls.
        // Stop at its measured fill point, not an OS-dependent guessed volume.
        let (filled_bytes, offset) = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            async {
                let mut filled_bytes = 0;
                let mut offset = 0;
                loop {
                    assert!(
                        filled_bytes < 131 * 50_000,
                        "peer must become backpressured before the traffic safety cap"
                    );
                    match closing_client.try_write(&pings[offset..]) {
                        Ok(0) => panic!("peer closed while filling its buffers"),
                        Ok(written) => {
                            filled_bytes += written;
                            offset = (offset + written) % pings.len();
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            if tokio::time::timeout(
                                std::time::Duration::from_millis(25),
                                closing_client.writable(),
                            )
                            .await
                            .is_err()
                            {
                                break (filled_bytes, offset);
                            }
                        }
                        Err(error) => panic!("filling peer buffers: {error}"),
                    }
                }
            },
        )
        .await
        .expect("peer buffers must fill within the bounded observation window");
        assert!(filled_bytes > 0, "backpressure must follow real traffic");
        eprintln!("peer write backpressured after {filled_bytes} ping bytes");
        // Finish any partially written batch before appending the close frame.
        let mut backpressure = if offset == 0 {
            Vec::new()
        } else {
            pings[offset..].to_vec()
        };
        backpressure.extend_from_slice(&[0x88, 0x82]);
        backpressure.extend_from_slice(&mask);
        backpressure.extend_from_slice(&[0x03 ^ mask[0], 0xe8 ^ mask[1]]);
        let (mut closing_read, mut closing_write) = closing_client.into_split();
        let websocket_bytes = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let writer = async {
                closing_write.write_all(&backpressure).await.unwrap();
            };
            let reader = async {
                let mut websocket_bytes = Vec::new();
                while !websocket_bytes.contains(&0x88) {
                    let mut chunk = [0_u8; 16 * 1024];
                    let read = closing_read.read(&mut chunk).await.unwrap();
                    assert_ne!(read, 0, "peer close reply must be flushed before EOF");
                    websocket_bytes.extend_from_slice(&chunk[..read]);
                }
                websocket_bytes
            };
            let ((), websocket_bytes) = bounded!(async { tokio::join!(writer, reader) });
            websocket_bytes
        })
        .await
        .expect("backpressured peer close handshake must complete");
        assert!(websocket_bytes.contains(&0x88));
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while commands.client_count() != 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let owner_listener = Arc::clone(&listener);
        let owner_commands = commands.clone();
        let update_owner = tokio::spawn(async move {
            bounded!(update_started.cancelled());
            owner_listener.begin_drain();
            bounded!(owner_commands.close_all(1001));
            owner_commands.shutdown();
        });
        let mut update_client = bounded!(tokio::net::TcpStream::connect(listener.address()))
            .unwrap();
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            update_client.write_all(
                b"POST /api/runUpdates HTTP/1.1\r\n\
Host: localhost\r\n\
Origin: http://localhost\r\n\
Content-Length: 0\r\n\
Connection: close\r\n\r\n",
            ),
        )
        .await
        .expect("update request write must complete")
        .unwrap();
        let mut update_response = Vec::new();
        let mut premature_websocket_close = [0_u8; 16];
        let update_read = update_client.read_to_end(&mut update_response);
        tokio::pin!(update_read);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::select! {
                biased;
                result = &mut update_read => result.unwrap(),
                result = client.read(&mut premature_websocket_close) => {
                    panic!(
                        "WebSocket shutdown became observable before terminal update response: {result:?}"
                    );
                }
            }
        })
        .await
        .expect("graceful shutdown must flush the terminal update response first");
        let body_offset = update_response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .map(|position| position + 4)
            .expect("update response headers");
        assert!(update_response.starts_with(b"HTTP/1.1 200"));
        assert_eq!(&update_response[body_offset..], br#"{"status":"updated"}"#);

        tokio::time::timeout(std::time::Duration::from_secs(1), update_owner)
            .await
            .expect("update trigger must reach the production-equivalent owner")
            .unwrap();
        let mut close_frame = [0_u8; 16];
        let close_len = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            client.read(&mut close_frame),
        )
        .await
        .expect("WebSocket close must follow the update response")
        .unwrap();
        assert!(close_len >= 4);
        assert_eq!(close_frame[0] & 0x0f, 0x08);
        assert_eq!(&close_frame[2..4], &1001_u16.to_be_bytes());

        tokio::time::timeout(std::time::Duration::from_secs(1), listener.drained())
            .await
            .expect("listener must drain after response and WebSocket close");
        assert_eq!(commands.client_count(), 0);
    }


    #[tokio::test]
    async fn run_updates_forwards_consent_field_and_refuses_major_release_without_it() {
        struct ConsentCapturingUpdater;
        impl UpdaterHandoff for ConsentCapturingUpdater {
            fn run_update(
                &self,
                major_consent: bool,
            ) -> ProviderFuture<'_, Result<UpdateRouteResult, String>> {
                Box::pin(async move {
                    if major_consent {
                        Ok(UpdateRouteResult::Latest)
                    } else {
                        Ok(UpdateRouteResult::MajorAvailable {
                            version: "2.0.0".into(),
                            release_url: "https://example.com/releases/v2.0.0".into(),
                        })
                    }
                })
            }
        }

        let (_, events) = tokio::sync::watch::channel(0);
        let state = Arc::new(NoState { events });
        let unused = Arc::new(UnusedServices);
        let updater = Arc::new(ConsentCapturingUpdater);
        let delegate = ProductionRouteDelegate::new(ProductionServices::with_native_report_probe(
            Arc::new(TestOverlay::default()),
            unused.clone(),
            unused.clone(),
            updater,
            WebSocketEndpoints {
                v1: WebSocketHub::new(websocket::Schema::V1, state.clone()),
                sc: WebSocketHub::new(websocket::Schema::StreamCompanion, state.clone()),
                v2: WebSocketHub::new(websocket::Schema::V2, state.clone()),
                precise: WebSocketHub::new(websocket::Schema::V2Precise, state.clone()),
                commands: WebSocketHub::new(websocket::Schema::V1, state.clone()),
            },
        ));

        for (body, expected_status) in [
            (Bytes::new(), "majorAvailable"),
            (Bytes::from_static(br#"{"consent":false}"#), "majorAvailable"),
            (Bytes::from_static(br#"{"consent":true}"#), "latest"),
        ] {
            let response = bounded!(delegate
                .dispatch(
                    Endpoint::RunUpdates,
                    Request::builder()
                        .uri("/api/runUpdates")
                        .body(Body::empty())
                        .unwrap(),
                    body,
                ));
            assert_eq!(response.status(), StatusCode::OK);
            let payload: Value = serde_json::from_slice(
                &bounded!(axum::body::to_bytes(response.into_body(), 16384))
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(payload["status"], expected_status);
        }
    }

    #[tokio::test]
    async fn updater_check_clear_quarantine_and_migration_dismiss_return_no_store_json() {
        struct MockUpdater;
        impl UpdaterHandoff for MockUpdater {
            fn run_update(&self, _: bool) -> ProviderFuture<'_, Result<UpdateRouteResult, String>> {
                Box::pin(async { Ok(UpdateRouteResult::Latest) })
            }
            fn check_update(&self) -> ProviderFuture<'_, Result<UpdateCheckRouteResult, String>> {
                Box::pin(async {
                    Ok(UpdateCheckRouteResult::Available {
                        version: "2.0.0-alpha.3".into(),
                    })
                })
            }
            fn clear_quarantine(&self) -> ProviderFuture<'_, Result<(), String>> {
                Box::pin(async { Ok(()) })
            }
        }

        let (_, events) = tokio::sync::watch::channel(0);
        let state = Arc::new(NoState { events });
        let unused = Arc::new(UnusedServices);
        let delegate = ProductionRouteDelegate::new(ProductionServices::with_native_report_probe(
            Arc::new(TestOverlay::default()),
            unused.clone(),
            unused.clone(),
            Arc::new(MockUpdater),
            WebSocketEndpoints {
                v1: WebSocketHub::new(websocket::Schema::V1, state.clone()),
                sc: WebSocketHub::new(websocket::Schema::StreamCompanion, state.clone()),
                v2: WebSocketHub::new(websocket::Schema::V2, state.clone()),
                precise: WebSocketHub::new(websocket::Schema::V2Precise, state.clone()),
                commands: WebSocketHub::new(websocket::Schema::V1, state.clone()),
            },
        ));

        let check = bounded!(delegate.dispatch(
            Endpoint::UpdaterCheck,
            Request::builder().uri("/api/updater/check").body(Body::empty()).unwrap(),
            Bytes::new(),
        ));
        assert_eq!(check.status(), StatusCode::OK);
        assert_eq!(check.headers()[header::CACHE_CONTROL], "no-store");
        let check_body: Value = serde_json::from_slice(
            &bounded!(axum::body::to_bytes(check.into_body(), 16384)).unwrap(),
        )
        .unwrap();
        assert_eq!(
            check_body,
            json!({
                "status": "available",
                "update": {
                    "version": "2.0.0-alpha.3",
                    "major": false,
                    "release_url": null,
                }
            })
        );

        let managed = update_check_response(Ok(UpdateCheckRouteResult::ManagedExternally));
        assert_eq!(managed.headers()[header::CACHE_CONTROL], "no-store");
        let managed_body: Value = serde_json::from_slice(
            &bounded!(axum::body::to_bytes(managed.into_body(), 16384)).unwrap(),
        )
        .unwrap();
        assert_eq!(
            managed_body,
            json!({
                "status": "managedExternally",
                "message": "Updates are managed externally.",
            })
        );

        for (endpoint, uri) in [
            (Endpoint::UpdaterClearQuarantine, "/api/updater/clear-quarantine"),
            (Endpoint::MigrationDismiss, "/api/migration/dismiss"),
        ] {
            let response = bounded!(delegate.dispatch(
                endpoint,
                Request::builder().uri(uri).body(Body::empty()).unwrap(),
                Bytes::new(),
            ));
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            let body: Value = serde_json::from_slice(
                &bounded!(axum::body::to_bytes(response.into_body(), 16384)).unwrap(),
            )
            .unwrap();
            assert_eq!(body, json!({ "ok": true }));
        }
    }

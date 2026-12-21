use super::*;
use futures_util::{SinkExt, StreamExt};
use std::time::Duration;
use vosu_proptest::bounded;

#[tokio::test]
async fn api_v1_http_and_session_events_use_real_transport() {
    bounded!(async {
        let root = tempfile::tempdir().unwrap();
        let config = Arc::new(
            crate::config::ConfigStore::initialize(root.path().join("vosu.toml"))
                .await
                .unwrap(),
        );
        let logger = crate::logging::Logger::new(
            root.path(),
            crate::logging::LoggerOptions::default(),
            Arc::new(crate::logging::StdoutConsole),
        )
        .unwrap();
        let settings = Arc::new(crate::plugin::settings::PluginSettingsStore::open(
            root.path(),
        ));
        let host = crate::plugin::PluginHost::new(
            logger.clone(),
            Arc::new(crate::plugin::settings::PluginSettingsService::new(
                settings,
            )),
            tokio::runtime::Handle::current(),
        );
        let source = host.api_state_source();
        let hub = ApiV1SubscriptionHub::new(source.clone(), Duration::ZERO);
        let api = ApiV1Router::new(source, hub.clone());
        let router =
            axum::Router::new()
                .fallback(
                    |axum::extract::State(api): axum::extract::State<ApiV1Router>,
                     request: Request| async move { api.handle(request).await },
                )
                .with_state(api)
                .layer(axum::Extension(Arc::new(UpgradeCallbackTracker::new())));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let stop = tokio_util::sync::CancellationToken::new();
        let stopped = stop.clone();
        let server = tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(stopped.cancelled_owned())
                .await
                .unwrap();
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let base = format!("http://{address}/api/v1");
        let response = client.get(format!("{base}/sessions")).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            response.json::<serde_json::Value>().await.unwrap(),
            serde_json::json!({"sessions": []})
        );
        for path in ["sessions?unknown=1", "sessions/active?pointer=/focused"] {
            let response = client.get(format!("{base}/{path}")).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
            assert_eq!(
                response.json::<serde_json::Value>().await.unwrap()["error"]["code"],
                "invalid_request"
            );
        }
        for method in [Method::POST, Method::HEAD, Method::DELETE] {
            let response = client
                .request(method.clone(), format!("{base}/sessions"))
                .send()
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                StatusCode::METHOD_NOT_ALLOWED,
                "{method}"
            );
            assert_eq!(response.headers()[header::ALLOW], "GET");
            if method != Method::HEAD {
                assert_eq!(
                    response.json::<serde_json::Value>().await.unwrap()["error"]["code"],
                    "method_not_allowed"
                );
            }
        }
        let response = client
            .get(format!("{base}/sessions/active/state?pointer=bad"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response.json::<serde_json::Value>().await.unwrap()["error"]["code"],
            "invalid_pointer"
        );
        let response = client
            .get(format!("{base}/sessions/active"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.json::<serde_json::Value>().await.unwrap()["error"]["code"],
            "unknown_session"
        );
        let active = tokio_tungstenite::connect_async(format!(
            "ws://{address}/api/v1/sessions/active/subscribe"
        ))
        .await
        .unwrap_err();
        let tokio_tungstenite::tungstenite::Error::Http(response) = active else {
            panic!("expected HTTP rejection");
        };
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let (mut socket, _) =
            tokio_tungstenite::connect_async(format!("ws://{address}/api/v1/sessions/subscribe"))
                .await
                .unwrap();
        use tokio_tungstenite::tungstenite::Message;
        socket.send(Message::Text("[\"\"]".into())).await.unwrap();
        let frame = socket.next().await.unwrap().unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(frame.to_text().unwrap()).unwrap(),
            serde_json::json!([0, 1, [[0, {}]]])
        );
        socket
            .send(Message::Ping(bytes::Bytes::from_static(b"api-ping")))
            .await
            .unwrap();
        assert_eq!(
            socket.next().await.unwrap().unwrap(),
            Message::Pong(bytes::Bytes::from_static(b"api-ping"))
        );
        socket.send(Message::Text("[\"\"]".into())).await.unwrap();
        let frame = loop {
            let frame = socket.next().await.unwrap().unwrap();
            // Axum's transport can also flush its automatic control Pong.
            if frame.is_pong() {
                continue;
            }
            break frame;
        };
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(frame.to_text().unwrap()).unwrap()[1],
            5
        );
        let Message::Close(Some(close)) = socket.next().await.unwrap().unwrap() else {
            panic!("expected policy close");
        };
        assert_eq!(u16::from(close.code), 1008);
        hub.shutdown();
        drop(socket);
        stop.cancel();
        server.await.unwrap();
        host.destroy_all(Duration::ZERO);
        // Establish against a source closed independently of the hub's token.
        let closed_hub = ApiV1SubscriptionHub::new(host.api_state_source(), Duration::ZERO);
        let (connection, mut frames) = closed_hub.connect_sessions();
        connection.text(b"[\"\"]");
        assert_eq!(
            frames.recv().await,
            Some(crate::server::subscription_wire::Outbound::Close { code: 1001 })
        );
        config.shutdown().await.unwrap();
        logger.shutdown().await.unwrap();
    });
}

#[tokio::test]
async fn api_v1_schema_and_actions_introspection_return_metadata_without_credentials() {
    bounded!(async {
        struct MockActionAuthority;
        impl crate::actions::ToolAuthority for MockActionAuthority {
            fn authorizes(
                &self,
                _owner: &crate::actions::JobOwner,
                _action: &crate::actions::ActionDescriptor,
            ) -> bool {
                false
            }
        }
        impl super::super::actions::ActionAuthority for MockActionAuthority {
            fn authenticate_action_session(
                &self,
                _token: &str,
            ) -> Option<crate::actions::Principal> {
                None
            }
            fn authorize_action_session(
                &self,
                _token: &str,
                _action: &str,
            ) -> Option<crate::actions::Principal> {
                None
            }
        }

        struct StaticActions(Vec<Arc<crate::actions::ActionDescriptor>>);
        impl crate::actions::ActionRegistry for StaticActions {
            fn get(&self, id: &str) -> Option<Arc<crate::actions::ActionDescriptor>> {
                self.0.iter().find(|a| a.id == id).cloned()
            }
            fn list(&self) -> Vec<Arc<crate::actions::ActionDescriptor>> {
                self.0.clone()
            }
        }

        let root = tempfile::tempdir().unwrap();
        let logger = crate::logging::Logger::new(
            root.path(),
            crate::logging::LoggerOptions::default(),
            Arc::new(crate::logging::StdoutConsole),
        )
        .unwrap();
        let settings = Arc::new(crate::plugin::settings::PluginSettingsStore::open(
            root.path(),
        ));
        let host = crate::plugin::PluginHost::new(
            logger.clone(),
            Arc::new(crate::plugin::settings::PluginSettingsService::new(
                settings,
            )),
            tokio::runtime::Handle::current(),
        );
        let args_schema_text = r#"{"type":"object","properties":{"query":{"type":"string"}}}"#;
        let result_schema_text = r#"{"type":"object","properties":{"ok":{"type":"boolean"}}}"#;
        let descriptor = Arc::new(crate::actions::ActionDescriptor {
            id: "acme.demo.search".into(),
            version: semver::Version::new(1, 2, 0),
            provider: crate::plugin::PluginInstanceId::new(9001),
            provider_id: "acme.demo".into(),
            title: "Search".into(),
            session: vosu_plugin_api::ActionSessionMode::Optional,
            cli: true,
            args_schema: Arc::new(
                vosu_plugin_api::manifest::action_schema::CompiledActionSchema::compile(
                    args_schema_text,
                )
                .unwrap(),
            ),
            result_schema: Arc::new(
                vosu_plugin_api::manifest::action_schema::CompiledActionSchema::compile(
                    result_schema_text,
                )
                .unwrap(),
            ),
            args_schema_json: Arc::new(serde_json::from_str(args_schema_text).unwrap()),
            result_schema_json: Arc::new(serde_json::from_str(result_schema_text).unwrap()),
            backend: None,
        });
        let actions_routes = super::super::actions::ActionRoutes::new(
            Arc::new(StaticActions(vec![descriptor])),
            host.invocation_executor(),
            crate::actions::JobRegistry::new(),
            Arc::new(MockActionAuthority),
        );
        let source = host.api_state_source();
        let hub = ApiV1SubscriptionHub::new(source.clone(), Duration::ZERO);
        let api = ApiV1Router::new(source, hub.clone()).with_actions(actions_routes);

        // GET /api/v1/schema lists core namespaces with their JSON schema documents.
        let req = Request::builder()
            .method(Method::GET)
            .uri("/api/v1/schema")
            .body(Body::empty())
            .unwrap();
        let resp = api.handle(req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()[header::CACHE_CONTROL], "no-store");
        let bytes = axum::body::to_bytes(resp.into_body(), 4 * 1024 * 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let namespaces = body["namespaces"].as_object().unwrap();
        for ns in crate::state::schema::CORE_NAMESPACES {
            assert!(namespaces.contains_key(ns), "missing core namespace {ns}");
            assert_eq!(namespaces[ns]["title"], ns);
        }

        // GET /api/v1/actions lists registered actions without requiring credentials.
        let req = Request::builder()
            .method(Method::GET)
            .uri("/api/v1/actions")
            .body(Body::empty())
            .unwrap();
        let resp = api.handle(req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let list = body["actions"].as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["id"], "acme.demo.search");
        assert_eq!(list[0]["session"], "optional");
        assert_eq!(list[0]["cli"], true);
        assert_eq!(
            list[0]["args_schema"],
            serde_json::from_str::<serde_json::Value>(args_schema_text).unwrap()
        );
        assert_eq!(
            list[0]["result_schema"],
            serde_json::from_str::<serde_json::Value>(result_schema_text).unwrap()
        );
        assert!(list[0].get("provider").is_none());

        // Non-GET methods and unexpected query parameters are rejected.
        for path in ["/api/v1/schema", "/api/v1/actions"] {
            let post = Request::builder()
                .method(Method::POST)
                .uri(path)
                .body(Body::empty())
                .unwrap();
            let resp = api.handle(post).await;
            assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED, "{path}");
            assert_eq!(resp.headers()[header::ALLOW], "GET");

            let query = Request::builder()
                .method(Method::GET)
                .uri(format!("{path}?foo=bar"))
                .body(Body::empty())
                .unwrap();
            assert_eq!(api.handle(query).await.status(), StatusCode::BAD_REQUEST);
        }

        hub.shutdown();
        host.destroy_all(Duration::ZERO);
        logger.shutdown().await.unwrap();
    });
}

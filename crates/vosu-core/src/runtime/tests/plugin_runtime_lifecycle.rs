use super::*;
use axum::body::to_bytes;
use vosu_plugin_api::{
    ActionResult, ActionStatus, CborValue, HostServices, Init, Message, Plugin, PluginError,
    VtableHostServices, vosu_status,
};

const ID: &str = "test.runtime";
const RESULT_SCHEMA: &str =
    r#"{"type":"object","required":["state"],"properties":{"state":{"type":"string"}}}"#;
const ARGS_SCHEMA: &str = r#"{"type":"object","additionalProperties":false}"#;

struct RuntimeFixture(VtableHostServices, &'static str);

impl Plugin for RuntimeFixture {
    fn create(host: VtableHostServices, _: Init) -> Result<Self, PluginError> {
        Ok(Self(host, "backoff"))
    }

    fn on_message(&mut self, message: Message, _: u64) -> Result<(), PluginError> {
        let Message::ActionInvoke(invocation) = message else {
            return Ok(());
        };
        self.1 = match invocation.action.as_str() {
            "test.runtime.start" => "running",
            "test.runtime.stop" => "stopped",
            "test.runtime.restart" => "starting",
            // Simulate a status that never answers while an operation is in flight.
            "test.runtime.status" if self.1 != "starting" => self.1,
            _ => return Ok(()),
        };
        let failure = if self.1 == "backoff" {
            json!({"code": "exited", "message": "Runtime exited"})
        } else {
            Value::Null
        };
        let value =
            CborValue::serialized(&json!({"state": self.1, "lastFailure": failure})).unwrap();
        let status = self.0.send(
            &Message::ActionResult(ActionResult {
                invocation: invocation.invocation,
                status: ActionStatus::Ok,
                value: Some(value),
                code: None,
                message: None,
            }),
            0,
        );
        if status != vosu_status::VOSU_OK {
            return Err(status.into());
        }
        Ok(())
    }
}

vosu_plugin_internal::export_plugin!(bundled RuntimeFixture);

#[tokio::test]
async fn listing_and_controls_follow_the_live_runtime_not_the_loaded_plugin() {
    let root = tempfile::tempdir().unwrap();
    let logger = crate::logging::Logger::new(
        root.path(),
        crate::logging::LoggerOptions::default(),
        Arc::new(crate::logging::StdoutConsole),
    )
    .unwrap();
    let host = PluginHost::new(
        logger,
        Arc::new(crate::plugin::settings::PluginSettingsService::new(
            Arc::new(crate::plugin::settings::PluginSettingsStore::open(
                root.path(),
            )),
        )),
        tokio::runtime::Handle::current(),
    );
    let fixture = crate::plugin::load_bundled(
        &semver::Version::parse("2.0.0-alpha.2").unwrap(),
        &crate::plugin::ValidationSnapshot::default(),
        &[crate::plugin::BundledPlugin {
            manifest: include_str!("plugin_runtime_lifecycle.toml"),
            settings_schema: None,
            namespace_schemas: &[],
            action_schemas: &[("args.json", ARGS_SCHEMA), ("status.json", RESULT_SCHEMA)],
            vtable: vosu_plugin_vtable,
        }],
    )
    .unwrap();
    let mut roster = Roster::default();
    let instance = PluginInstanceId::new(0);
    let plugin = &fixture[0];
    host.create_instance(instance, plugin, root.path().join("data"), None)
        .unwrap();
    roster.loaded(instance, Trust::Bundled, None, plugin, Ok(()));
    let management = Arc::new(PluginManagement::new(
        Arc::clone(&host),
        Arc::new(ApprovalStore::open(root.path())),
        roster,
    ));
    let send = async |method: Method, suffix: &str| {
        let response = tokio::time::timeout(
            Duration::from_secs(3),
            Arc::clone(&management).handle(
                Request::builder()
                    .method(method)
                    .uri(format!("/api/plugins{suffix}"))
                    .body(Body::empty())
                    .unwrap(),
                Bytes::new(),
            ),
        )
        .await
        .expect("plugin management must answer even when a status action does not");
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
        serde_json::from_slice::<Value>(&bytes).unwrap()
    };
    let listing = send(Method::GET, "").await;
    let plugin = &listing["plugins"][0];
    assert_eq!(plugin["id"], ID);
    assert_eq!(plugin["state"], "running");
    assert_eq!(plugin["runtime_state"], "backoff");
    assert_eq!(
        plugin["runtime_failure"],
        json!({"code": "exited", "message": "Runtime exited"})
    );

    for (verb, runtime_state) in [
        ("stop", "stopped"),
        ("start", "running"),
        ("restart", "starting"),
    ] {
        let suffix = format!("/{ID}/runtime/{verb}");
        let response = send(Method::POST, &suffix).await;
        assert_eq!(
            response,
            json!({"runtime_state": runtime_state, "runtime_failure": null})
        );
    }
    let listing = send(Method::GET, "").await;
    assert_eq!(listing["plugins"][0]["state"], "running");
    assert_eq!(listing["plugins"][0]["runtime_state"], "unavailable");
    assert_eq!(listing["plugins"][0]["runtime_failure"], Value::Null);
    host.destroy_all(Duration::from_secs(1));
}

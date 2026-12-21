//! Private backend actions over API v1, with real launch sessions, the real
//! plugin host and the native broker credential.
use super::*;
use crate::{
    actions::{Principal, PrivateAction},
    identity::{PluginInstanceId, ToolPackageIdentity},
    plugin::{self, PluginHost},
    server::{
        api_v1::{actions::ActionRoutes, router::ApiV1Router, subscriptions::ApiV1SubscriptionHub},
        broker::BrokerToken,
        routes::PeerAddress,
    },
};
use axum::{extract::ConnectInfo, http::header};
use std::sync::Weak;

const PROVIDER: &str = "fixture.privacy";
const PAGE: &str = "tool.meter.queue.add";
const SCOPED: &str = "tool.meter.queue.scoped";
const CLI: &str = "tool.meter.queue.dump";
const MISSING: &str = "tool.meter.queue.gone";

mod fixture {
    use vosu_plugin_api::{
        ActionResult, ActionStatus, HostServices, Init, Message, Plugin, PluginError,
        VtableHostServices, vosu_status,
    };
    pub struct Echo(VtableHostServices);
    impl Plugin for Echo {
        fn create(host: VtableHostServices, _: Init) -> Result<Self, PluginError> {
            Ok(Self(host))
        }
        fn on_message(&mut self, message: Message, _: u64) -> Result<(), PluginError> {
            if let Message::ActionInvoke(action) = message {
                let result = Message::ActionResult(ActionResult {
                    invocation: action.invocation,
                    status: ActionStatus::Ok,
                    value: Some(action.args),
                    code: None,
                    message: None,
                });
                assert_eq!(self.0.send(&result, 0), vosu_status::VOSU_OK);
            }
            Ok(())
        }
    }
    vosu_plugin_internal::export_plugin!(bundled Echo);
}

struct Installed(Weak<PluginHost>);
impl capabilities::InstalledCapabilities for Installed {
    fn version(&self, capability: &str) -> Option<semver::Version> {
        self.0.upgrade()?.installed_capability_version(capability)
    }
    fn validation_snapshot(&self) -> crate::plugin::ValidationSnapshot {
        self.0.upgrade().unwrap().validation_snapshot()
    }
}

fn plugin_host(root: &Path) -> Arc<PluginHost> {
    let logger = crate::logging::Logger::new(
        root,
        crate::logging::LoggerOptions::default(),
        Arc::new(crate::logging::StdoutConsole),
    )
    .unwrap();
    let store = Arc::new(plugin::settings::PluginSettingsStore::open(root));
    let host = PluginHost::new(
        logger,
        Arc::new(plugin::settings::PluginSettingsService::new(store)),
        tokio::runtime::Handle::current(),
    );
    let mut manifest = format!(
        "kind='plugin'\nmanifest_version=1\nid='{PROVIDER}'\nname='Privacy'\nversion='1.0.0'\nhost='>=2.0.0-alpha.1'\nabi_version=1\nruntime='in-process'\n"
    );
    for (name, session) in [
        ("public", "none"),
        ("page", "none"),
        ("scoped", "required"),
        ("cli", "none"),
    ] {
        manifest += &format!(
            "[[actions]]\nname='{name}'\nversion='1.0.0'\ntitle='Title of {name}'\nargs_schema='args.json'\nresult_schema='args.json'\nsession='{session}'\ncli=true\n[[provides]]\nid='action:{PROVIDER}.{name}'\nversion='1.0.0'\n"
        );
    }
    let loaded = plugin::load_bundled(
        &semver::Version::parse(FIXTURE_VERSION).unwrap(),
        &host.validation_snapshot(),
        &[plugin::BundledPlugin {
            manifest: &manifest,
            settings_schema: None,
            namespace_schemas: &[],
            action_schemas: &[("args.json", "{\"type\":\"string\"}")],
            vtable: fixture::vosu_plugin_vtable,
        }],
    )
    .unwrap();
    host.create_instance(PluginInstanceId::new(88_001), &loaded[0], root.into(), None)
        .unwrap();
    host
}

fn put_tool(root: &Path, id: &str, name: &str) -> PathBuf {
    let path = root.join(id);
    fs::create_dir_all(path.join("web")).unwrap();
    fs::write(path.join("web/index.html"), "ui").unwrap();
    fs::write(
        path.join("manifest.toml"),
        format!("manifest_version=1\nkind='tool'\nid='{id}'\nname='{name}'\nversion='1.0.0'\nhost='={FIXTURE_VERSION}'\n[ui]\nroot='web'\n"),
    )
    .unwrap();
    path
}

fn package(tools: &ToolRegistry, token: &str) -> ToolPackageIdentity {
    let Principal::Tool(owner) = tools.authenticate_action_session(token).unwrap() else {
        panic!("a launch session is a tool principal");
    };
    owner.tool_package().unwrap().clone()
}

/// Everything a client can see of an answer.
type Answer = (StatusCode, axum::http::HeaderMap, Bytes);

enum Caller<'a> {
    Nobody,
    Page(&'a str),
    Broker(&'a Arc<BrokerToken>, &'a str),
}

async fn call(api: &ApiV1Router, caller: &Caller<'_>, path: &str, body: &'static str) -> Answer {
    let mut request = Request::builder().method(Method::POST).uri(path);
    match caller {
        Caller::Nobody => {}
        Caller::Page(token) => request = request.header("x-vosu-tool-session", *token),
        Caller::Broker(broker, token) => {
            request = request
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .extension(Some(Arc::clone(broker)))
                .extension(ConnectInfo(PeerAddress("127.0.0.1:43321".parse().unwrap())));
        }
    }
    let response = bounded!(api.handle(request.body(Body::from(body)).unwrap()));
    let (parts, body) = response.into_parts();
    let body = bounded!(to_bytes(body, 1024 * 1024)).unwrap();
    (parts.status, parts.headers, body)
}

/// Every existing private action answers `caller` like the missing one, on
/// both routes and for good, invalid and malformed bodies.
async fn assert_one_refusal(api: &ApiV1Router, caller: &Caller<'_>, existing: &[&str], who: &str) {
    for body in ["{\"arguments\":\"x\"}", "{\"arguments\":7}", "not json"] {
        for route in ["/api/v1/actions", "/api/v1/sessions/active/actions"] {
            let missing = call(api, caller, &format!("{route}/{MISSING}"), body).await;
            assert_eq!(missing.0, StatusCode::FORBIDDEN, "{who}");
            assert_eq!(
                serde_json::from_slice::<Value>(&missing.2).unwrap(),
                json!({"error":{"code":"forbidden","message":"Action forbidden"}})
            );
            for id in existing {
                for id in [(*id).to_owned(), id.replace('.', "%2E")] {
                    let answer = call(api, caller, &format!("{route}/{id}"), body).await;
                    assert_eq!(answer, missing, "{who}: {route}/{id} {body}");
                }
            }
        }
    }
}

#[tokio::test]
async fn api_v1_gives_outsiders_one_answer_and_never_lists_a_backend() {
    let root = tempfile::tempdir().unwrap();
    let plugins = plugin_host(root.path());
    let meter = put_tool(root.path(), "meter", "Meter");
    let other = put_tool(root.path(), "other", "Other");
    let tools = bounded!(host(root.path(), vec![meter, other]));
    tools.set_action_providers(
        plugins.clone(),
        Arc::new(Installed(Arc::downgrade(&plugins))),
    );
    let own = bounded!(launch(&tools, "meter"));
    let other = bounded!(launch(&tools, "other"));
    let owner = package(&tools, &own);
    for (name, id, page, cli) in [
        ("page", PAGE, true, false),
        ("scoped", SCOPED, true, false),
        ("cli", CLI, false, true),
    ] {
        let private = PrivateAction {
            owner: owner.clone(),
            page,
        };
        plugins.make_action_private(&format!("{PROVIDER}.{name}"), id, private, cli);
    }
    let source = plugins.api_state_source();
    let hub = ApiV1SubscriptionHub::new(source.clone(), Duration::ZERO);
    let api = ApiV1Router::new(source, hub.clone()).with_actions(ActionRoutes::new(
        plugins.clone(),
        plugins.invocation_executor(),
        JobRegistry::new(),
        tools.clone(),
    ));
    let broker_path = root.path().join("broker.json");
    let broker = Arc::new(BrokerToken::new(broker_path.clone()).unwrap());
    broker.set_cli_host(Arc::downgrade(&plugins));
    broker.publish("127.0.0.1:25050".parse().unwrap()).unwrap();
    let published: Value = serde_json::from_slice(&fs::read(broker_path).unwrap()).unwrap();
    // `vosux --list` reads this owner-only file: CLI actions and no others.
    assert_eq!(
        published["actions"],
        json!({"fixture.privacy.public":"none", (CLI):"none"})
    );
    let vosux = Caller::Broker(&broker, published["token"].as_str().unwrap());

    // The public listing needs no credential and names only the plugin action.
    let listing = bounded!(api.handle(request(Method::GET, "/api/v1/actions")));
    let listing = bounded!(value(listing));
    let ids: Vec<_> = listing["actions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|action| action["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["fixture.privacy.public"]);

    let all = [PAGE, SCOPED, CLI];
    assert_one_refusal(&api, &Caller::Page(&other), &all, "another tool").await;
    assert_one_refusal(&api, &Caller::Page(&own), &[CLI], "page = false").await;
    assert_one_refusal(&api, &vosux, &[PAGE, SCOPED], "cli = false").await;
    // An overlay has no credential at all, as for every action.
    let nobody = call(
        &api,
        &Caller::Nobody,
        &format!("/api/v1/actions/{PAGE}"),
        "",
    )
    .await;
    assert_eq!(nobody.0, StatusCode::UNAUTHORIZED);
    for id in [CLI, MISSING, "fixture.privacy.public"] {
        let path = format!("/api/v1/actions/{id}");
        assert_eq!(call(&api, &Caller::Nobody, &path, "").await, nobody, "{id}");
    }

    // The page and the command line each reach their own action.
    let run = "{\"arguments\":\"ran\"}";
    let page_call = format!("/api/v1/actions/{PAGE}?wait=5000");
    let done = call(&api, &Caller::Page(&own), &page_call, run).await;
    assert_eq!(done.0, StatusCode::OK, "{:?}", done.2);
    let job: Value = serde_json::from_slice(&done.2).unwrap();
    assert_eq!(job["result"], "ran");
    let cli_call = format!("/api/v1/actions/{CLI}?wait=5000");
    assert_eq!(call(&api, &vosux, &cli_call, run).await.0, StatusCode::OK);
    // The job stays with the session that made it.
    for (token, status) in [(&own, StatusCode::OK), (&other, StatusCode::NOT_FOUND)] {
        let mut read = request(
            Method::GET,
            &format!("/api/v1/jobs/{}", job["id"].as_str().unwrap()),
        );
        read.headers_mut()
            .insert("x-vosu-tool-session", token.parse().unwrap());
        assert_eq!(bounded!(api.handle(read)).status(), status);
    }
    // The owner alone learns why its own call was wrong.
    let bad = "{\"arguments\":7}";
    let bad = call(&api, &Caller::Page(&own), &page_call, bad).await;
    assert_eq!(bad.0, StatusCode::BAD_REQUEST);

    // An edited package has the same id. Its old session is gone and its new
    // page is a stranger to the backend of the package it replaced.
    put_tool(root.path(), "meter", "Edited meter");
    bounded!(tools.rescan());
    let stale = call(&api, &Caller::Page(&own), &page_call, run).await;
    assert_eq!(stale.0, StatusCode::UNAUTHORIZED);
    let replaced = bounded!(launch(&tools, "meter"));
    assert_one_refusal(&api, &Caller::Page(&replaced), &all, "replaced page").await;

    hub.shutdown();
    bounded!(tools.shutdown());
    plugins.destroy_all(Duration::from_secs(5));
}

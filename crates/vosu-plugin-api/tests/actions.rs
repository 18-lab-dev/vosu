//! F2: exact action declarations and discriminated wire contracts.
use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::json;
use vosu_plugin_api::{
    ActionInvoke, ActionSessionMode, Caller, CallerKind, CborValue, ResourceResolved, decode,
    decode_value, encode,
};

/// `args` as a page's JSON reaches the native code: through the wire.
fn invoked(args: serde_json::Value) -> ActionInvoke {
    let sent = ActionInvoke {
        invocation: 1,
        action: "test.actions.plugin.first.run".into(),
        session: None,
        caller: Caller {
            kind: CallerKind::Tool,
            id: "page".into(),
        },
        args: CborValue::serialized(&args).unwrap(),
    };
    decode(&encode(&sent).unwrap()).unwrap()
}

#[test]
fn a_whole_number_is_a_float_wherever_one_is_expected() {
    #[derive(Debug, PartialEq, Deserialize)]
    struct Args {
        rate: f64,
        gain: f32,
        limit: Option<f64>,
        points: Vec<(f64, f64)>,
        weights: BTreeMap<String, f64>,
        nested: Rest,
        either: Vec<Either>,
        #[serde(flatten)]
        rest: Rest,
    }
    #[derive(Debug, PartialEq, Deserialize)]
    struct Rest {
        offset: f64,
    }
    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(untagged)]
    enum Either {
        Number(f64),
        Named { at: f64 },
    }
    // As JavaScript writes it: `json!(1.0)` would be a CBOR float and prove
    // nothing.
    let page = r#"{"rate": 1, "gain": -2, "limit": 0, "points": [[0, 1.5], [3, 4]],
        "weights": {"a": 2}, "nested": {"offset": 5}, "either": [6, {"at": 8}], "offset": 7}"#;
    let expected = Args {
        rate: 1.0,
        gain: -2.0,
        limit: Some(0.0),
        points: vec![(0.0, 1.5), (3.0, 4.0)],
        weights: BTreeMap::from([("a".to_owned(), 2.0)]),
        nested: Rest { offset: 5.0 },
        either: vec![Either::Number(6.0), Either::Named { at: 8.0 }],
        rest: Rest { offset: 7.0 },
    };
    let action = invoked(serde_json::from_str(page).unwrap());
    assert_eq!(action.arguments::<Args>().unwrap(), expected);
    // Settings and another plugin's results are read the same way.
    assert_eq!(decode_value::<Args>(&action.args).unwrap(), expected);
    let fraction = invoked(json!({"offset": 0.25}));
    assert_eq!(fraction.arguments::<Rest>().unwrap().offset, 0.25);
}

#[test]
fn other_types_stay_as_strict_as_json() {
    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Args {
        count: u32,
    }
    assert_eq!(
        invoked(json!({"count": 3})).arguments::<Args>().unwrap(),
        Args { count: 3 }
    );
    for refused in [
        json!({"count": 3.5}),
        json!({"count": -1}),
        json!({"count": 4_294_967_296_u64}),
        json!({"count": "3"}),
        json!({"count": null}),
        json!({"count": 3, "more": 1}),
        json!({}),
    ] {
        let result = invoked(refused.clone()).arguments::<Args>();
        assert!(result.is_err(), "{refused}: {result:?}");
    }
    assert!(invoked(json!("1")).arguments::<f64>().is_err());
    // The largest integers keep every digit.
    assert_eq!(
        invoked(json!(u64::MAX)).arguments::<u64>().unwrap(),
        u64::MAX
    );
    assert_eq!(
        invoked(json!(i64::MIN)).arguments::<i64>().unwrap(),
        i64::MIN
    );
    // JSON has no byte strings.
    assert!(decode_value::<serde_json::Value>(&CborValue::Bytes(vec![1])).is_err());
}

const BASE: &str = "kind='plugin'\nmanifest_version=1\nid='test.actions.plugin'\nname='Actions'\nversion='1.0.0'\nhost='>=2.0.0-alpha.1, <3.0.0'\nabi_version=1\nruntime='in-process'\n";

fn declaration(name: &str, session: &str) -> String {
    format!(
        "\n[[actions]]\nname='{name}'\nversion='1.2.3'\ntitle='Run {name}'\nargs_schema='schemas/args.json'\nresult_schema='schemas/result.json'\nsession='{session}'\n"
    )
}

fn provide(name: &str) -> String {
    format!("\n[[provides]]\nid='action:test.actions.plugin.{name}'\nversion='1.2.3'\n")
}

fn fixture() -> String {
    format!(
        "{BASE}{}{}{}{}",
        declaration("first.run", "required"),
        declaration("second.run", "none"),
        provide("first.run"),
        provide("second.run")
    )
}

#[test]
fn two_actions_have_exact_names_modes_and_default_cli() {
    let manifest = vosu_plugin_api::manifest::PackageManifest::parse(&fixture())
        .and_then(vosu_plugin_api::manifest::PackageManifest::into_plugin)
        .unwrap();
    assert_eq!(manifest.actions.len(), 2);
    assert_eq!(manifest.actions[0].name, "first.run");
    assert_eq!(manifest.actions[1].name, "second.run");
    assert_eq!(manifest.actions[0].session, ActionSessionMode::Required);
    assert_eq!(manifest.actions[1].session, ActionSessionMode::None);
    assert!(!manifest.actions[0].cli);
    let optional = fixture().replace("session='none'", "session='optional'\ncli=true");
    let manifest = vosu_plugin_api::manifest::PackageManifest::parse(&optional)
        .and_then(vosu_plugin_api::manifest::PackageManifest::into_plugin)
        .unwrap();
    assert_eq!(manifest.actions[1].session, ActionSessionMode::Optional);
    assert!(manifest.actions[1].cli);
}

#[test]
fn invalid_action_contracts_are_rejected() {
    let valid = fixture();
    for invalid in [
        format!("{valid}{}", declaration("first.run", "required")),
        format!("{valid}{}", provide("first.run")),
        format!("{BASE}{}", declaration("first.run", "required")),
        format!("{BASE}{}", provide("first.run")),
        valid.replace("name='first.run'", "name='First.run'"),
        valid.replace("version='1.2.3'", "version='not-semver'"),
        valid.replacen("version='1.2.3'", "version='2.0.0'", 1),
        valid.replace("title='Run first.run'", "title='  '"),
        valid.replace("schemas/args.json", "../outside.json"),
        valid.replace("schemas/result.json", "C:\\outside.json"),
        valid.replace("session='none'", "session='sometimes'"),
    ] {
        assert!(
            vosu_plugin_api::manifest::PackageManifest::parse(&invalid).is_err(),
            "accepted {invalid}"
        );
    }
}

#[test]
fn identical_arguments_preserve_two_distinct_action_ids() {
    #[derive(Default)]
    struct TwoActions(Vec<bool>);
    impl vosu_plugin_api::Plugin for TwoActions {
        fn create(
            _host: vosu_plugin_api::VtableHostServices,
            _init: vosu_plugin_api::Init,
        ) -> Result<Self, vosu_plugin_api::PluginError> {
            Ok(Self::default())
        }

        fn on_message(
            &mut self,
            message: vosu_plugin_api::Message,
            _correlation_id: u64,
        ) -> Result<(), vosu_plugin_api::PluginError> {
            let vosu_plugin_api::Message::ActionInvoke(call) = message else {
                return Err(vosu_plugin_api::vosu_status::VOSU_ERR_INVALID_ARGUMENT.into());
            };
            match call.action.as_str() {
                "test.actions.plugin.first.run" => self.0.push(true),
                "test.actions.plugin.second.run" => self.0.push(false),
                _ => return Err(vosu_plugin_api::vosu_status::VOSU_ERR_INVALID_ARGUMENT.into()),
            }
            Ok(())
        }
    }
    use vosu_plugin_api::{Message, Plugin, vosu_opcode};
    let invoke = |action: &str| ActionInvoke {
        invocation: 73,
        action: action.into(),
        session: Some(91),
        caller: Caller {
            kind: CallerKind::Plugin,
            id: "test.caller".into(),
        },
        args: CborValue::Integer(19.into()),
    };
    let first = invoke("test.actions.plugin.first.run");
    let second = invoke("test.actions.plugin.second.run");
    let a = encode(&first).unwrap();
    let b = encode(&second).unwrap();
    assert_ne!(a, b);
    assert_eq!(decode::<ActionInvoke>(&a).unwrap(), first);
    assert_eq!(decode::<ActionInvoke>(&b).unwrap(), second);
    let mut plugin = TwoActions::default();
    for payload in [&a, &b] {
        plugin
            .on_message(
                Message::decode(vosu_opcode::VOSU_OP_ACTION_INVOKE, 0, payload).unwrap(),
                0,
            )
            .unwrap();
    }
    assert_eq!(plugin.0, [true, false]);
    let mut wire: CborValue = decode(&a).unwrap();
    let CborValue::Map(fields) = &mut wire else {
        panic!("expected map")
    };
    fields.retain(|(key, _)| key.as_text() != Some("action"));
    assert!(decode::<ActionInvoke>(&encode(&wire).unwrap()).is_err());
}

#[test]
fn tree_lookup_preserves_canonical_index_entry_separate_from_storage_path() {
    let reply = ResourceResolved::TreePath {
        root: "store".into(),
        path: "hashes/1234".into(),
        entry_path: "skin/image.png".into(),
    };
    let bytes = encode(&reply).unwrap();
    assert_eq!(decode::<ResourceResolved>(&bytes).unwrap(), reply);
    let malformed = CborValue::Map(vec![
        (
            CborValue::Text("entry_path".into()),
            CborValue::Text("image.png".into()),
        ),
        (CborValue::Text("error".into()), CborValue::Null),
    ]);
    assert!(decode::<ResourceResolved>(&encode(&malformed).unwrap()).is_err());
}

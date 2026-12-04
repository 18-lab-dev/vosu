use super::*;
use serde_json::json;

fn cap(id: &str, version: &str) -> Capability {
    Capability {
        id: id.into(),
        version: version.into(),
        schema: None,
    }
}

#[test]
fn groups_selected_plugins_by_priority_and_preserves_unsatisfied_capabilities() {
    let mut index = DependencyIndex::new(&[("vosu.chart".into(), semver::Version::new(1, 0, 0))]);
    index.add_plugin(
        "demo.alternative",
        "Alternative",
        true,
        false,
        &[cap("game:demo", "*"), cap("field:demo.data", "2.1.0")],
    );
    index.add_plugin(
        "demo.bundled",
        "Bundled",
        true,
        true,
        &[
            cap("game:demo", "*"),
            cap("field:demo.data", "1.1.0"),
            cap("resource:demo.bundled.extra", "1.0.0"),
        ],
    );
    index.add_plugin(
        "demo.local",
        "Local",
        false,
        false,
        &[cap("action:demo.local.run", "1.0.0")],
    );
    let dependencies = index.resolve(
        None,
        &[
            cap("game:demo", "*"),
            cap("field:demo.data.combo", "^1"),
            cap("field:demo.data.rank", "^2"),
            cap("field:demo.data.hp", "^3"),
            cap("resource:chart.file", "^1"),
            cap("action:demo.local.run", "^1"),
        ],
        &[
            cap("resource:demo.bundled.extra", "^1"),
            cap("field:missing.plugin", "^1"),
        ],
    );
    assert_eq!(
        json!(dependencies),
        json!([
            {"plugin_id":"demo.alternative","name":"Alternative","optional":false,"satisfied":true,"capabilities":["field:demo.data.rank"]},
            {"plugin_id":"demo.bundled","name":"Bundled","optional":false,"satisfied":true,"capabilities":["game:demo","field:demo.data.combo","resource:demo.bundled.extra"]},
            {"plugin_id":"demo.local","name":"Local","optional":false,"satisfied":false,"capabilities":["action:demo.local.run"]},
            {"plugin_id":null,"name":"field:demo.data.hp","optional":false,"satisfied":false,"capabilities":["field:demo.data.hp"]},
            {"plugin_id":null,"name":"field:missing.plugin","optional":true,"satisfied":false,"capabilities":["field:missing.plugin"]},
        ])
    );
    let mut reverse = BTreeMap::new();
    add_usage(
        &mut reverse,
        &dependencies,
        PackageKind::Tool,
        "tool",
        "Tool",
    );
    assert_eq!(
        json!(reverse["demo.bundled"]),
        json!([
            {"kind":"tool","id":"tool","name":"Tool","optional":false}
        ])
    );
}

#[test]
fn running_non_bundled_plugin_takes_precedence_over_disabled_bundled_and_self() {
    let requires = [cap("game:demo", "*")];
    let mut index = DependencyIndex::default();
    index.add_plugin("demo.bundled", "Bundled", false, true, &requires);
    index.add_plugin("demo.local", "Local", true, false, &requires);
    let available = index.resolve(None, &requires, &[]);
    assert_eq!(available[0].plugin_id.as_deref(), Some("demo.local"));
    assert!(available[0].satisfied);
    let disabled = index.resolve(Some("demo.local"), &requires, &[]);
    assert_eq!(disabled[0].plugin_id.as_deref(), Some("demo.bundled"));
    assert!(!disabled[0].satisfied);
}

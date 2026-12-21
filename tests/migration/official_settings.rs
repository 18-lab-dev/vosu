//! AF.2 settings parity: every setting an official 1.x tool saved lands in the
//! 2.0 half (native code or page) whose own settings document declares it.
//!
//! `official-tool-settings.json` lists the value-bearing `uniqueID`/`type`/
//! `value` of each tool's settings documents in `18-lab-dev/vosu-tools`: the
//! 1.x `settings.json` at `legacy_commit`, and the 2.0 plugin
//! `settings.schema.json` and page `settings.json` at `current_commit`.
//! Refresh it when a package moves, adds or retires a setting.

use std::collections::BTreeSet;
use std::fs;

use serde_json::{Map, Value, json};
use vosu_core::migration::{
    AF2_TRANSFER_MAP, Af2Stores, Af2TransferOutcome, MigrationOutcome, execute_af2_transfer,
    run_local_migration,
};
use vosu_core::plugin::settings::PluginSettingsStore;
use vosu_core::tools::backend_owner::BackendOwnerStore;
use vosu_plugin_api::manifest::settings::SettingsSchema;
use vosu_sys::platform::BuildChannel;

use crate::support::bundled_migration_schemas;

/// 1.x settings with no 2.0 home, listed as retired in
/// `docs/v2/ecosystem-release-matrix.md` §5.
const RETIRED: [(&str, &str); 1] = [("downloader", "songs_dir")];

#[test]
fn every_saved_official_setting_reaches_the_half_that_declares_it() {
    let fixture: Value = serde_json::from_str(include_str!(
        "../fixtures/migration/official-tool-settings.json"
    ))
    .unwrap();
    let mut retired = Vec::new();
    for (tool, halves) in fixture["tools"].as_object().unwrap() {
        let row = AF2_TRANSFER_MAP
            .iter()
            .find(|row| row.legacy_tool_id == tool)
            .unwrap();
        let keys = |half: &str| -> BTreeSet<String> {
            halves[half]
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| entry["uniqueID"].as_str().unwrap().to_owned())
                .collect()
        };
        let (legacy, plugin, web) = (keys("legacy"), keys("plugin"), keys("web"));
        retired.extend(
            legacy
                .iter()
                .filter(|key| !plugin.contains(*key) && !web.contains(*key))
                .map(|key| (row.legacy_tool_id, key.clone())),
        );

        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config");
        let data = tmp.path().join("data");
        fs::create_dir_all(config.join("tools/settings")).unwrap();
        fs::write(
            config.join("tools/state.json"),
            json!({tool: {"official": true, "catalog_source": row.official_source}}).to_string(),
        )
        .unwrap();
        // The user saved the whole 1.x form.
        let saved: Map<String, Value> = halves["legacy"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                let key = entry["uniqueID"].as_str().unwrap().to_owned();
                (key, entry["value"].clone())
            })
            .collect();
        fs::write(
            config.join(format!("tools/settings/{tool}.json")),
            Value::Object(saved).to_string(),
        )
        .unwrap();
        let store = PluginSettingsStore::open(&config);
        let MigrationOutcome::Completed(mut journal) = run_local_migration(
            &config,
            &data,
            BuildChannel::Release,
            &bundled_migration_schemas(),
            &store,
        )
        .unwrap() else {
            panic!("expected Completed");
        };
        let target = row.target_plugin.or(row.target_web_tool).unwrap();
        let schema = SettingsSchema::parse(&halves["plugin"].to_string()).unwrap();
        let outcome = execute_af2_transfer(
            &config,
            &data,
            &mut journal,
            &format!("af2:{tool}:{target}"),
            Af2Stores {
                settings: &store,
                owners: &BackendOwnerStore::open(&config.join("tools")),
            },
            Some(&schema),
        );
        assert_eq!(
            outcome,
            Ok(Af2TransferOutcome::Completed {
                copied_data_files: 0,
                imported_plugin_keys: legacy.intersection(&plugin).cloned().collect(),
                imported_web_tool_keys: legacy.intersection(&web).cloned().collect(),
            }),
            "{tool}"
        );
    }
    assert_eq!(
        retired,
        RETIRED.map(|(tool, key)| (tool, key.to_owned())).to_vec()
    );
}

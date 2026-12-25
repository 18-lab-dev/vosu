//! AF.2 transfers of every official tool, interrupted at every durable step, and
//! who owns the data of a tool's backend (`docs/v2/tool-backends.md`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use vosu_plugin_api::manifest::settings::SettingsSchema;

use crate::catalog::{data_owner::BackendOwner, sources::SourceIdentity};
use crate::plugin::settings::{PluginSettingsStore, SettingsStorage};
use crate::tools::backend_owner::{BackendOwnerStore, OWNERS_FILE};

use super::tests_intents::seed_legacy_runtime;
use super::*;

const OFFICIAL: &str = "18-lab-dev/vosu-tools";

type Tree = BTreeMap<PathBuf, Vec<u8>>;

fn tree(root: &Path) -> Tree {
    let mut files = Tree::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).into_iter().flatten() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                files.insert(
                    path.strip_prefix(root).unwrap().to_path_buf(),
                    fs::read(&path).unwrap(),
                );
            }
        }
    }
    files
}

fn official() -> BackendOwner {
    BackendOwner::Catalog {
        source: SourceIdentity::parse(OFFICIAL).unwrap().identity,
    }
}

/// One official 1.x tool with its data and its whole saved settings form.
struct Legacy {
    root: tempfile::TempDir,
    row: &'static Af2TransferRow,
    schema: SettingsSchema,
}

impl Legacy {
    fn new(row: &'static Af2TransferRow) -> Self {
        let documents: Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/migration/official-tool-settings.json"
        ))
        .unwrap();
        let documents = &documents["tools"][row.legacy_tool_id];
        let legacy = Self {
            root: tempfile::tempdir().unwrap(),
            row,
            schema: SettingsSchema::parse(&documents["plugin"].to_string()).unwrap(),
        };
        seed_legacy_runtime(&legacy.config(), &legacy.data(), &[row.legacy_tool_id]);
        let saved: Map<String, Value> = documents["legacy"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                let key = entry["uniqueID"].as_str().unwrap();
                (key.to_owned(), entry["value"].clone())
            })
            .collect();
        fs::write(legacy.old_settings(), Value::Object(saved).to_string()).unwrap();
        let copy = legacy.old_data().join("exports/copy.osz");
        // Practice's 1.x index names its copies by absolute path. Core copies
        // it as it is; the package reads both forms.
        let index = json!({"maps": [{"files": [{"path": copy}]}]}).to_string();
        fs::create_dir_all(copy.parent().unwrap()).unwrap();
        fs::write(copy, [0, 159, 146, 150]).unwrap();
        fs::write(legacy.old_data().join("index.json"), index).unwrap();
        legacy
    }

    fn config(&self) -> PathBuf {
        self.root.path().join("config")
    }
    fn data(&self) -> PathBuf {
        self.root.path().join("data")
    }
    fn old_data(&self) -> PathBuf {
        self.data().join("tool-data").join(self.row.legacy_tool_id)
    }
    fn old_settings(&self) -> PathBuf {
        let file = format!("tools/settings/{}.json", self.row.legacy_tool_id);
        self.config().join(file)
    }
    fn new_data(&self) -> PathBuf {
        let (parent, name) = self.row.data_folder().unwrap();
        self.data().join(parent).join(name)
    }
    fn owners(&self) -> BackendOwnerStore {
        BackendOwnerStore::open(&self.config().join("tools"))
    }
    fn stored(&self) -> Map<String, Value> {
        PluginSettingsStore::open(&self.config())
            .load(self.row.native_id().unwrap())
            .unwrap()
    }
    fn status(&self) -> IntentStatus {
        let journal = load_journal(&self.config()).unwrap().unwrap();
        let mut intents = journal.pending_intents.into_iter();
        intents
            .find(|intent| intent.kind == IntentKind::Af2CrossKindTransfer)
            .unwrap()
            .status
    }

    /// One start of vosu: everything is read from disk again.
    fn run(&self, crash: Option<Af2CrashPoint>) -> Result<Af2TransferOutcome, MigrationError> {
        let mut journal = load_journal(&self.config()).unwrap().unwrap();
        let id = journal
            .pending_intents
            .iter()
            .find(|intent| intent.kind == IntentKind::Af2CrossKindTransfer)
            .unwrap()
            .intent_id
            .clone();
        execute_af2_transfer_with_crash_hook(
            &self.config(),
            &self.data(),
            &mut journal,
            &id,
            Af2Stores {
                settings: &PluginSettingsStore::open(&self.config()),
                owners: &self.owners(),
            },
            Some(&self.schema),
            crash,
        )
    }

    /// Every file but the journal, whose generation counts the attempts.
    fn files(&self) -> Tree {
        let mut files = tree(self.root.path());
        files.remove(Path::new("config").join(JOURNAL_FILENAME).as_path());
        files
    }
    fn old_files(&self) -> (Tree, Vec<u8>) {
        (
            tree(&self.old_data()),
            fs::read(self.old_settings()).unwrap(),
        )
    }
}

fn backend_row(tool: &str) -> &'static Af2TransferRow {
    AF2_TRANSFER_MAP
        .iter()
        .find(|row| row.owned_tool() == Some(tool))
        .unwrap()
}

/// Two tests for each tool: every step syncs its files, which adds up on Windows.
macro_rules! interrupted_transfers {
    ($($module:ident: $tool:literal,)*) => {
        $(
            mod $module {
                use super::*;

                #[test]
                fn interrupted_while_moving_data_ends_like_an_uninterrupted_one() {
                    an_interrupted_transfer_ends_like_a_whole_one($tool, &Af2CrashPoint::ALL[..6]);
                }
                #[test]
                fn interrupted_while_moving_settings_ends_like_an_uninterrupted_one() {
                    an_interrupted_transfer_ends_like_a_whole_one($tool, &Af2CrashPoint::ALL[6..]);
                }
            }
        )*

        #[test]
        fn every_official_transfer_is_interrupted() {
            let mut tools: Vec<_> = official_rows().map(|row| row.legacy_tool_id).collect();
            tools.sort_unstable();
            assert_eq!(tools, [$($tool),*]);
        }
    };
}
interrupted_transfers! {
    downloader: "downloader",
    lazer_library: "lazer-library",
    map_analysis: "map-analysis",
    practice: "practice",
    replay_renderer: "replay-renderer",
    server_pp: "server-pp",
    skin_studio: "skin-studio",
}

fn official_rows() -> impl Iterator<Item = &'static Af2TransferRow> {
    AF2_TRANSFER_MAP
        .iter()
        .filter(|row| row.official_source == OFFICIAL && row.native_id().is_some())
}

fn an_interrupted_transfer_ends_like_a_whole_one(tool: &str, points: &[Af2CrashPoint]) {
    let row = official_rows()
        .find(|row| row.legacy_tool_id == tool)
        .unwrap();
    let whole = Legacy::new(row);
    let old = whole.old_files();
    assert!(matches!(
        whole.run(None),
        Ok(Af2TransferOutcome::Completed {
            copied_data_files: 2,
            ..
        })
    ));
    assert_eq!(whole.old_files(), old);
    assert_eq!(tree(&whole.new_data()), old.0);
    let owner = whole.owners().owner(row.target_web_tool.unwrap_or("none"));
    assert_eq!(owner, Ok(row.owned_tool().map(|_| official())));

    for &point in points {
        let case = format!("{} at {point:?}", row.legacy_tool_id);
        let legacy = Legacy::new(row);
        let old = legacy.old_files();
        // The same crash again on the next start, then a start without one.
        for start in 0..2 {
            match legacy.run(Some(point)) {
                Err(error) => {
                    assert_eq!(error, MigrationError::InjectedAf2Crash(point), "{case}");
                    assert_eq!(legacy.status(), IntentStatus::Pending, "{case}");
                }
                Ok(outcome) => {
                    let never = match point {
                        Af2CrashPoint::AfterOwnerRecorded => row.owned_tool().is_none(),
                        Af2CrashPoint::WebSettingsPreparedBeforePublish
                        | Af2CrashPoint::WebSettingsPublishedBeforeReceipt => {
                            row.web_tool_settings_keys.is_empty()
                        }
                        _ => false,
                    };
                    let done = legacy.status() == IntentStatus::Completed;
                    assert!(never || (start > 0 && done), "{case}: {outcome:?}");
                }
            }
            assert_eq!(legacy.old_files(), old, "{case}");
            let arrived = legacy.new_data().exists();
            if arrived {
                assert_eq!(tree(&legacy.new_data()), old.0, "{case}: partial data");
            }
            if let Some(tool) = row.owned_tool()
                && (arrived || !legacy.stored().is_empty())
            {
                let owner = legacy.owners().owner(tool);
                assert_eq!(owner, Ok(Some(official())), "{case}: data without owner");
            }
        }
        let last = legacy.run(None);
        assert!(
            matches!(
                last,
                Ok(Af2TransferOutcome::Completed { .. } | Af2TransferOutcome::AlreadyCompleted)
            ),
            "{case}: {last:?}"
        );
        let done = legacy.files();
        let names = |files: &Tree| files.keys().cloned().collect::<Vec<_>>();
        assert_eq!(names(&done), names(&whole.files()), "{case}");
        assert_eq!(tree(&legacy.new_data()), old.0, "{case}");
        assert_eq!(legacy.stored(), whole.stored(), "{case}");
        assert_eq!(legacy.old_files(), old, "{case}");

        assert_eq!(legacy.run(None), Ok(Af2TransferOutcome::AlreadyCompleted));
        assert_eq!(legacy.files(), done, "{case}: ran twice");
    }
}

#[test]
fn stored_backend_data_of_another_or_unknown_owner_wins() {
    let row = backend_row("practice-v2");
    let folder = "tool-data/practice-v2";
    let settings = "plugins/settings.json:tool.practice-v2";
    for (name, owner, file, setting, hint) in [
        ("unowned data", None, true, false, folder),
        ("unowned setting", None, false, true, settings),
        (
            "a local build's data",
            Some(BackendOwner::Local {}),
            true,
            false,
            folder,
        ),
        (
            "a local build's setting",
            Some(BackendOwner::Local {}),
            false,
            true,
            settings,
        ),
        (
            "our own earlier data",
            Some(official()),
            true,
            false,
            folder,
        ),
    ] {
        let legacy = Legacy::new(row);
        if file {
            fs::create_dir_all(legacy.new_data()).unwrap();
            fs::write(legacy.new_data().join("index.json"), "2.0").unwrap();
        }
        if setting {
            // Not a key the 1.x form has: its owner decides, not the overlap.
            PluginSettingsStore::open(&legacy.config())
                .store(
                    "tool.practice-v2",
                    &Map::from_iter([("new_in_2".to_owned(), json!(1))]),
                )
                .unwrap();
        }
        legacy.owners().set("practice-v2", owner.clone()).unwrap();
        let before = legacy.files();
        let collision = Ok(Af2TransferOutcome::Collision {
            path_hint: hint.to_owned(),
        });
        assert_eq!(legacy.run(None), collision, "{name}");
        assert_eq!(legacy.run(None), collision, "{name}");
        assert_eq!(legacy.files(), before, "{name}");
        assert_eq!(legacy.owners().owner("practice-v2"), Ok(owner), "{name}");

        let summary = load_migration_summary(&legacy.config()).unwrap();
        let shown = summary
            .intents
            .iter()
            .find(|intent| intent.kind == IntentKind::Af2CrossKindTransfer)
            .unwrap();
        assert_eq!(
            shown.status,
            json!({"state": "collision", "path_hint": hint})
        );
    }

    // An empty folder is not data for its owner, but nobody knows whose it is.
    let legacy = Legacy::new(row);
    fs::create_dir_all(legacy.new_data()).unwrap();
    assert!(matches!(
        legacy.run(None),
        Ok(Af2TransferOutcome::Collision { .. })
    ));
    assert_eq!(legacy.owners().owner("practice-v2"), Ok(None));
}

#[test]
fn an_owner_without_anything_stored_gives_way() {
    for owner in [BackendOwner::Local {}, official()] {
        let legacy = Legacy::new(backend_row("downloader-v2"));
        legacy.owners().set("downloader-v2", Some(owner)).unwrap();
        assert!(matches!(
            legacy.run(None),
            Ok(Af2TransferOutcome::Completed { .. })
        ));
        let owner = legacy.owners().owner("downloader-v2");
        assert_eq!(owner, Ok(Some(official())));
    }
}

#[test]
fn unreadable_owners_stop_the_transfer_until_they_are_repaired() {
    let legacy = Legacy::new(backend_row("skin-studio-v2"));
    let owners = legacy.config().join("tools").join(OWNERS_FILE);
    fs::write(&owners, "{broken").unwrap();
    let before = legacy.files();
    assert_eq!(legacy.run(None), Err(MigrationError::BackendOwnersFailed));
    assert_eq!(legacy.files(), before);
    assert_eq!(legacy.status(), IntentStatus::Pending);
    fs::remove_file(owners).unwrap();
    assert!(matches!(
        legacy.run(None),
        Ok(Af2TransferOutcome::Completed { .. })
    ));
}

#[cfg(unix)]
#[test]
fn a_failed_copy_leaves_no_staged_files_and_is_retried() {
    use std::os::unix::fs::PermissionsExt;

    let legacy = Legacy::new(backend_row("practice-v2"));
    let unreadable = legacy.old_data().join("index.json");
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::File::open(&unreadable).is_ok() {
        return; // root reads everything
    }
    assert!(matches!(legacy.run(None), Err(MigrationError::Io { .. })));
    let names: Vec<_> = fs::read_dir(legacy.data().join("tool-data"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["practice"]);
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(matches!(
        legacy.run(None),
        Ok(Af2TransferOutcome::Completed { .. })
    ));
}

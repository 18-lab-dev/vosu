//! Local builds and packages: undoing them, their trust, their review and the
//! data they may use.
use super::*;

/// A crash while a failed local build is undone brings the catalog version
/// back, wherever it happens after the failed files began to go.
#[tokio::test(flavor = "multi_thread")]
async fn a_crash_while_undoing_a_local_build_keeps_the_catalog_version() {
    for record_reset in [false, true] {
        bounded!(async {
            let base = tempfile::tempdir().unwrap();
            let folder = tool_folder(base.path());
            write_tool(&folder, b"official", "");
            record(base.path(), OFFICIAL, false);
            let official = digest(&folder);
            let rig = Rig::open(base.path(), Vec::new()).await;
            rig.installed().set_local_build("meter", true).unwrap();
            let installed = Arc::clone(rig.installed());
            rig.close().await;
            let backup = base.path().join("tools/.catalog-meter");
            std::fs::rename(&folder, &backup).unwrap();
            write_tool(&folder, b"failed local build", "");
            package_swap::restore(&folder, Some(&backup), || {
                if record_reset {
                    installed.set_local_build("meter", false).unwrap();
                }
                Err(std::io::Error::other("crash"))
            })
            .unwrap_err();

            let rig = Rig::open(base.path(), Vec::new()).await;
            assert_eq!(digest(&folder), official);
            let view = rig.view().await;
            assert_eq!(view["source"], "official", "{view}");
            assert_eq!(view["backend"]["state"], "running", "{view}");
            assert!(!rig.local_build());
            let left = std::fs::read_dir(base.path().join("tools")).unwrap();
            assert_eq!(left.count(), 1, "neither the backup nor the failed files");
            rig.close().await;
        });
    }
}

/// The tool `meter` by another author, with only a page.
fn write_page_only(folder: &std::path::Path) {
    std::fs::create_dir_all(folder.join("web")).unwrap();
    std::fs::write(folder.join("web/index.html"), "another author").unwrap();
    std::fs::write(
        folder.join("manifest.toml"),
        "kind='tool'\nmanifest_version=1\nid='meter'\nname='Other'\nversion='3.0.0'\n\
         host='>=2.0.0-alpha.3, <3.0.0'\n[ui]\nroot='web'\n",
    )
    .unwrap();
}

/// A new tool that does not start takes its trust and approval with it.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_first_import_leaves_no_trust_and_no_approval() {
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        let rig = Rig::open(base.path(), Vec::new()).await;
        rig.launcher
            .set_behavior(LaunchBehavior::FailStartup(StartupStage::Create));
        let error = rig.import(b"broken", true, false).await.unwrap_err();
        assert!(error.contains("it was not installed"), "{error}");
        let config = base.path().join("config");
        let approvals = std::fs::read_to_string(config.join("plugins/approvals.json")).unwrap();
        assert!(!approvals.contains("tool.meter"), "{approvals}");
        let saved = std::fs::read_to_string(config.join("tools/state.json")).unwrap();
        assert!(!saved.contains("meter"), "{saved}");
        assert_eq!(rig.registry.backend_owners().owner("meter"), Ok(None));
        write_page_only(&tool_folder(base.path()));
        rig.settle().await;
        assert_eq!(rig.view().await["status"], "untrusted");
        rig.close().await;
    });
}

/// Two local packages with one id may have two authors. Only replacing a
/// package that is still installed keeps its data without asking.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_local_package_asks_for_what_an_earlier_one_left() {
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        let rig = Rig::open(base.path(), Vec::new()).await;
        rig.import(b"first", true, false).await.unwrap();
        let values = json!([{"uniqueID": "API_KEY", "value": SECRET}]);
        rig.send(Method::POST, "/meter/settings/backend", values)
            .await;
        rig.import(b"first, rebuilt", true, false).await.unwrap();
        assert_eq!(rig.state().await, "running");
        std::fs::remove_dir_all(tool_folder(base.path())).unwrap();
        rig.settle().await;

        // With one confirmation: refused, and nothing is forgotten by asking.
        let refused = rig.import(b"second", true, false).await.unwrap_err();
        assert!(refused.contains("another source"), "{refused}");
        assert!(!tool_folder(base.path()).exists());
        let owner = || rig.registry.backend_owners().owner("meter").unwrap();
        assert_eq!(owner(), Some(BackendOwner::Local {}));

        // With a review afterwards.
        let launches = rig.launches();
        rig.import(b"second", false, false).await.unwrap();
        assert_eq!(owner(), None);
        rig.approve().await;
        let view = rig.view().await;
        assert_eq!(view["backend"]["state"], "data_owner", "{view}");
        assert_eq!(view["backend"]["data_owner"]["from"], Value::Null);
        assert_eq!(view["backend"]["data_owner"]["secrets"], true);
        assert_eq!(rig.launches(), launches);
        rig.answer("delete").await;
        assert_eq!(rig.state().await, "running");
        let init = rig.launcher.launches().last().unwrap().init.clone();
        assert!(!init.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()));
        rig.close().await;
    });
}

/// Trust saved by id does not outlive a folder deleted by hand. The next
/// package may come from anywhere.
#[tokio::test(flavor = "multi_thread")]
async fn trust_goes_with_a_folder_deleted_by_hand() {
    for source in [None, Some(ACME)] {
        bounded!(async {
            let base = tempfile::tempdir().unwrap();
            write_tool(&tool_folder(base.path()), b"one", "");
            let rig = Rig::open(base.path(), Vec::new()).await;
            rig.approve().await;
            rig.settle().await;
            std::fs::remove_dir_all(tool_folder(base.path())).unwrap();
            rig.settle().await;
            rig.registry.forget_vanished(Instant::now() + GRACE);
            rig.close().await;
            write_page_only(&tool_folder(base.path()));
            if let Some(source) = source {
                std::fs::create_dir_all(base.path().join("state")).unwrap();
                let records = json!({"format": 1, "generation": 1, "records": [{"kind": "tool",
                    "id": "meter", "version": "3.0.0", "source": source, "target": "any",
                    "sha256": "a".repeat(64), "artifact": null, "installed_for": "requested"}]});
                std::fs::write(
                    base.path().join("state/catalog-installed.json"),
                    records.to_string(),
                )
                .unwrap();
            }
            let rig = Rig::open(base.path(), Vec::new()).await;
            assert_eq!(rig.view().await["status"], "untrusted", "{source:?}");
            rig.close().await;
        });
    }
}

/// A folder that is only out of sight keeps its trust, however long.
#[tokio::test(flavor = "multi_thread")]
async fn trust_stays_while_the_tools_folder_cannot_tell() {
    type Move = fn(&std::path::Path);
    let cases: [(&str, Move, Move); 5] = [
        (
            // An unmounted drive leaves an empty folder. Someone may even put
            // another trusted tool there.
            "unmounted",
            |tools| {
                std::fs::rename(tools, tools.with_file_name("drive")).unwrap();
                std::fs::create_dir(tools).unwrap();
            },
            |tools| {
                std::fs::remove_dir_all(tools).unwrap();
                std::fs::rename(tools.with_file_name("drive"), tools).unwrap();
            },
        ),
        (
            "gone",
            |tools| std::fs::rename(tools, tools.with_file_name("drive")).unwrap(),
            |tools| std::fs::rename(tools.with_file_name("drive"), tools).unwrap(),
        ),
        (
            "being replaced",
            |tools| std::fs::rename(tools.join("meter"), tools.join(".replaced-meter")).unwrap(),
            |tools| std::fs::rename(tools.join(".replaced-meter"), tools.join("meter")).unwrap(),
        ),
        (
            "manifest being edited in a folder of another name",
            |tools| {
                std::fs::rename(tools.join("meter"), tools.join("work")).unwrap();
                std::fs::rename(tools.join("work/manifest.toml"), tools.join("work/m")).unwrap();
                std::fs::write(tools.join("work/manifest.toml"), "half").unwrap();
            },
            |tools| {
                std::fs::rename(tools.join("work/m"), tools.join("work/manifest.toml")).unwrap();
                std::fs::rename(tools.join("work"), tools.join("meter")).unwrap();
            },
        ),
        (
            "marker lost",
            |tools| {
                std::fs::rename(tools.join("meter"), tools.with_file_name("meter")).unwrap();
                std::fs::remove_file(tools.join(".vosu-tools-folder")).unwrap();
            },
            |tools| std::fs::rename(tools.with_file_name("meter"), tools.join("meter")).unwrap(),
        ),
    ];
    for (name, hide, back) in cases {
        bounded!(async {
            let base = tempfile::tempdir().unwrap();
            let tools = base.path().join("tools");
            write_tool(&tool_folder(base.path()), b"one", "");
            let rig = Rig::open(base.path(), Vec::new()).await;
            rig.approve().await;
            rig.settle().await;
            hide(&tools);
            if name == "unmounted" {
                let other = tools.join("other");
                write_page_only(&other);
                let manifest = other.join("manifest.toml");
                let text = std::fs::read_to_string(&manifest).unwrap();
                std::fs::write(&manifest, text.replace("'meter'", "'other'")).unwrap();
                rig.registry.set_trusted("other", true).unwrap();
            }
            for later in [0, 1, 2] {
                rig.settle().await;
                rig.registry.forget_vanished(Instant::now() + GRACE * later);
            }
            back(&tools);
            rig.settle().await;
            assert_eq!(rig.view().await["trusted"], true, "{name}");
            rig.close().await;
        });
    }
}

/// Deleting and copying a new build takes a moment.
#[tokio::test(flavor = "multi_thread")]
async fn trust_survives_replacing_a_folder_by_hand() {
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        write_page_only(&tool_folder(base.path()));
        let rig = Rig::open(base.path(), Vec::new()).await;
        rig.registry.set_trusted("meter", true).unwrap();
        rig.settle().await;
        for _ in 0..2 {
            std::fs::remove_dir_all(tool_folder(base.path())).unwrap();
            rig.settle().await;
            rig.registry.forget_vanished(Instant::now() + GRACE / 2);
            write_page_only(&tool_folder(base.path()));
            rig.settle().await;
            // The next absence starts counting anew.
            rig.registry.forget_vanished(Instant::now() + GRACE * 2);
            assert_eq!(rig.view().await["trusted"], true);
        }
        rig.close().await;
    });
}

/// A local build that lacks what its page requires does not stay.
#[tokio::test(flavor = "multi_thread")]
async fn a_local_build_that_lacks_something_gives_the_old_version_back() {
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        let folder = tool_folder(base.path());
        write_tool(&folder, b"official", "");
        record(base.path(), OFFICIAL, false);
        let official = digest(&folder);
        let rig = Rig::open(base.path(), Vec::new()).await;
        *rig.page_requires.lock() = "[[requires]]\nid='field:vosu.play'\nversion='*'\n";
        rig.import(b"local", true, true).await.unwrap();
        assert_eq!(rig.state().await, "running");
        let local = digest(&folder);
        assert_ne!(local, official);
        *rig.page_requires.lock() = "[[requires]]\nid='action:acme.absent.run'\nversion='^1.0.0'\n";
        for approve in [true, false] {
            let error = rig.import(b"lacking", approve, false).await.unwrap_err();
            assert!(error.contains("acme.absent"), "{error}");
            assert_eq!(digest(&folder), local);
            assert_eq!(rig.state().await, "running", "{}", rig.view().await);
        }
        rig.close().await;
    });
}

/// Its provider may also go later, or its manifest change by hand. That is its
/// own problem, not every other package's.
#[tokio::test(flavor = "multi_thread")]
async fn a_local_build_that_lacks_something_can_be_uninstalled() {
    use crate::catalog::{
        install::InstalledKind,
        installed::{InstalledGraph, plan_removal},
        resolver::BuiltinProviders,
    };
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        let folder = tool_folder(base.path());
        let needs = "[[backend.requires]]\nid='action:acme.other.run'\nversion='^1.0.0'";
        write_tool(&folder, b"local", needs);
        record(base.path(), OFFICIAL, false);
        let rig = Rig::open(base.path(), Vec::new()).await;
        let manifest = folder.join("manifest.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        let absent = "[[requires]]\nid='action:acme.absent.run'\nversion='^1.0.0'\n[ui]";
        std::fs::write(&manifest, text.replacen("[ui]", absent, 1)).unwrap();
        let plan = || {
            let installed = rig.installed();
            let graph = InstalledGraph::read(installed.layout(), &installed.snapshot()).unwrap();
            let source = SourceIdentity::parse(OFFICIAL).unwrap().identity;
            let builtins = BuiltinProviders::default();
            plan_removal(&graph, &builtins, InstalledKind::Tool, "meter", &source)
        };
        // A plan checked what a catalog version requires, so there it matters.
        assert!(plan().is_err());
        rig.installed().set_local_build("meter", true).unwrap();
        assert_eq!(plan().unwrap().removals.len(), 1);
        rig.close().await;
    });
}

/// An approval, and trust alone, cover the page that was shown. One that asks
/// for more meanwhile must be shown again.
#[tokio::test(flavor = "multi_thread")]
async fn a_review_covers_the_page_that_was_shown() {
    bounded!(async {
        let base = tempfile::tempdir().unwrap();
        let folder = tool_folder(base.path());
        write_tool(&folder, b"one", "");
        let rig = Rig::open(base.path(), Vec::new()).await;
        let ask_more = || {
            let manifest = folder.join("manifest.toml");
            let text = std::fs::read_to_string(&manifest).unwrap();
            let more = "[[optional]]\nid='field:vosu.play'\nversion='*'\n[ui]";
            std::fs::write(&manifest, text.replacen("[ui]", more, 1)).unwrap();
        };
        let body = |view: &Value| {
            let shown = &view["backend"]["approval"];
            json!({"manifest_sha256": view["manifest_sha256"],
                "backend_sha256": shown["backend_sha256"],
                "library_sha256": shown["library_sha256"]})
        };
        let shown = rig.view().await;
        ask_more();
        // Before and after vosu itself has noticed.
        for _ in 0..2 {
            let (status, answer) = rig
                .send(Method::POST, "/meter/backend/approval", body(&shown))
                .await;
            assert_eq!(
                (status, &answer["code"]),
                (StatusCode::CONFLICT, &json!("approval_stale"))
            );
            rig.settle().await;
        }
        assert_eq!(rig.view().await["trusted"], false);
        rig.approve().await;
        assert_eq!(rig.state().await, "running");

        rig.registry.set_trusted("meter", false).unwrap();
        write_page_only(&folder);
        rig.settle().await;
        let shown = rig.view().await;
        ask_more();
        rig.settle().await;
        let trust = |view: &Value| json!({"manifest_sha256": view["manifest_sha256"]});
        let (status, _) = rig.send(Method::POST, "/meter/trust", trust(&shown)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let shown = rig.view().await;
        assert_eq!(shown["trusted"], false);
        let (status, _) = rig.send(Method::POST, "/meter/trust", trust(&shown)).await;
        assert_eq!(status, StatusCode::OK);
        rig.close().await;
    });
}

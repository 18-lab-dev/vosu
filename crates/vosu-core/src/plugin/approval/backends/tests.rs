//! The start check of a tool's backend: every file, every source, every start.
use std::path::Path;

use super::super::tests::{Approved, failure_code, gated_host, wait_phase};
use super::*;
use crate::identity::{PluginInstanceId, ToolPackageIdentity};
use crate::plugin::backend::BackendDigests;
use crate::plugin::execution::{Execution, LossCause};
use crate::plugin::process::supervisor::ProcessPhase;
use crate::plugin::test_support::write_backend_package;
use crate::plugin::{BackendSource, LoadedPlugin, PluginHost, ValidationSnapshot, load_backend};

const OFFICIAL: &str = "18-lab-dev/vosu-tools";
const ID: PluginInstanceId = PluginInstanceId(31);

fn write_tool(folder: &Path, library: &[u8], extra: &str) {
    write_backend_package(folder, "meter", "meter.bin", library, extra).unwrap();
}

fn load(folder: &Path, source: BackendSource<'_>) -> LoadedPlugin {
    load_backend(
        &semver::Version::parse("2.0.0-alpha.3").unwrap(),
        &ValidationSnapshot::default(),
        folder,
        &ToolPackageIdentity::new("meter"),
        source,
    )
    .unwrap()
}

fn installed(source: &str) -> BackendSource<'_> {
    BackendSource::Installed {
        source,
        fixture: false,
        official: source == OFFICIAL,
    }
}

fn process(loaded: &LoadedPlugin) -> &ProcessPackage {
    match loaded.execution() {
        Execution::Process(package) => package,
        Execution::Local(_) => panic!("a backend always runs in its own process"),
    }
}

fn approval(loaded: &LoadedPlugin) -> BackendApproval {
    let backend = process(loaded).backend().unwrap();
    backend
        .digests()
        .approval(backend.tool_id(), backend.origin().clone())
}

fn check(store: &ApprovalStore, loaded: &LoadedPlugin) -> Result<(), String> {
    store
        .check(&loaded.manifest().id, process(loaded))
        .map(|digest| {
            let backend = process(loaded).backend().unwrap();
            assert_eq!(digest, backend.digests().library_sha256);
        })
        .map_err(|failure| {
            assert_eq!(failure.stage, StartupStage::Approval);
            failure.code
        })
}

/// The catalog's answer about the one installed tool.
struct Catalog(Mutex<Option<RecordedBackend>>);

impl InstalledApprovals for Catalog {
    fn check(&self, _: &str, _: &Provenance, _: Digests) -> Result<(), StartupFailure> {
        panic!("a tool's backend was checked as a plugin");
    }
    fn backend(&self, tool_id: &str) -> Result<RecordedBackend, StartupFailure> {
        assert_eq!(tool_id, "meter");
        let recorded = self.0.lock().unwrap().clone();
        recorded.ok_or_else(|| approval_failure("approval_changed", "not installed"))
    }
}

/// The record the installer writes for `loaded`.
fn recorded(loaded: &LoadedPlugin, trusted: bool) -> RecordedBackend {
    let backend = process(loaded).backend().unwrap();
    RecordedBackend {
        origin: backend.origin().clone(),
        digests: backend.digests(),
        approval: None,
        trusted,
    }
}

struct Rig {
    // Dropped in this order: the host's tasks need the runtime.
    host: Arc<PluginHost>,
    approved: Arc<Approved>,
    store: Arc<ApprovalStore>,
    catalog: Arc<Catalog>,
    root: tempfile::TempDir,
    _logs: tempfile::TempDir,
    _runtime: tokio::runtime::Runtime,
}

impl Rig {
    fn new() -> Self {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(ApprovalStore::open(&root.path().join("config")));
        let catalog = Arc::new(Catalog(Mutex::new(None)));
        let authority: Arc<dyn InstalledApprovals> = catalog.clone();
        store.attach_catalog(Arc::downgrade(&authority));
        let (logs, host, approved) = {
            let _enter = runtime.enter();
            gated_host(&runtime, &store)
        };
        Self {
            host,
            approved,
            store,
            catalog,
            root,
            _logs: logs,
            _runtime: runtime,
        }
    }

    fn folder(&self) -> PathBuf {
        self.root.path().join("meter")
    }

    fn launches(&self) -> usize {
        self.approved.inner.launches().len()
    }

    /// Writes and loads the tool, and authorizes exactly these files.
    fn authorized(&self, source: BackendSource<'_>) -> LoadedPlugin {
        write_tool(&self.folder(), b"library", "");
        let loaded = load(&self.folder(), source);
        match source {
            BackendSource::Local => self.store.approve_backend(approval(&loaded)).unwrap(),
            // Official: running it needs no approval at all.
            BackendSource::Installed { .. } => {
                *self.catalog.0.lock().unwrap() = Some(recorded(&loaded, true));
            }
        }
        loaded
    }

    fn start(&self, loaded: &LoadedPlugin) {
        self.host
            .create_instance(ID, loaded, self.root.path().join("data"), None)
            .unwrap();
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.host.destroy_all(std::time::Duration::from_secs(5));
    }
}

/// What a change does to the tool folder, how to undo it, and the refusal.
type Change = (&'static str, fn(&Path), fn(&Path), Option<&'static str>);

fn put(folder: &Path, path: &str, bytes: &[u8]) {
    std::fs::write(folder.join(path), bytes).unwrap();
}
fn remove(folder: &Path, path: &str) {
    std::fs::remove_file(folder.join(path)).unwrap();
}

const CHANGES: &[Change] = &[
    (
        "changed library",
        |folder| put(folder, "backend/lib/meter.bin", b"LIBRARY"),
        |folder| put(folder, "backend/lib/meter.bin", b"library"),
        Some(BACKEND_CHANGED),
    ),
    (
        "changed schema",
        |folder| put(folder, "backend/schemas/result.json", b"{} "),
        |folder| put(folder, "backend/schemas/result.json", b"true"),
        Some(BACKEND_CHANGED),
    ),
    (
        "added file",
        |folder| put(folder, "backend/lib/extra.bin", b""),
        |folder| remove(folder, "backend/lib/extra.bin"),
        Some(BACKEND_CHANGED),
    ),
    (
        "removed library",
        |folder| remove(folder, "backend/lib/meter.bin"),
        |folder| put(folder, "backend/lib/meter.bin", b"library"),
        Some(BACKEND_UNVERIFIED),
    ),
    #[cfg(unix)]
    (
        "new link to an unchanged file",
        |folder| {
            std::os::unix::fs::symlink("meter.bin", folder.join("backend/lib/alias.bin")).unwrap();
        },
        |folder| remove(folder, "backend/lib/alias.bin"),
        Some(BACKEND_UNVERIFIED),
    ),
    #[cfg(unix)]
    (
        "new link to a folder outside",
        |folder| std::os::unix::fs::symlink("/", folder.join("backend/outside")).unwrap(),
        |folder| remove(folder, "backend/outside"),
        Some(BACKEND_UNVERIFIED),
    ),
    // The page is not native code.
    (
        "changed page",
        |folder| put(folder, "web/index.html", b"other page"),
        |folder| put(folder, "web/index.html", b"<!doctype html>"),
        None,
    ),
];

#[test]
fn any_change_in_the_backend_folder_stops_the_next_start_for_every_source() {
    for source in [BackendSource::Local, installed(OFFICIAL)] {
        let rig = Rig::new();
        let loaded = rig.authorized(source);
        rig.start(&loaded);
        let mut launches = 1;
        for (what, change, undo, refusal) in CHANGES {
            change(&rig.folder());
            let restarted = rig.host.restart_process_instance(ID);
            if let Some(code) = refusal {
                assert!(restarted.is_err(), "{source:?}: {what}");
                assert_eq!(failure_code(&rig.host, ID), *code, "{source:?}: {what}");
            } else {
                restarted.unwrap();
                launches += 1;
            }
            assert_eq!(rig.launches(), launches, "{source:?}: {what}");
            // Only that change was the reason.
            undo(&rig.folder());
            rig.host.restart_process_instance(ID).unwrap();
            launches += 1;
            assert_eq!(rig.launches(), launches, "{source:?}: undo {what}");
        }
    }
}

#[test]
fn a_running_backend_may_publish_nothing() {
    use crate::state::{Permit, Pointer, PublisherGrant};
    let rig = Rig::new();
    let loaded = rig.authorized(installed(OFFICIAL));
    rig.start(&loaded);
    let grant = PublisherGrant::nothing(&loaded.manifest().id);
    assert!(!grant.provides_own_namespace());
    let field = Pointer::parse("/value").unwrap();
    assert_eq!(grant.permits("tool.meter", &field), Permit::Foreign);
    assert_eq!(grant.permits("vosu.chart", &field), Permit::Uncovered);
    assert!(grant.covered_core_namespaces().is_empty());
}

#[test]
fn an_automatic_restart_checks_the_files_again() {
    for source in [BackendSource::Local, installed(OFFICIAL)] {
        let rig = Rig::new();
        let loaded = rig.authorized(source);
        rig.start(&loaded);
        let lose = |launch: usize| {
            rig.approved.inner.launches()[launch]
                .loss
                .report(LossCause::ProcessExited { status: Some(1) });
        };
        // Unchanged files do restart by themselves.
        lose(0);
        let bound = std::time::Duration::from_secs(10);
        assert_eq!(rig.approved.inner.wait_launches(2, bound), 2);
        wait_phase(&rig.host, ID, |phase| *phase == ProcessPhase::Running);

        put(&rig.folder(), "backend/lib/extra.bin", b"");
        lose(1);
        wait_phase(&rig.host, ID, |phase| *phase == ProcessPhase::Failed);
        assert_eq!(failure_code(&rig.host, ID), BACKEND_CHANGED, "{source:?}");
        assert_eq!(rig.launches(), 2, "{source:?}");
        // The refusal is final, not another crash to retry.
        assert_eq!(rig.host.process_status(ID).unwrap().crash_events, 2);
    }
}

#[test]
fn a_local_backend_starts_only_with_its_own_latest_approval() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("meter");
    let store = ApprovalStore::open(root.path());
    write_tool(&folder, b"first", "");
    let first = load(&folder, BackendSource::Local);
    assert_eq!(check(&store, &first), Err("approval_required".into()));

    // A plugin's record for the same id, folder and files is worth nothing.
    let package = process(&first);
    let digests = Digests::of(package).unwrap();
    let id = &first.manifest().id;
    store
        .approve(digests.record(id, Provenance::of(package)))
        .unwrap();
    assert_eq!(check(&store, &first), Err("approval_required".into()));
    assert!(store.check_digests(id, package, digests).is_err());

    store.approve_backend(approval(&first)).unwrap();
    assert_eq!(check(&store, &first), Ok(()));
    assert_eq!(check(&ApprovalStore::open(root.path()), &first), Ok(()));

    // The same files in another folder are another package.
    let copy = root.path().join("copy");
    write_tool(&copy, b"first", "");
    let copy = load(&copy, BackendSource::Local);
    assert_eq!(check(&store, &copy), Err("approval_changed".into()));

    write_tool(&folder, b"second", "");
    assert_eq!(check(&store, &first), Err(BACKEND_CHANGED.into()));
    let second = load(&folder, BackendSource::Local);
    assert_eq!(check(&store, &second), Err("approval_changed".into()));
    store.approve_backend(approval(&second)).unwrap();
    assert_eq!(check(&store, &second), Ok(()));

    // Approving the second forgot the first: going back asks again. So does
    // approving new files while the old package is still the loaded one.
    assert_eq!(check(&store, &first), Err(BACKEND_CHANGED.into()));
    write_tool(&folder, b"first", "");
    assert_eq!(check(&store, &first), Err("approval_changed".into()));

    store.approve_backend(approval(&first)).unwrap();
    assert!(store.revoke_backend("meter").unwrap());
    assert!(!store.revoke_backend("meter").unwrap());
    assert_eq!(check(&store, &first), Err("approval_required".into()));
}

#[test]
fn a_folder_grant_compares_the_backends_permissions_not_the_pages() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("meter");
    let store = ApprovalStore::open(root.path());
    write_tool(&folder, b"first", "");
    let first = load(&folder, BackendSource::Local);
    store.approve_backend(approval(&first)).unwrap();
    store
        .approve_folder(&first.manifest().id, process(&first))
        .unwrap();
    let store = ApprovalStore::open(root.path());
    assert_eq!(check(&store, &first), Ok(()));

    // A rebuild with a new version and more page permissions.
    let rewrite = |extra: &str| {
        write_tool(&folder, b"rebuilt", extra);
        let manifest = folder.join("manifest.toml");
        let text = std::fs::read_to_string(&manifest)
            .unwrap()
            .replace("version='1.0.0'\nhost", "version='1.1.0'\nhost")
            .replace(
                "[ui]",
                "[[optional]]\nid='resource:skin'\nversion='^1.0.0'\n[ui]",
            );
        std::fs::write(&manifest, text).unwrap();
        load(&folder, BackendSource::Local)
    };
    assert_eq!(check(&store, &rewrite("")), Ok(()));

    let wider = rewrite("[[backend.optional]]\nid='resource:skin'\nversion='^1.0.0'");
    assert_eq!(check(&store, &wider), Err("approval_changed".into()));
    let namespaces = rewrite("[backend.linux]\nuser_namespaces=true");
    assert_eq!(check(&store, &namespaces), Err("approval_changed".into()));

    // The grant replaced the digest approval; an approval replaces the grant.
    let plain = rewrite("");
    store.approve_backend(approval(&plain)).unwrap();
    write_tool(&folder, b"third", "");
    let third = load(&folder, BackendSource::Local);
    assert_eq!(check(&store, &third), Err("approval_changed".into()));
}

#[test]
fn an_installed_backend_must_equal_its_record_and_its_source_decides_approval() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("meter");
    write_tool(&folder, b"library", "");
    let official = load(&folder, installed(OFFICIAL));
    let user = load(&folder, installed("alice/tools"));
    let local = load(&folder, BackendSource::Local);

    // Without a catalog nothing vouches for an installed package.
    let store = ApprovalStore::open(root.path());
    assert_eq!(check(&store, &official), Err("approvals_unreadable".into()));

    let catalog = Arc::new(Catalog(Mutex::new(None)));
    let authority: Arc<dyn InstalledApprovals> = catalog.clone();
    store.attach_catalog(Arc::downgrade(&authority));
    let set = |record: RecordedBackend| *catalog.0.lock().unwrap() = Some(record);
    assert_eq!(check(&store, &official), Err("approval_changed".into()));

    set(recorded(&official, true));
    assert_eq!(check(&store, &official), Ok(()));
    // A local package never runs on the catalog record's trust, and an
    // installed one never on the record of another source.
    assert_eq!(check(&store, &local), Err("approval_required".into()));
    assert_eq!(check(&store, &user), Err(BACKEND_CHANGED.into()));

    // The files match what was loaded, but not what was installed.
    for other in [
        BackendDigests {
            backend_sha256: Sha256Digest([1; 32]),
            ..recorded(&official, true).digests
        },
        BackendDigests {
            library_sha256: Sha256Digest([1; 32]),
            ..recorded(&official, true).digests
        },
    ] {
        set(RecordedBackend {
            digests: other,
            ..recorded(&official, true)
        });
        assert_eq!(check(&store, &official), Err(BACKEND_CHANGED.into()));
    }

    set(recorded(&user, false));
    assert_eq!(check(&store, &user), Err("approval_required".into()));
    // Not even with a local approval of the same files.
    store.approve_backend(approval(&local)).unwrap();
    assert_eq!(check(&store, &user), Err("approval_required".into()));
    set(RecordedBackend {
        approval: Some(approval(&official)),
        ..recorded(&user, false)
    });
    assert_eq!(check(&store, &user), Err("approval_changed".into()));
    set(RecordedBackend {
        approval: Some(approval(&user)),
        ..recorded(&user, false)
    });
    assert_eq!(check(&store, &user), Ok(()));
    assert!(
        store.approve_backend(approval(&user)).is_err(),
        "approvals.json never holds a catalog approval"
    );

    write_tool(&folder, b"library", "[backend.linux]\nuser_namespaces=true");
    let namespaces = load(&folder, installed(OFFICIAL));
    set(recorded(&namespaces, true));
    let expected = if cfg!(target_os = "linux") {
        Err("approval_required".into())
    } else {
        Ok(())
    };
    assert_eq!(check(&store, &namespaces), expected);
    set(RecordedBackend {
        approval: Some(approval(&namespaces)),
        ..recorded(&namespaces, true)
    });
    assert_eq!(check(&store, &namespaces), Ok(()));
}

#[test]
fn a_replaced_folder_loses_its_approval_until_it_is_restored() {
    let root = tempfile::tempdir().unwrap();
    let staging = root.path().join("staging");
    write_tool(&staging, b"library", "");
    let mut loaded = load(&staging, BackendSource::Local);
    // An import validates in staging and then moves the folder.
    let folder = root.path().canonicalize().unwrap().join("meter");
    std::fs::rename(&staging, &folder).unwrap();
    loaded.rebase_process(folder.clone()).unwrap();
    let package = process(&loaded);
    assert_eq!(package.folder(), folder);
    assert_eq!(package.library(), folder.join("backend/lib/meter.bin"));
    assert_eq!(
        approval(&loaded),
        approval(&load(&folder, BackendSource::Local))
    );

    let store = ApprovalStore::open(root.path());
    store.approve_backend(approval(&loaded)).unwrap();
    assert_eq!(check(&store, &loaded), Ok(()));
    let revoked = store.revoke_package_directory(&folder).unwrap();
    assert_eq!(check(&store, &loaded), Err("approval_required".into()));
    store.restore_revoked(revoked).unwrap();
    assert_eq!(check(&store, &loaded), Ok(()));
}

/// A vosu from before backends cannot read a file with a `backends` list, so
/// the last one without it is kept, plugin approvals included.
#[test]
fn the_approvals_from_before_the_first_backend_stay_readable_by_an_older_vosu() {
    let rig = Rig::new();
    let plugin = |id: &str| {
        Digests {
            manifest_sha256: Sha256Digest([1; 32]),
            library_sha256: Sha256Digest([2; 32]),
        }
        .record(id, Provenance::Development { path: "/p".into() })
    };
    let files = rig.store.path().parent().unwrap().to_owned();
    let read = |name: &str| -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(files.join(name)).unwrap()).unwrap()
    };
    let kept = files.join("approvals.before-tool-backends.json");
    rig.store.approve(plugin("acme.one")).unwrap();
    assert!(!kept.exists());

    write_tool(rig.root.path(), b"one", "");
    let loaded = load(rig.root.path(), BackendSource::Local);
    rig.store.approve_backend(approval(&loaded)).unwrap();
    let before = read("approvals.before-tool-backends.json");
    // Exactly the members that version knows.
    assert_eq!(before.as_object().unwrap().len(), 2);
    assert_eq!(before["version"], 1);
    assert_eq!(before["approvals"][0]["id"], "acme.one");
    assert!(read("approvals.json")["backends"].is_array());

    // Later changes do not touch it.
    rig.store.approve(plugin("acme.two")).unwrap();
    rig.store.approve_backend(approval(&loaded)).unwrap();
    assert_eq!(read("approvals.before-tool-backends.json"), before);
}

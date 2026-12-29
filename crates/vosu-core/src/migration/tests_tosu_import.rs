//! tosu's folders must survive every outcome of the import unchanged, vosu's own
//! files win, and nothing the user deleted comes back.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::time::{Duration, SystemTime};

use proptest::prelude::*;
use tempfile::TempDir;

use super::*;
use crate::migration::tests::real_schemas;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    /// Unwinds past all cleanup, as the end of the process would.
    Crash,
    DiskFull,
}

thread_local! {
    /// Writes left until the fault, which then stays for a full disk.
    static FAULT: Cell<Option<(usize, Fault)>> = const { Cell::new(None) };
    static STRUCK: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn fault() -> io::Result<()> {
    match FAULT.get() {
        Some((0, Fault::Crash)) => {
            FAULT.set(None);
            STRUCK.set(true);
            resume_unwind(Box::new("injected crash"))
        }
        Some((0, Fault::DiskFull)) => {
            STRUCK.set(true);
            Err(io::ErrorKind::StorageFull.into())
        }
        Some((left, fault)) => {
            FAULT.set(Some((left - 1, fault)));
            Ok(())
        }
        None => Ok(()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Content {
    Directory,
    File(Vec<u8>),
    Link(PathBuf),
}

/// Content, mode and modification time of everything below a folder.
type Tree = BTreeMap<PathBuf, (Content, u32, SystemTime)>;

fn tree(root: &Path) -> Tree {
    fn visit(root: &Path, path: &Path, tree: &mut Tree) {
        let metadata = fs::symlink_metadata(path).unwrap();
        let content = if metadata.is_dir() {
            for entry in fs::read_dir(path).unwrap() {
                visit(root, &entry.unwrap().path(), tree);
            }
            Content::Directory
        } else if metadata.is_symlink() {
            Content::Link(fs::read_link(path).unwrap())
        } else {
            Content::File(fs::read(path).unwrap())
        };
        let name = path.strip_prefix(root).unwrap().to_owned();
        tree.insert(
            name,
            (content, metadata.mode(), metadata.modified().unwrap()),
        );
    }
    let mut tree = Tree::new();
    if root.exists() {
        visit(root, root, &mut tree);
    }
    tree
}

fn contents(root: &Path) -> BTreeMap<PathBuf, Content> {
    tree(root)
        .into_iter()
        .map(|(path, (content, ..))| (path, content))
        .collect()
}

struct Home(TempDir);

impl Home {
    fn new() -> Self {
        let home = Self(tempfile::tempdir().unwrap());
        for root in ["config", "data", "cache"] {
            fs::create_dir_all(home.path(root).join("vosu")).unwrap();
        }
        home
    }

    fn with_tosu() -> Self {
        let home = Self::new();
        home.write("config/tosu/tosu.env", "SERVER_PORT=24123\nPOLL_RATE=222\n");
        home.write("config/tosu/settings/one.values.json", "{\"a\":1}");
        home.write("data/tosu/static/one/index.html", "one");
        home.write("data/tosu/static/one/js/app.js", "app");
        home.write("data/tosu/static/two/index.html", "two");
        home
    }

    fn path(&self, path: &str) -> PathBuf {
        self.0.path().join(path)
    }

    fn write(&self, path: &str, content: &str) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.path(path)).unwrap()
    }

    fn exists(&self, path: &str) -> bool {
        self.path(path).symlink_metadata().is_ok()
    }

    fn roots(&self) -> TosuImportRoots {
        TosuImportRoots::new(
            &self.path("config/vosu"),
            &self.path("data/vosu"),
            &self.path("cache/vosu"),
            self.0.path(),
        )
    }

    fn start(&self) -> ImportReport {
        import_from_tosu(&self.roots(), &real_schemas())
    }

    /// One start with a fault after `writes` writes. `None` if it did not get
    /// that far, otherwise the warning, which a crash cannot give.
    fn start_with(&self, writes: usize, fault: Fault) -> Option<Option<String>> {
        FAULT.set(Some((writes, fault)));
        STRUCK.set(false);
        let result = catch_unwind(AssertUnwindSafe(|| self.start()));
        FAULT.set(None);
        STRUCK
            .get()
            .then(|| result.ok().and_then(|report| report.warning))
    }

    fn tosu(&self) -> [Tree; 3] {
        ["config/tosu", "data/tosu", "cache/tosu"].map(|root| tree(&self.path(root)))
    }

    fn vosu(&self) -> [Tree; 2] {
        ["config/vosu", "data/vosu"].map(|root| tree(&self.path(root)))
    }

    fn vosu_contents(&self) -> [BTreeMap<PathBuf, Content>; 2] {
        ["config/vosu", "data/vosu"].map(|root| contents(&self.path(root)))
    }
}

#[test]
fn copies_settings_and_overlays_once_and_leaves_tosu_alone() {
    let home = Home::with_tosu();
    home.write("data/tosu/logs/latest.log", "log");
    home.write("cache/tosu/offsets.json", "{}");
    let tosu = home.tosu();

    let report = home.start();

    assert!(report.info.unwrap().contains("overlays: 2"));
    assert_eq!(report.warning, None);
    assert_eq!(
        home.read("config/vosu/tosu.env"),
        "SERVER_PORT=24123\nPOLL_RATE=222\n"
    );
    assert_eq!(
        home.read("config/vosu/settings/one.values.json"),
        "{\"a\":1}"
    );
    assert_eq!(home.read("data/vosu/static/one/js/app.js"), "app");
    assert!(!home.exists("data/vosu/logs"));
    assert!(tree(&home.path("cache/vosu")).len() == 1);
    assert_eq!(home.tosu(), tosu);

    // The user deletes an overlay and a setting; tosu gets a new overlay.
    fs::remove_dir_all(home.path("data/vosu/static/one")).unwrap();
    fs::remove_file(home.path("config/vosu/settings/one.values.json")).unwrap();
    fs::remove_file(home.path("config/vosu/tosu.env")).unwrap();
    home.write("data/tosu/static/three/index.html", "three");
    let vosu = home.vosu();
    assert_eq!(home.start(), ImportReport::default());
    assert_eq!(home.vosu(), vosu);
}

#[test]
fn an_existing_installation_gets_nothing() {
    for own in [
        "config/vosu/vosu.toml",
        "config/vosu/plugins/settings.json",
        "config/vosu/settings/own.settings.values.toml",
        "data/vosu/static/own/index.html",
        "data/vosu/resource-secret",
    ] {
        let home = Home::with_tosu();
        home.write(own, "own");
        let (tosu, vosu) = (home.tosu(), home.vosu());
        assert_eq!(home.start(), ImportReport::default(), "{own}");
        assert_eq!(home.vosu(), vosu, "{own}");
        assert_eq!(home.tosu(), tosu, "{own}");
    }
}

#[test]
fn folders_logs_and_an_alpha_are_not_an_installation() {
    let home = Home::with_tosu();
    home.write("config/vosu/prerelease/vosu.toml", "alpha");
    home.write("config/vosu/broker.json", "{}");
    home.write("data/vosu/prerelease/static/alpha/index.html", "alpha");
    home.write("data/vosu/logs/latest.log", "log");
    fs::create_dir_all(home.path("data/vosu/static")).unwrap();
    fs::create_dir_all(home.path("config/vosu/plugins/empty")).unwrap();
    assert!(home.start().info.is_some());
    assert_eq!(home.read("data/vosu/static/two/index.html"), "two");
    assert_eq!(home.read("data/vosu/logs/latest.log"), "log");
}

#[test]
fn without_tosu_nothing_is_written() {
    let home = Home::new();
    let vosu = home.vosu();
    assert_eq!(home.start(), ImportReport::default());
    assert_eq!(home.vosu(), vosu);
}

#[test]
fn a_crash_at_any_write_is_finished_by_the_next_start() {
    let complete = Home::with_tosu();
    complete.start();
    for writes in 0.. {
        let home = Home::with_tosu();
        let tosu = home.tosu();
        let crashed = home.start_with(writes, Fault::Crash);
        assert_eq!(home.tosu(), tosu, "crash at write {writes}");
        assert_eq!(home.start().warning, None, "crash at write {writes}");
        assert_eq!(
            home.vosu_contents(),
            complete.vosu_contents(),
            "crash at write {writes}"
        );
        assert_eq!(home.tosu(), tosu, "crash at write {writes}");
        if crashed.is_none() {
            assert!(writes > 15, "only {writes} writes were interrupted");
            break;
        }
    }
}

#[test]
fn a_full_disk_is_reported_and_leaves_no_half_copy() {
    let complete = Home::with_tosu();
    complete.start();
    for writes in 0.. {
        let home = Home::with_tosu();
        let tosu = home.tosu();
        let struck = home.start_with(writes, Fault::DiskFull);
        assert_eq!(home.tosu(), tosu, "full at write {writes}");
        let Some(warning) = struck else {
            break;
        };
        let warning = warning.expect("a failure is reported");
        assert!(
            warning.contains("tosu's own files are unchanged"),
            "{warning}"
        );
        // What is there is complete.
        for root in ["config/vosu/settings", "data/vosu/static"] {
            let whole = contents(&complete.path(root));
            for (path, content) in contents(&home.path(root)) {
                assert_eq!(whole.get(&path), Some(&content), "full at write {writes}");
            }
        }
        assert_eq!(home.start().warning, None, "full at write {writes}");
        assert_eq!(
            home.vosu_contents(),
            complete.vosu_contents(),
            "full at write {writes}"
        );
    }
}

#[test]
fn an_unreadable_overlay_is_named_and_does_not_hold_up_the_settings() {
    // SAFETY: `geteuid` has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        return; // root reads everything
    }
    let home = Home::with_tosu();
    let secret = home.path("data/tosu/static/one/index.html");
    fs::set_permissions(&secret, Permissions::from_mode(0o000)).unwrap();

    let warning = home.start().warning.unwrap();
    assert!(warning.contains("static/one/index.html"), "{warning}");
    assert_eq!(
        home.read("config/vosu/settings/one.values.json"),
        "{\"a\":1}"
    );
    assert!(!home.exists("data/vosu/static"));
    assert!(!home.exists("data/vosu/tosu-import.partial"));

    // vosu ran in the meantime, and the user made an overlay of the same name.
    home.write("config/vosu/vosu.toml", "own");
    home.write("data/vosu/static/two/index.html", "own two");
    fs::set_permissions(&secret, Permissions::from_mode(0o600)).unwrap();
    assert_eq!(home.start().warning, None);
    assert_eq!(home.read("data/vosu/static/one/index.html"), "one");
    assert_eq!(home.read("data/vosu/static/two/index.html"), "own two");
}

#[test]
fn settings_vosu_wrote_after_a_failed_import_win() {
    let home = Home::with_tosu();
    // Write 0 is the record, so this fails before anything is staged.
    assert!(home.start_with(1, Fault::DiskFull).is_some());
    home.write("config/vosu/vosu.toml", "SERVER_PORT = 24999\n");
    let warning = home.start().warning.unwrap();
    assert!(warning.contains("tosu.env was not imported"), "{warning}");
    assert!(!home.exists("config/vosu/tosu.env"));
    assert_eq!(home.read("config/vosu/vosu.toml"), "SERVER_PORT = 24999\n");
    assert_eq!(
        home.read("config/vosu/settings/one.values.json"),
        "{\"a\":1}"
    );
}

#[test]
fn settings_vosu_cannot_read_do_not_stop_the_rest() {
    for (env, reason) in [
        ("POLL_RATE=fast\n", "POLL_RATE"),
        ("not a binding\n", "cannot read"),
    ] {
        let home = Home::with_tosu();
        home.write("config/tosu/tosu.env", env);
        let warning = home.start().warning.unwrap();
        assert!(warning.contains(reason), "{warning}");
        assert!(!home.exists("config/vosu/tosu.env"));
        assert_eq!(home.read("data/vosu/static/two/index.html"), "two");
        assert_eq!(home.start(), ImportReport::default());
    }
}

#[test]
fn a_damaged_record_imports_nothing() {
    for record in [
        "",
        "{",
        "{\"version\":9,\"settings\":\"pending\",\"overlays\":\"pending\"}",
    ] {
        let home = Home::with_tosu();
        home.write("config/vosu/tosu-import.json", record);
        let vosu = home.vosu();
        assert!(home.start().warning.is_some());
        assert_eq!(home.vosu(), vosu);
    }
}

#[test]
fn overlay_folders_inside_tosu_are_copied_and_no_longer_used() {
    let home = Home::with_tosu();
    let inside = home.path("data/tosu/mine");
    home.write("data/tosu/mine/three/index.html", "three");
    symlink(&inside, home.path("alias")).unwrap();
    let missing = home.path("config/tosu/missing");
    for (configured, overlay) in [
        (inside.to_str().unwrap(), Some("three")),
        ("data/tosu/mine", Some("three")),
        ("./config/../data/tosu/mine", Some("three")),
        ("alias", Some("three")),
        (missing.to_str().unwrap(), None),
        ("./static", Some("two")),
        ("", Some("two")),
    ] {
        let env = format!(
            "SERVER_PORT=1\nexport STATIC_FOLDER_PATH = \"{configured}\"\n# STATIC_FOLDER_PATH\n"
        );
        home.write("config/tosu/tosu.env", &env);
        for root in ["config/vosu", "data/vosu"] {
            fs::remove_dir_all(home.path(root)).unwrap();
            fs::create_dir_all(home.path(root)).unwrap();
        }
        assert_eq!(home.start().warning, None, "{configured}");
        assert_eq!(
            home.read("config/vosu/tosu.env"),
            "SERVER_PORT=1\n# STATIC_FOLDER_PATH\n",
            "{configured}"
        );
        match overlay {
            Some(overlay) => assert_eq!(
                home.read(&format!("data/vosu/static/{overlay}/index.html")),
                overlay
            ),
            None => assert!(!home.exists("data/vosu/static")),
        }
    }
}

#[test]
fn an_overlay_folder_outside_tosu_stays_where_it_is() {
    let home = Home::with_tosu();
    home.write("overlays/mine/index.html", "mine");
    let env = format!("STATIC_FOLDER_PATH={}\n", home.path("overlays").display());
    home.write("config/tosu/tosu.env", &env);
    assert_eq!(home.start().warning, None);
    assert_eq!(home.read("config/vosu/tosu.env"), env);
    assert!(!home.exists("data/vosu/static"));
}

#[test]
fn links_never_lead_from_vosu_into_tosu() {
    let home = Home::with_tosu();
    home.write("project/index.html", "project");
    home.write("dotfiles/linked.json", "{\"linked\":1}");
    home.write("data/tosu/logs/latest.log", "log");
    let overlays = home.path("data/tosu/static");
    let link = |to: PathBuf, name: &str| symlink(to, home.path(name)).unwrap();
    link(home.path("project"), "data/tosu/static/project");
    link("../../../project".into(), "data/tosu/static/relative");
    link(overlays.join("one"), "data/tosu/static/alias");
    link("../one/js".into(), "data/tosu/static/two/js");
    link(home.path("data/tosu/logs"), "data/tosu/static/logs");
    link(home.path("config/tosu/nowhere"), "data/tosu/static/broken");
    link(home.path("gone"), "data/tosu/static/gone");
    link(
        home.path("dotfiles/linked.json"),
        "config/tosu/settings/linked.values.json",
    );
    let tosu = home.tosu();

    let warning = home.start().warning.unwrap();

    assert!(warning.contains("and 1 more"), "{warning}");
    let copied = |name: &str| fs::read_link(home.path("data/vosu/static").join(name)).unwrap();
    assert_eq!(
        copied("project"),
        home.path("project").canonicalize().unwrap()
    );
    assert_eq!(copied("relative"), copied("project"));
    assert_eq!(copied("gone"), home.path("gone"));
    assert!(!home.exists("data/vosu/static/logs"));
    assert!(!home.exists("data/vosu/static/broken"));
    // Links between overlays lead to vosu's copy: changing it leaves tosu alone.
    home.write("data/vosu/static/alias/index.html", "changed");
    home.write("data/vosu/static/two/js/app.js", "changed");
    assert_eq!(home.read("data/vosu/static/one/index.html"), "changed");
    assert_eq!(home.read("data/vosu/static/one/js/app.js"), "changed");
    // vosu's copy of a linked settings file is a file.
    home.write("config/vosu/settings/linked.values.json", "{}");
    assert_eq!(home.read("dotfiles/linked.json"), "{\"linked\":1}");
    assert_eq!(home.tosu(), tosu);
}

#[test]
fn folders_that_are_links_themselves_are_copied() {
    let home = Home::new();
    home.write("dotfiles/tosu/tosu.env", "SERVER_PORT=1\n");
    home.write("dotfiles/tosu/settings/one.values.json", "{}");
    home.write("overlays/one/index.html", "one");
    fs::create_dir_all(home.path("data/tosu")).unwrap();
    symlink(home.path("dotfiles/tosu"), home.path("config/tosu")).unwrap();
    symlink(home.path("overlays"), home.path("data/tosu/static")).unwrap();
    assert_eq!(home.start().warning, None);
    for path in ["config/vosu/settings", "data/vosu/static"] {
        assert!(home.path(path).symlink_metadata().unwrap().is_dir());
    }
    assert_eq!(home.read("data/vosu/static/one/index.html"), "one");
}

#[test]
fn modes_and_times_are_kept_and_special_files_are_left_out() {
    let home = Home::with_tosu();
    let past = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let set = |path: &str, mode| {
        let file = File::open(home.path(path)).unwrap();
        file.set_permissions(Permissions::from_mode(mode)).unwrap();
        file.set_modified(past).unwrap();
    };
    set("data/tosu/static/one/js/app.js", 0o4555);
    set("data/tosu/static/one/js", 0o555);
    let _socket =
        std::os::unix::net::UnixListener::bind(home.path("data/tosu/static/two/socket")).unwrap();

    let warning = home.start().warning.unwrap();

    assert!(warning.contains("two/socket"), "{warning}");
    for (path, mode) in [("one/js/app.js", 0o755), ("one/js", 0o755)] {
        let copy = home.path("data/vosu/static").join(path);
        let metadata = copy.metadata().unwrap();
        assert_eq!(metadata.mode() & 0o7777, mode, "{path}");
        assert_eq!(metadata.modified().unwrap(), past, "{path}");
    }
    // Lets the temporary folder be removed.
    set("data/tosu/static/one/js", 0o755);
}

#[test]
fn two_starts_at_the_same_time_import_once() {
    let home = Home::with_tosu();
    for index in 0..50 {
        home.write(&format!("data/tosu/static/many/{index}.js"), "x");
    }
    let expected = contents(&home.path("data/tosu/static"));
    let reports = std::thread::scope(|scope| {
        [(); 4]
            .map(|()| scope.spawn(|| home.start()))
            .map(|start| start.join().unwrap())
    });
    assert!(reports.iter().all(|report| report.warning.is_none()));
    let imports = reports.iter().filter(|report| report.info.is_some());
    assert_eq!(imports.count(), 1);
    assert_eq!(contents(&home.path("data/vosu/static")), expected);
}

const NAMES: [&str; 4] = ["a", "b", "c", "d"];

fn files() -> impl Strategy<Value = Vec<(usize, Option<usize>, String)>> {
    prop::collection::vec(
        (0..4_usize, prop::option::of(0..4_usize), "[a-z]{0,8}"),
        0..8,
    )
}

/// Writes `<name>/<file>` or, without a second part, `<name>/index.html`.
fn write_overlays(home: &Home, root: &str, files: &[(usize, Option<usize>, String)]) {
    for (name, file, content) in files {
        let file = file.map_or("index.html", |file| NAMES[file]);
        home.write(&format!("{root}/{}/{file}", NAMES[*name]), content);
    }
}

proptest! {
    #![proptest_config(vosu_proptest::vosu_proptest_config())]

    /// A first start that is interrupted anywhere, vosu and the user working in
    /// between, and two more starts.
    #[test]
    fn prop_tosu_is_untouched_vosu_wins_and_deleted_overlays_stay_deleted(
        tosu_files in files(),
        own_files in files(),
        own_first in any::<bool>(),
        writes in 0..60_usize,
        crash in any::<bool>(),
        delete in 0..4_usize,
    ) {
        let home = Home::new();
        home.write("config/tosu/tosu.env", "SERVER_PORT=24123\n");
        write_overlays(&home, "data/tosu/static", &tosu_files);
        if own_first {
            home.write("config/vosu/vosu.toml", "own");
            write_overlays(&home, "data/vosu/static", &own_files);
        }
        let tosu = home.tosu();
        let own = contents(&home.path("data/vosu/static"));

        home.start_with(writes, if crash { Fault::Crash } else { Fault::DiskFull });
        prop_assert_eq!(&home.tosu(), &tosu);
        if own_first {
            prop_assert_eq!(&contents(&home.path("data/vosu/static")), &own);
        }

        let deleted = home.path("data/vosu/static").join(NAMES[delete]);
        let was_deleted = fs::remove_dir_all(&deleted).is_ok();
        if !own_first {
            for (name, file, content) in &own_files {
                if NAMES[*name] != NAMES[delete] {
                    write_overlays(&home, "data/vosu/static", &[(*name, *file, content.clone())]);
                }
            }
        }
        let before = contents(&home.path("data/vosu/static"));

        prop_assert_eq!(home.start().warning, None);
        prop_assert_eq!(&home.tosu(), &tosu);
        let after = contents(&home.path("data/vosu/static"));
        for (path, content) in &before {
            prop_assert_eq!(after.get(path), Some(content), "{} changed", path.display());
        }
        if was_deleted {
            prop_assert!(!deleted.exists(), "a deleted overlay came back");
        }
        // Without a record vosu had state of its own before the import began.
        if home.exists("config/vosu/tosu-import.json") {
            let source = home.path("data/tosu/static");
            for name in NAMES {
                let gone = was_deleted && name == NAMES[delete];
                if !gone && !before.contains_key(Path::new(name)) {
                    prop_assert_eq!(
                        contents(&home.path("data/vosu/static").join(name)),
                        contents(&source.join(name))
                    );
                }
            }
            prop_assert!(!home.exists("data/vosu/tosu-import.partial"));
            prop_assert!(!home.exists("config/vosu/tosu-import.partial"));
        }

        let vosu = home.vosu();
        prop_assert_eq!(home.start(), ImportReport::default());
        prop_assert_eq!(home.vosu(), vosu);
    }
}

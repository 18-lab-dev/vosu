#![cfg_attr(
    test,
    expect(
        clippy::disallowed_methods,
        reason = "fixture packages need plain file writes, not atomic publication"
    )
)]
use super::*;
use semver::Version;
use sha2::{Digest as _, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const LINUX: &str = "x86_64-unknown-linux-gnu";
const WINDOWS: &str = "x86_64-pc-windows-msvc";

fn tool(extra: &str) -> String {
    format!(
        "manifest_version=1\nkind='tool'\nid='beatmap-dl'\nname='Downloader'\nversion='0.3.0'\nhost='>=2.0.0, <3.0.0'\nicon='art/icon.svg'\n{extra}\n[ui]\nroot='web/dist'\n"
    )
}
fn backend(extra: &str) -> String {
    tool("")
        + &format!(
            "[backend]\nroot='backend'\nabi_version=1\nsettings_schema='settings.schema.json'\n\
             [backend.targets.{LINUX}]\nlibrary='lib/dl.so'\n[backend.targets.{WINDOWS}]\nlibrary='lib/dl.dll'\n\
             [[backend.actions]]\nname='queue.add'\ntitle='Queue'\nargs_schema='schemas/a.json'\nresult_schema='schemas/r.json'\nsession='none'\n{extra}"
        )
}
fn parsed(text: &str) -> ToolManifest {
    match PackageManifest::parse(text).unwrap() {
        PackageManifest::Tool(tool) => tool,
        other => panic!("{other:?}"),
    }
}
fn error(text: &str, rule: &str, pointer: &str) {
    let error = PackageManifest::parse(text).unwrap_err();
    assert_eq!(
        (error.rule, error.pointer.as_str()),
        (rule, pointer),
        "{text}"
    );
}
/// A temporary folder; the SDK has no dev-dependencies to borrow one from.
struct Folder(PathBuf);
impl Folder {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("vosu-sdk-backend-{}-{next}", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// One edit to a package folder, with its description.
type Change = (&'static str, fn(&Path));

/// A package folder with a file of its own beside the backend.
fn package() -> Folder {
    let package = Folder::new();
    for (path, text) in [
        ("web/dist/index.html", "page"),
        ("backend/lib/dl.so", "library"),
        ("backend/schemas/a.json", "true"),
        ("backend/schemas/r.json", "false"),
        ("backend/settings.schema.json", "[]"),
    ] {
        write(package.path(), path, text);
    }
    package
}
fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}
fn try_digest(text: &str, root: &Path) -> Result<BackendDigest, BackendDigestError> {
    let tool = parsed(text);
    let backend = tool.backend.as_ref().unwrap();
    backend.digest(root, &tool.shared.id, LINUX)
}
fn digest(text: &str, root: &Path) -> [u8; 32] {
    try_digest(text, root).unwrap().backend_sha256
}

#[test]
fn a_tool_has_a_backend_exactly_when_it_declares_one() {
    let native = PackageManifest::parse(&backend("")).unwrap();
    assert!(matches!(native, PackageManifest::Tool(t) if t.backend.is_some()));
    let web = PackageManifest::parse(&tool("")).unwrap();
    assert!(matches!(web, PackageManifest::Tool(t) if t.backend.is_none()));
}

#[test]
fn page_and_backend_permissions_stay_apart() {
    let private = "id='field:vosu.osu.internal.paths.stable.songs'\nversion='^1.0.0'\n";
    let native = parsed(&backend(&format!("[[backend.requires]]\n{private}")));
    assert!(native.shared.requires.is_empty());
    assert_eq!(native.backend.unwrap().requires.len(), 1);
    // The page never gets the private osu! paths its backend may read.
    error(
        &backend(&format!("[[requires]]\n{private}")),
        "manifest.permission",
        "/requires/0/id",
    );
}

#[test]
fn no_package_can_name_a_backend_or_take_its_identity() {
    let capability = format!(
        "id='action:{}.queue.add'\nversion='*'\n",
        backend_id("beatmap-dl")
    );
    let plugin = |id: &str| {
        format!(
            "manifest_version=1\nkind='plugin'\nid='{id}'\nname='P'\nversion='1.0.0'\nhost='*'\nabi_version=1\nruntime='process'\n"
        )
    };
    for list in ["requires", "optional"] {
        let grant = format!("[[{list}]]\n{capability}");
        let pointer = format!("/{list}/0/id");
        for text in [plugin("acme.other") + &grant, tool("") + &grant] {
            error(&text, "manifest.private-backend", &pointer);
        }
        // Not even another tool's native code.
        error(
            &backend(&format!("[[backend.{list}]]\n{capability}")),
            "manifest.private-backend",
            &format!("/backend/{list}/0/id"),
        );
    }
    let overlay = tool("")
        .replace("kind='tool'", "kind='overlay'")
        .replace("[ui]\nroot='web/dist'\n", "")
        + "[[optional]]\nid='field:tool.beatmap-dl'\nversion='*'\n";
    error(&overlay, "manifest.private-backend", "/optional/0/id");
    error(&plugin("tool.beatmap-dl"), "manifest.id", "/id");
    assert!(PackageManifest::parse(&plugin("tools.acme")).is_ok());
}

#[test]
fn backend_files_stay_out_of_everything_the_page_serves() {
    for root in ["web", "web/dist", "Web/Dist/native", "art", "art/icon.svg"] {
        error(
            &backend("").replace("root='backend'", &format!("root='{root}'")),
            "manifest.backend-root",
            "/backend/root",
        );
    }
    // A shared name prefix is not containment.
    parsed(&backend("").replace("root='backend'", "root='web/dist-native'"));
}

#[test]
fn backend_rejections_name_the_member() {
    let valid = backend("");
    for (from, to, rule, pointer) in [
        (
            "root='backend'",
            "root='../x'",
            "manifest.path",
            "/backend/root",
        ),
        (
            "abi_version=1",
            "abi_version=2",
            "manifest.abi",
            "/backend/abi_version",
        ),
        (
            "settings.schema.json",
            "/etc/x",
            "manifest.path",
            "/backend/settings_schema",
        ),
        (
            "name='queue.add'",
            "name='Queue'",
            "manifest.action",
            "/backend/actions/0/name",
        ),
        (
            "title='Queue'",
            "title=' '",
            "manifest.action",
            "/backend/actions/0/title",
        ),
        (
            "schemas/a.json",
            "../a.json",
            "manifest.action",
            "/backend/actions/0/args_schema",
        ),
        (
            "abi_version=1",
            "abi_version=1\nruntime='in-process'",
            "manifest.shape",
            "",
        ),
        (
            "abi_version=1",
            "abi_version=1\nprovides=[]",
            "manifest.shape",
            "",
        ),
        (
            "session='none'",
            "session='none'\nversion='1.0.0'",
            "manifest.shape",
            "",
        ),
    ] {
        assert!(valid.contains(from), "{from}");
        error(&valid.replace(from, to), rule, pointer);
    }
    let duplicate = valid.split("[[backend.actions]]").nth(1).unwrap();
    error(
        &format!("{valid}[[backend.actions]]{duplicate}"),
        "manifest.duplicate",
        "/backend/actions/1",
    );
}

#[test]
fn backend_requirements_resolve_against_the_same_registrations() {
    let app = Version::new(2, 0, 0);
    let registrations = [Registration {
        kind: PackageKind::Plugin,
        id: "acme.library",
        source: "source",
        official: false,
        builtin: false,
        replaces: &[],
    }];
    let context = ValidationContext {
        application_version: &app,
        source: "source",
        official: false,
        registrations: &registrations,
        namespace_revisions: &[],
    };
    let check = |list: &str, id: &str| {
        PackageManifest::parse(&backend(&format!(
            "[[backend.{list}]]\nid='action:{id}'\nversion='^1'\n"
        )))
        .unwrap()
        .validate_context(&context)
    };
    let supported = |list, id| assert_eq!(check(list, id).unwrap(), HostSupport::Supported);
    supported("requires", "acme.library.list");
    supported("optional", "acme.library.list");
    supported("optional", "acme.missing.list");
    let error = check("requires", "acme.missing.list").unwrap_err();
    assert_eq!(error.rule, "manifest.unknown-namespace");
    assert_eq!(error.pointer, "/backend/requires/0/id");
}

#[test]
fn the_host_loads_a_backend_as_one_process_with_only_its_own_actions() {
    let tool = parsed(&backend(
        "cli=true\n[backend.linux]\nuser_namespaces=true\n[[backend.requires]]\nid='action:vosu.osu.beatmap.import'\nversion='^1.0.0'\n",
    ));
    let host = tool.backend_host().unwrap().manifest;
    assert_eq!(host.id, "tool.beatmap-dl");
    assert_eq!(host.runtime, Runtime::Process);
    assert!(host.linux_user_namespaces());
    assert_eq!(host.requires, tool.backend.as_ref().unwrap().requires);
    assert_eq!(host.targets[LINUX].library, "lib/dl.so");
    assert!(host.actions[0].cli);
    let provides: Vec<_> = host.provides.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(provides, ["action:tool.beatmap-dl.queue.add"]);
    validate_actions(&host.id, &host.actions, &host.provides).unwrap();
}

#[test]
fn the_host_learns_which_actions_the_page_may_call() {
    let hidden = "[[backend.actions]]\nname='skins.import'\ntitle='Import'\nargs_schema='a.json'\nresult_schema='r.json'\nsession='none'\npage=false\n";
    let host = parsed(&backend(&format!("{hidden}cli=true\n")))
        .backend_host()
        .unwrap();
    assert_eq!(host.manifest.actions.len(), 2);
    assert!(host.page_actions.iter().eq(["tool.beatmap-dl.queue.add"]));
    // Neither the page nor the command line: nothing could call it.
    error(
        &backend(hidden),
        "manifest.action",
        "/backend/actions/1/page",
    );
}

#[test]
fn a_new_tool_version_gives_a_backend_no_new_capability_versions() {
    let provides = |text: &str| parsed(text).backend_host().unwrap().manifest.provides;
    let newer = backend("").replace("version='0.3.0'", "version='0.4.0'");
    assert_eq!(provides(&newer), provides(&backend("")));
}

#[test]
fn the_host_range_starts_where_backends_do() {
    let host =
        |range: &str| backend("").replace("host='>=2.0.0, <3.0.0'", &format!("host='{range}'"));
    for range in [
        ">=2.0.0-alpha.3, <3.0.0",
        ">=2.0.0-beta.1",
        "^2.0.0",
        "2.1",
        "=2.0.0-alpha.3",
    ] {
        parsed(&host(range));
    }
    for range in [
        ">=2.0.0-alpha.2, <3.0.0",
        ">2.0.0-alpha.2",
        "=2.0.0-alpha.1",
        ">=1.2.0",
        "<3.0.0",
        "*",
    ] {
        error(&host(range), "manifest.backend-host", "/host");
    }
    // Tools without a backend run on every 2.0 host.
    let web = tool("").replace("host='>=2.0.0, <3.0.0'", "host='*'");
    PackageManifest::parse(&web).unwrap();
}

#[test]
fn a_page_only_release_keeps_the_backend_digest() {
    let package = package();
    let base = digest(&backend(""), package.path());
    let page_only = backend("")
        .replace("version='0.3.0'", "version='0.4.0'")
        .replace("name='Downloader'", "name='Renamed'")
        .replace(
            "[ui]",
            "[[optional]]\nid='field:vosu.play.combo'\nversion='^1.0.0'\n[ui]",
        )
        // The other target's library is not in this target's package.
        .replace("lib/dl.dll", "lib/other.dll");
    write(package.path(), "web/dist/index.html", "new page");
    write(package.path(), "web/dist/app.js", "new script");
    assert_eq!(digest(&page_only, package.path()), base);
}

#[test]
fn every_change_to_the_backend_changes_its_digest() {
    let package = package();
    let base = digest(&backend(""), package.path());
    for text in [
        backend("").replace("beatmap-dl", "other"),
        backend("").replace("title='Queue'", "title='Delete everything'"),
        backend("").replace("session='none'", "session='none'\ncli=true"),
        backend("").replace("session='none'", "session='none'\ncli=true\npage=false"),
        backend("").replace("abi_version=1", "abi_version=1\nconcurrent_dispatch=true"),
        backend("[backend.linux]\nuser_namespaces=true\n"),
        backend("[[backend.optional]]\nid='field:vosu.osu.internal.paths'\nversion='^1'\n"),
    ] {
        assert_ne!(digest(&text, package.path()), base, "{text}");
    }
    let changes: [Change; 3] = [
        ("content", |root| {
            write(root, "backend/schemas/a.json", "{}")
        }),
        ("added file", |root| {
            write(root, "backend/renderer/export.html", "")
        }),
        ("renamed file", |root| {
            let schemas = root.join("backend/schemas");
            fs::rename(schemas.join("a.json"), schemas.join("b.json")).unwrap();
        }),
    ];
    for (what, change) in changes {
        let changed = self::package();
        change(changed.path());
        assert_ne!(digest(&backend(""), changed.path()), base, "{what}");
    }
}

#[test]
fn the_digest_format_is_pinned() {
    let text = tool("")
        + &format!("[backend]\nroot='b'\nabi_version=1\n[backend.targets.{LINUX}]\nlibrary='l'\n");
    let package = Folder::new();
    write(package.path(), "b/l", "hello");
    let library: [u8; 32] = Sha256::digest(b"hello").into();
    let declaration = br#"{"abi_version":1,"concurrent_dispatch":false,"settings_schema":null,"library":"l","linux_user_namespaces":false,"actions":[],"requires":[],"optional":[]}"#;
    let mut input = b"vosu-tool-backend-1\n".to_vec();
    for part in [b"beatmap-dl".as_slice(), LINUX.as_bytes(), declaration] {
        input.extend_from_slice(&(part.len() as u64).to_be_bytes());
        input.extend_from_slice(part);
    }
    for number in [1_u64, 1] {
        input.extend_from_slice(&number.to_be_bytes());
    }
    input.push(b'l');
    input.extend_from_slice(&5_u64.to_be_bytes());
    input.extend_from_slice(&library);
    let actual = try_digest(&text, package.path()).unwrap();
    assert_eq!(
        actual.backend_sha256,
        <[u8; 32]>::from(Sha256::digest(&input))
    );
    assert_eq!(actual.library_sha256, library);
}

#[test]
fn a_digest_needs_the_folder_and_this_targets_library() {
    let package = package();
    let tool = parsed(&backend(""));
    let other = tool
        .backend
        .unwrap()
        .digest(package.path(), "t", "aarch64-apple-darwin");
    assert!(matches!(other, Err(BackendDigestError::Target(_))));
    fs::remove_file(package.path().join("backend/lib/dl.so")).unwrap();
    let missing = try_digest(&backend(""), package.path());
    assert!(matches!(missing, Err(BackendDigestError::Library(_))));
    let empty = Folder::new();
    let absent = try_digest(&backend(""), empty.path());
    assert!(matches!(absent, Err(BackendDigestError::Unsafe(_))));
}

/// Skipping any of these would leave files the approval never covered.
#[cfg(unix)]
#[test]
fn links_special_files_and_unportable_names_refuse_the_backend() {
    use std::ffi::OsStr;
    use std::os::unix::{ffi::OsStrExt, fs::symlink, net::UnixListener};
    let changes: [Change; 7] = [
        ("file link", |b| {
            symlink("dl.so", b.join("lib/helper")).unwrap()
        }),
        ("folder link", |b| {
            symlink("/tmp", b.join("lib/more")).unwrap()
        }),
        ("dangling link", |b| {
            symlink("/nonexistent", b.join("x")).unwrap()
        }),
        ("socket", |b| drop(UnixListener::bind(b.join("s")).unwrap())),
        ("not UTF-8", |b| {
            fs::write(b.join(OsStr::from_bytes(b"\xff")), "").unwrap()
        }),
        ("Windows device", |b| {
            fs::write(b.join("schemas/NUL.json"), "").unwrap()
        }),
        ("backslash", |b| {
            fs::write(b.join("lib\\dl.so"), "").unwrap()
        }),
    ];
    for (what, change) in changes {
        let package = package();
        change(&package.path().join("backend"));
        let result = try_digest(&backend(""), package.path());
        assert!(
            matches!(result, Err(BackendDigestError::Unsafe(_))),
            "{what}: {result:?}"
        );
    }
    // The root itself may not be a link either.
    let package = package();
    fs::rename(package.path().join("backend"), package.path().join("real")).unwrap();
    symlink("real", package.path().join("backend")).unwrap();
    let result = try_digest(&backend(""), package.path());
    assert!(matches!(result, Err(BackendDigestError::Unsafe(_))));
}

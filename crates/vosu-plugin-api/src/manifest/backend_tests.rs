use super::*;
use semver::Version;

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
    match PackageManifest::parse_with_backends(text).unwrap() {
        PackageManifest::Tool(tool) => tool,
        other => panic!("{other:?}"),
    }
}
fn error(text: &str, rule: &str, pointer: &str) {
    let error = PackageManifest::parse_with_backends(text).unwrap_err();
    assert_eq!(
        (error.rule, error.pointer.as_str()),
        (rule, pointer),
        "{text}"
    );
}
fn files() -> Vec<BackendFile<'static>> {
    [
        "lib/dl.so",
        "schemas/r.json",
        "schemas/a.json",
        "settings.schema.json",
    ]
    .into_iter()
    .zip(1..)
    .map(|(path, n)| BackendFile {
        path,
        size: n,
        sha256: [n as u8; 32],
    })
    .collect()
}
fn digest(text: &str, files: &mut [BackendFile<'_>]) -> Vec<u8> {
    let tool = parsed(text);
    let backend = tool.backend.as_ref().unwrap();
    backend.digest_input(&tool.shared.id, LINUX, files).unwrap()
}

#[test]
fn a_host_without_backends_refuses_the_tool_instead_of_serving_its_page() {
    let error = PackageManifest::parse(&backend("")).unwrap_err();
    assert_eq!(error.rule, "manifest.backend-unsupported");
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
    let check = |id: &str| {
        PackageManifest::parse_with_backends(&backend(&format!(
            "[[backend.optional]]\nid='action:{id}'\nversion='^1'\n"
        )))
        .unwrap()
        .validate_context(&context)
    };
    assert_eq!(check("acme.library.list").unwrap(), HostSupport::Supported);
    let error = check("acme.missing.list").unwrap_err();
    assert_eq!(error.rule, "manifest.unknown-namespace");
    assert_eq!(error.pointer, "/backend/optional/0/id");
}

#[test]
fn the_host_loads_a_backend_as_one_process_with_only_its_own_actions() {
    let tool = parsed(&backend(
        "cli=true\n[backend.linux]\nuser_namespaces=true\n[[backend.requires]]\nid='action:vosu.osu.beatmap.import'\nversion='^1.0.0'\n",
    ));
    let host = tool.backend_host_manifest().unwrap();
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
fn a_page_only_release_keeps_the_backend_digest() {
    let base = digest(&backend(""), &mut files());
    let page_only = backend("")
        .replace("version='0.3.0'", "version='0.4.0'")
        .replace("name='Downloader'", "name='Renamed'")
        .replace("web/dist", "site")
        .replace(
            "[ui]",
            "[[optional]]\nid='field:vosu.play.combo'\nversion='^1.0.0'\n[ui]",
        )
        // The other target's library is not in this target's package.
        .replace("lib/dl.dll", "lib/other.dll");
    assert_eq!(digest(&page_only, &mut files()), base);
    let mut reversed = files();
    reversed.reverse();
    assert_eq!(digest(&backend(""), &mut reversed), base);
}

#[test]
fn every_change_to_the_backend_changes_its_digest() {
    let base = digest(&backend(""), &mut files());
    for text in [
        backend("").replace("beatmap-dl", "other"),
        backend("").replace("title='Queue'", "title='Delete everything'"),
        backend("").replace("session='none'", "session='none'\npage=false"),
        backend("").replace("session='none'", "session='none'\ncli=true"),
        backend("").replace("abi_version=1", "abi_version=1\nconcurrent_dispatch=true"),
        backend("[backend.linux]\nuser_namespaces=true\n"),
        backend("[[backend.optional]]\nid='field:vosu.osu.internal.paths'\nversion='^1'\n"),
    ] {
        assert_ne!(digest(&text, &mut files()), base, "{text}");
    }
    for change in [
        |f: &mut Vec<BackendFile<'static>>| f[0].sha256[31] ^= 1,
        |f: &mut Vec<BackendFile<'static>>| f[0].size += 1,
        |f: &mut Vec<BackendFile<'static>>| f[1].path = "schemas/renamed.json",
        |f: &mut Vec<BackendFile<'static>>| {
            f.push(BackendFile {
                path: "renderer/export.html",
                ..f[0]
            });
        },
    ] {
        let mut changed = files();
        change(&mut changed);
        assert_ne!(digest(&backend(""), &mut changed), base);
    }
}

#[test]
fn the_digest_format_is_pinned() {
    let text = tool("")
        + &format!("[backend]\nroot='b'\nabi_version=1\n[backend.targets.{LINUX}]\nlibrary='l'\n");
    let mut file = [BackendFile {
        path: "l",
        size: 5,
        sha256: [7; 32],
    }];
    let declaration = br#"{"abi_version":1,"concurrent_dispatch":false,"settings_schema":null,"library":"l","linux_user_namespaces":false,"actions":[],"requires":[],"optional":[]}"#;
    let mut expected = b"vosu-tool-backend-1\n".to_vec();
    for part in [b"beatmap-dl".as_slice(), LINUX.as_bytes(), declaration] {
        expected.extend_from_slice(&(part.len() as u64).to_be_bytes());
        expected.extend_from_slice(part);
    }
    for number in [1_u64, 1] {
        expected.extend_from_slice(&number.to_be_bytes());
    }
    expected.push(b'l');
    expected.extend_from_slice(&5_u64.to_be_bytes());
    expected.extend_from_slice(&[7; 32]);
    assert_eq!(digest(&text, &mut file), expected);
}

#[test]
fn a_digest_needs_this_targets_library_and_distinct_paths() {
    let tool = parsed(&backend(""));
    let backend = tool.backend.unwrap();
    assert!(
        backend
            .digest_input("t", "aarch64-apple-darwin", &mut files())
            .is_err()
    );
    assert!(backend.digest_input("t", LINUX, &mut files()[1..]).is_err());
    let mut twice = files();
    twice.push(twice[1]);
    assert!(backend.digest_input("t", LINUX, &mut twice).is_err());
}

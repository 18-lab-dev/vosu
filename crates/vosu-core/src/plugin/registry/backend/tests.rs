use super::*;
use crate::plugin::ValidationSnapshot;
use crate::plugin::registry::{load_development, load_installed};
use crate::plugin::test_support::{write_backend_package, write_development_package};

/// Bytes no loader accepts, so a successful load proves core never mapped it.
const LIBRARY: &[u8] = b"not a shared object";

fn version(text: &str) -> semver::Version {
    semver::Version::parse(text).unwrap()
}

fn load(dir: &Path, owner: &str) -> Result<LoadedPlugin, HostError> {
    load_backend(
        &version("2.0.0-alpha.3"),
        &ValidationSnapshot::default(),
        dir,
        &ToolPackageIdentity::new(owner),
        BackendSource::Local,
    )
}

fn package(extra: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    write_backend_package(dir.path(), "meter", "meter.bin", LIBRARY, extra).unwrap();
    dir
}

#[test]
fn a_backend_loads_from_its_own_folder_and_belongs_to_the_discovered_package() {
    let dir = package("");
    let folder = dir.path().canonicalize().unwrap();
    let owner = ToolPackageIdentity::new("meter");
    for (source, origin, official) in [
        (
            BackendSource::Local,
            BackendOrigin::Local {
                path: folder.clone(),
            },
            None,
        ),
        (
            BackendSource::Installed {
                source: "18-lab-dev/vosu-tools",
                fixture: false,
                official: true,
            },
            BackendOrigin::Installed {
                source: "18-lab-dev/vosu-tools".into(),
                fixture: false,
            },
            Some(true),
        ),
    ] {
        let loaded = load_backend(
            &version("2.0.0-alpha.3"),
            &ValidationSnapshot::default(),
            dir.path(),
            &owner,
            source,
        )
        .unwrap();
        assert_eq!(loaded.manifest().id, "tool.meter");
        assert_eq!(
            loaded.origin(),
            official.map_or(PackageOrigin::Development, |official| {
                PackageOrigin::Installed { official }
            })
        );
        let backend = loaded.backend().expect("a tool's backend");
        assert!(backend.owner.same(&owner));
        assert_eq!(
            backend.page_actions.iter().collect::<Vec<_>>(),
            ["tool.meter.run"],
            "`admin` has page = false"
        );
        // Schemas are read relative to the backend root, not to the package.
        assert!(loaded.settings_schema().is_some());
        assert_eq!(loaded.compiled_action_schemas().len(), 2);
        let Execution::Process(process) = loaded.execution() else {
            panic!("a backend always runs in its own process");
        };
        assert_eq!(process.root(), folder.join("backend"));
        assert_eq!(process.folder(), folder);
        assert_eq!(process.library(), folder.join("backend/lib/meter.bin"));
        assert_eq!(process.backend().unwrap().origin(), &origin);
    }
}

#[test]
fn only_a_supported_tool_with_an_intact_backend_loads() {
    let refused = |dir: &tempfile::TempDir, owner: &str| {
        load(dir.path(), owner)
            .err()
            .expect("the package must be refused")
            .to_string()
    };
    // Another package than the discovered one.
    assert!(refused(&package(""), "other").contains("identity"));

    let plugin = tempfile::tempdir().unwrap();
    write_development_package(
        plugin.path(),
        "acme.meter",
        "target",
        "process",
        "p.bin",
        LIBRARY,
    )
    .unwrap();
    assert!(refused(&plugin, "acme.meter").contains("only a tool"));

    let web = tempfile::tempdir().unwrap();
    std::fs::write(
        web.path().join("manifest.toml"),
        "manifest_version=1\nkind='tool'\nid='meter'\nname='M'\nversion='1.0.0'\nhost='>=2.0.0-alpha.3, <3.0.0'\n[ui]\nroot='web'\n",
    )
    .unwrap();
    assert!(refused(&web, "meter").contains("no backend"));

    let missing = package("");
    std::fs::remove_file(missing.path().join("backend/lib/meter.bin")).unwrap();
    assert!(refused(&missing, "meter").contains("library is missing"));

    // The backend's own list is validated, not only the page's.
    let unknown = package("[[backend.requires]]\nid='action:acme.absent.run'\nversion='^1.0.0'");
    assert!(refused(&unknown, "meter").contains("manifest.unknown-namespace"));

    let older = load_backend(
        &version("2.0.0-alpha.2"),
        &ValidationSnapshot::default(),
        package("").path(),
        &ToolPackageIdentity::new("meter"),
        BackendSource::Local,
    );
    assert!(older.is_err_and(|error| error.to_string().contains("host range")));
}

#[cfg(unix)]
#[test]
fn a_link_in_the_backend_or_to_its_manifest_refuses_the_load() {
    for link in ["backend/extra", "backend/schemas/extra.json"] {
        let dir = package("");
        // A target inside the backend is no excuse.
        std::os::unix::fs::symlink(
            dir.path().join("backend/schemas/args.json"),
            dir.path().join(link),
        )
        .unwrap();
        assert!(load(dir.path(), "meter").is_err(), "{link}");
    }
    let dir = package("");
    let manifest = dir.path().join("manifest.toml");
    std::fs::rename(&manifest, dir.path().join("real.toml")).unwrap();
    std::os::unix::fs::symlink("real.toml", &manifest).unwrap();
    assert!(load(dir.path(), "meter").is_err());
}

/// The gates stay shut: nothing that loads a plugin takes a tool's backend.
#[test]
fn plugin_loaders_still_refuse_a_tool_with_a_backend() {
    let dir = package("");
    let version = version("2.0.0-alpha.3");
    let snapshot = ValidationSnapshot::default();
    for result in [
        load_development(&version, &snapshot, dir.path(), true),
        load_installed(
            &version,
            &snapshot,
            dir.path(),
            "18-lab-dev/vosu-tools",
            true,
        ),
    ] {
        match result {
            Err(HostError::Manifest(error)) => {
                assert_eq!(error.rule, "manifest.backend-unsupported");
            }
            Err(other) => panic!("{other}"),
            Ok(_) => panic!("a plugin loader accepted a tool backend"),
        }
    }
}

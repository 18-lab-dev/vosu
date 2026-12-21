//! Hot replacement of official plugins with local builds, in a
//! `local-official-builds` build whose startup switch is on.
use super::*;
use crate::plugin::LocalOfficialBuilds;
use sha2::Digest as _;
use std::path::{Path, PathBuf};
use vosu_plugin_api::manifest::PackageManifest;

const ID: &str = "vosu.tools.fixture";

fn sha256(bytes: &[u8]) -> [u8; 32] {
    sha2::Sha256::digest(bytes).into()
}

/// Writes a `version` build of the fixture plugin under a hidden staging
/// folder in `local`, the way an import extracts a ZIP.
fn stage(
    local: &Path,
    id: &str,
    runtime: &str,
    version: &str,
    library: &[u8],
) -> (tempfile::TempDir, PathBuf) {
    std::fs::create_dir_all(local).unwrap();
    let staged = tempfile::Builder::new()
        .prefix(".staged")
        .tempdir_in(local)
        .unwrap();
    let source = staged.path().join("package");
    write_development_package(
        &source,
        id,
        "fixture-target",
        runtime,
        "plugin.bin",
        library,
    )
    .unwrap();
    let manifest = source.join("manifest.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(
        &manifest,
        text.replace(
            "version='1.0.0'\nhost",
            &format!("version='{version}'\nhost"),
        ),
    )
    .unwrap();
    (staged, source)
}

fn candidate(management: &PluginManagement, source: &Path) -> Candidate {
    let text = std::fs::read_to_string(source.join("manifest.toml")).unwrap();
    let manifest = PackageManifest::parse(&text)
        .unwrap()
        .into_plugin()
        .unwrap();
    management.validate_import(source, &manifest).unwrap()
}

fn local_management(fixture: &Fixture) -> PluginManagement {
    PluginManagement::new(
        Arc::clone(&fixture.host),
        Arc::clone(&fixture.store),
        Roster::default(),
    )
    .with_version(semver::Version::parse("2.0.0-alpha.1").unwrap())
    .with_local_plugins_dir(fixture._root.path().join("local-plugins"))
    .with_local_official(LocalOfficialBuilds::ENABLED)
}

async fn listing(management: &Arc<PluginManagement>) -> Value {
    let (status, body) = send(management, Method::GET, "/api/plugins", Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    serde_json::from_str(&body).unwrap()
}

async fn view(management: &Arc<PluginManagement>, id: &str) -> Value {
    let list = listing(management).await;
    list["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|plugin| plugin["id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("{id} is not listed: {list}"))
}

/// Whether a tool requiring the fixture's action finds its provider running.
fn tool_dependency_satisfied(management: &Arc<PluginManagement>) -> bool {
    let index = (management.dependency_source())();
    let requires = [vosu_plugin_api::Capability {
        id: format!("action:{ID}.run"),
        version: "^1.0.0".into(),
        schema: None,
    }];
    let resolved = index.resolve(None, &requires, &[]);
    resolved.len() == 1 && resolved[0].satisfied
}

fn last_digest(fixture: &Fixture) -> Option<[u8; 32]> {
    fixture.approved.digests.lock().unwrap().last().copied()
}

fn import(
    management: &PluginManagement,
    local: &Path,
    version: &str,
    library: &[u8],
) -> Result<super::super::replace::Replacement, crate::runtime::imports::ImportError> {
    let (_staged, source) = stage(local, ID, "process", version, library);
    let destination = management.import_destination(ID).unwrap();
    let exists = destination.exists();
    let candidate = candidate(management, &source);
    management.replace_package(ID, &source, &destination, exists, candidate, true)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_build_replaces_the_running_one_in_place_and_keeps_its_data() {
    vosu_proptest::bounded!(async {
        let fixture = fixture().await;
        let management = Arc::new(local_management(&fixture));
        let local = fixture._root.path().join("local-plugins");

        import(&management, &local, "1.0.0", b"official build").unwrap();
        let first = view(&management, ID).await;
        assert_eq!(first["state"], "running", "{first}");
        assert_eq!(first["version"], "1.0.0");
        assert_eq!(last_digest(&fixture), Some(sha256(b"official build")));
        assert!(listing(&management).await["local_official_builds"] == true);
        assert!(tool_dependency_satisfied(&management));
        let instance = management.find(ID).unwrap().instance();
        let old = Arc::clone(&fixture.approved.inner.launches().last().unwrap().endpoint);
        let data = fixture._root.path().join("plugins").join(ID);
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("state.json"), b"{\"kept\":true}").unwrap();

        let replaced = import(&management, &local, "1.1.0", b"fixed build").unwrap();
        assert!(replaced.errors.is_empty(), "{replaced:?}");
        assert!(!replaced.restart_required);
        assert!(
            old.destroy_calls() + old.terminate_calls() > 0,
            "the old host is stopped before the new one starts"
        );
        let second = view(&management, ID).await;
        assert_eq!(second["state"], "running", "{second}");
        assert_eq!(second["version"], "1.1.0");
        assert!(second["generation"].as_u64() > first["generation"].as_u64());
        assert_eq!(last_digest(&fixture), Some(sha256(b"fixed build")));
        assert_eq!(management.find(ID).unwrap().instance(), instance);
        assert_eq!(
            std::fs::read(data.join("state.json")).unwrap(),
            b"{\"kept\":true}"
        );
        assert_eq!(
            std::fs::read(local.join(ID).join("lib/plugin.bin")).unwrap(),
            b"fixed build"
        );
        assert!(!local.join(format!(".replaced-{ID}")).exists());
        assert!(
            tool_dependency_satisfied(&management),
            "dependent tools find the new build"
        );
        fixture.shutdown().await;
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_replacement_that_does_not_start_restores_the_previous_build() {
    vosu_proptest::bounded!(async {
        let fixture = fixture().await;
        let management = Arc::new(local_management(&fixture));
        let local = fixture._root.path().join("local-plugins");
        import(&management, &local, "1.0.0", b"working build").unwrap();
        *fixture.approved.refuse.lock().unwrap() = Some(sha256(b"broken build"));

        let error = import(&management, &local, "1.1.0", b"broken build").unwrap_err();
        assert!(
            error.detail().contains("previous version was restored"),
            "{}",
            error.detail()
        );
        let restored = view(&management, ID).await;
        assert_eq!(restored["state"], "running", "{restored}");
        assert_eq!(restored["version"], "1.0.0");
        assert_eq!(last_digest(&fixture), Some(sha256(b"working build")));
        assert_eq!(
            std::fs::read(local.join(ID).join("lib/plugin.bin")).unwrap(),
            b"working build"
        );
        assert!(!local.join(format!(".replaced-{ID}")).exists());
        assert!(tool_dependency_satisfied(&management));
        fixture.shutdown().await;
    });
}

/// A catalog-installed process instance of [`ID`] at `catalog_dir`, running
/// under an approval of its exact digests.
fn catalog_fixture(
    fixture: &Fixture,
) -> (
    Arc<PluginManagement>,
    Arc<super::super::super::catalog::RootHandoff>,
) {
    let root = fixture._root.path();
    let catalog_dir = root.join("catalog-package");
    write_development_package(
        &catalog_dir,
        ID,
        "fixture-target",
        "process",
        "plugin.bin",
        b"catalog build",
    )
    .unwrap();
    let loaded = plugin::load_local(
        &semver::Version::parse("2.0.0-alpha.1").unwrap(),
        &plugin::ValidationSnapshot::default(),
        &catalog_dir,
        false,
        LocalOfficialBuilds::ENABLED,
    )
    .unwrap();
    let crate::plugin::Execution::Process(process) = loaded.execution() else {
        panic!("the fixture is a process plugin");
    };
    let digests = crate::plugin::approval::Digests::of(process).unwrap();
    fixture
        .store
        .approve(digests.record(ID, crate::plugin::approval::Provenance::of(process)))
        .unwrap();
    let handoff = Arc::new(super::super::super::catalog::RootHandoff::for_test(
        Arc::clone(&fixture.host),
        root.join("plugins"),
        semver::Version::parse("2.0.0-alpha.1").unwrap(),
    ));
    let (_, status) = handoff.start_process(&loaded);
    assert!(
        matches!(status, crate::catalog::install::LoadStatus::Loaded),
        "{status:?}"
    );
    let runtime = Arc::new(crate::catalog::runtime::CatalogRuntime::open(
        Arc::clone(&fixture.host),
        crate::catalog::runtime::CatalogHost {
            application: semver::Version::parse("2.0.0-alpha.1").unwrap(),
            target: "x86_64-unknown-linux-gnu".into(),
        },
        &root.join("catalog-config"),
        crate::catalog::install::InstallLayout::new(
            root.join("state"),
            root.join("catalog-plugins"),
            root.join("tools"),
            root.join("overlays"),
            root.join("downloads"),
        ),
        Arc::new(crate::catalog::install::PublicPackageTransport::new(
            vosu_net::streaming::StreamingClient::production(),
        )),
        handoff.clone(),
        tokio::runtime::Handle::current(),
    ));
    let mut management = local_management(fixture);
    management.attach_catalog(runtime, Arc::clone(&handoff));
    (Arc::new(management), handoff)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_build_takes_over_from_the_catalog_instance_and_rolls_back_to_it() {
    vosu_proptest::bounded!(async {
        let fixture = fixture().await;
        let (management, handoff) = catalog_fixture(&fixture);
        let local = fixture._root.path().join("local-plugins");
        let catalog = handoff.process(ID).unwrap().instance();
        assert!(tool_dependency_satisfied(&management));

        *fixture.approved.refuse.lock().unwrap() = Some(sha256(b"broken build"));
        import(&management, &local, "1.1.0", b"broken build").unwrap_err();
        assert_eq!(handoff.process(ID).unwrap().instance(), catalog);
        assert!(matches!(
            fixture
                .host
                .process_status(catalog)
                .map(|status| status.phase),
            Some(ProcessPhase::Running)
        ));
        assert!(
            !local.join(ID).exists(),
            "the failed build is not left behind"
        );
        assert!(management.find(ID).is_none());

        let old = Arc::clone(&fixture.approved.inner.launches().last().unwrap().endpoint);
        import(&management, &local, "1.1.0", b"fixed build").unwrap();
        assert!(old.destroy_calls() + old.terminate_calls() > 0);
        assert!(
            handoff.process(ID).is_none(),
            "the catalog instance is retired"
        );
        assert!(fixture.host.process_status(catalog).is_none());
        let replaced = view(&management, ID).await;
        assert_eq!(replaced["state"], "running", "{replaced}");
        assert_eq!(replaced["version"], "1.1.0");
        assert_eq!(replaced["trust"], "user");
        assert_eq!(last_digest(&fixture), Some(sha256(b"fixed build")));
        assert!(tool_dependency_satisfied(&management));
        fixture.shutdown().await;
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_in_process_local_build_is_staged_until_restart() {
    vosu_proptest::bounded!(async {
        let fixture = fixture().await;
        let (management, handoff) = catalog_fixture(&fixture);
        let local = fixture._root.path().join("local-plugins");
        let catalog = handoff.process(ID).unwrap().instance();
        let launches = fixture.launches();

        let (_staged, source) = stage(&local, ID, "in-process", "1.2.0", b"in-process build");
        let destination = management.import_destination(ID).unwrap();
        let candidate = candidate(&management, &source);
        assert!(matches!(candidate, Candidate::InProcess { .. }));
        let staged = management
            .replace_package(ID, &source, &destination, false, candidate, false)
            .unwrap();
        assert!(staged.restart_required);
        assert!(staged.errors[0].contains("restart vosu"), "{staged:?}");
        assert_eq!(
            fixture.launches(),
            launches,
            "nothing is mapped or launched"
        );
        assert!(matches!(
            fixture
                .host
                .process_status(catalog)
                .map(|status| status.phase),
            Some(ProcessPhase::Running)
        ));
        assert_eq!(
            std::fs::read(local.join(ID).join("lib/plugin.bin")).unwrap(),
            b"in-process build"
        );
        let listed = view(&management, ID).await;
        assert_eq!(listed["restart_required"], true, "{listed}");
        assert_eq!(listed["staged_version"], "1.2.0");
        fixture.shutdown().await;
    });
}

#[test]
fn an_interrupted_replacement_is_settled_at_startup() {
    let root = tempfile::tempdir().unwrap();
    let interrupted = root.path().join(".replaced-a.interrupted");
    std::fs::create_dir_all(&interrupted).unwrap();
    std::fs::write(interrupted.join("manifest.toml"), b"old").unwrap();
    let finished = root.path().join(".replaced-a.finished");
    std::fs::create_dir_all(&finished).unwrap();
    std::fs::create_dir_all(root.path().join("a.finished")).unwrap();
    std::fs::write(root.path().join("a.finished/manifest.toml"), b"new").unwrap();

    super::super::recover_replaced_packages(root.path());
    assert_eq!(
        std::fs::read(root.path().join("a.interrupted/manifest.toml")).unwrap(),
        b"old"
    );
    assert!(!interrupted.exists());
    assert!(!finished.exists());
    assert_eq!(
        std::fs::read(root.path().join("a.finished/manifest.toml")).unwrap(),
        b"new"
    );
}

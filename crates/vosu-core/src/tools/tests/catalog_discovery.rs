use super::*;

#[tokio::test]
async fn revoking_catalog_source_trust_invalidates_launch_sessions_codes_and_jobs() {
    use crate::catalog::install::{
        InstallLayout, InstalledFor, InstalledKind, InstalledRecord, InstalledStore, RECORDS_FILE,
    };
    use crate::catalog::sources::{
        SourceIdentity, SourceInput, SourceLifecycle, SourceStore, SourceStoreError,
    };

    struct NoopLifecycle;
    impl SourceLifecycle for NoopLifecycle {
        fn reconcile_sources(&self, _identities: &[String]) -> Result<(), SourceStoreError> {
            Ok(())
        }
    }

    let root = tempfile::tempdir().unwrap();
    let tools_dir = root.path().join("data");
    let catalog_state = root.path().join("catalog");
    let sources_dir = root.path().join("sources");
    fs::create_dir_all(&catalog_state).unwrap();
    put(&tools_dir, "cat-tool", "");

    let user_source = SourceIdentity::parse("community/tools").unwrap().identity;
    let sources = Arc::new(SourceStore::open(&sources_dir, Arc::new(NoopLifecycle)).unwrap());
    sources
        .replace(&[SourceInput {
            source: user_source.as_str().to_owned(),
            enabled: true,
        }])
        .unwrap();
    sources.set_trust(&user_source, true).unwrap();

    let record = InstalledRecord {
        kind: InstalledKind::Tool,
        id: "cat-tool".into(),
        version: "1.0.0".into(),
        source: user_source.clone(),
        fixture: false,
        target: "any".into(),
        sha256: "a".repeat(64),
        artifact: None,
        process_digests: None,
        approval: None,
        backend: None,
        local_build: false,
        installed_for: InstalledFor::Requested,
    };
    atomic_json(
        &catalog_state.join(RECORDS_FILE),
        &json!({"format": 1, "generation": 1, "records": [record]}),
    )
    .unwrap();
    let layout = InstallLayout::new(
        catalog_state.clone(),
        catalog_state.join("plugins"),
        tools_dir.clone(),
        root.path().join("overlays"),
        root.path().join("downloads"),
    )
    .unwrap();
    let installed = Arc::new(InstalledStore::open(layout).unwrap());

    let registry = bounded!(ToolRegistry::new(
        root.path().join("config"),
        tools_dir,
        root.path().join("cache"),
        ExtraRoots {
            dev: Vec::new(),
            catalog: Some(installed),
        },
        "http://127.0.0.1:25150".into(),
        Some("http://127.0.0.1:25151".into()),
        semver::Version::parse(FIXTURE_VERSION).unwrap(),
    ))
    .unwrap();
    let sources_check = Arc::clone(&sources);
    registry.set_trusted_source_check(Arc::new(move |identity| {
        catalog::is_source_trusted(&sources_check, identity)
    }));
    let jobs = crate::actions::JobRegistry::new();
    registry.set_jobs(jobs.clone());
    registry.activate(None);

    // Launch a live session, create a job under its principal, and mint a second pending code.
    let launch_code = bounded!(code(&registry, "cat-tool"));
    let exchanged = exchange(&registry, "cat-tool", &launch_code);
    assert_eq!(exchanged.status(), StatusCode::OK);
    let token = bounded!(value(exchanged))["session"]
        .as_str()
        .unwrap()
        .to_owned();
    let crate::actions::Principal::Tool(owner) =
        registry.authenticate_action_session(&token).unwrap()
    else {
        panic!("launch session must authenticate a tool principal");
    };
    let _job = jobs
        .create(
            crate::actions::Principal::Tool(owner.clone()),
            "fixture.work".into(),
            None,
        )
        .unwrap();
    let pending_code = bounded!(code(&registry, "cat-tool"));

    // Revoke trust on the catalog source and rescan: the unchanged Arc<Entry>
    // must still have its live sessions, pending codes, and jobs invalidated.
    sources.set_trust(&user_source, false).unwrap();
    bounded!(registry.rescan());

    assert!(registry.authenticate_action_session(&token).is_err());
    assert_eq!(
        exchange(&registry, "cat-tool", &pending_code).status(),
        StatusCode::FORBIDDEN
    );
    // Advisory cancellation was already requested by rescan() for the revoked owner.
    assert!(jobs.cancel_owner(&owner).is_empty());

    bounded!(registry.shutdown());
}

#[tokio::test]
async fn mismatched_drop_in_sorting_before_catalog_tool_does_not_shadow_it() {
    use crate::catalog::install::{
        InstallLayout, InstalledFor, InstalledKind, InstalledRecord, InstalledStore, RECORDS_FILE,
    };
    use crate::catalog::sources::SourceIdentity;

    let root = tempfile::tempdir().unwrap();
    let tools_dir = root.path().join("data");
    let catalog_state = root.path().join("catalog");
    fs::create_dir_all(&catalog_state).unwrap();

    // Real catalog-managed tools live at `<tools>/<id>`.
    put(&tools_dir, "z-cat", "");
    put(&tools_dir, "z-user-cat", "");

    // Dropped folders sorting alphabetically BEFORE the catalog tools,
    // declaring the same manifest ids.
    let a_drop = tools_dir.join("a-drop");
    fs::create_dir_all(a_drop.join("web")).unwrap();
    fs::create_dir_all(a_drop.join("art")).unwrap();
    fs::write(a_drop.join("manifest.toml"), manifest("z-cat", "")).unwrap();
    fs::write(a_drop.join("web/index.html"), "shadow").unwrap();
    fs::write(a_drop.join("art/icon.svg"), "<svg/>").unwrap();

    let a_user_drop = tools_dir.join("a-user-drop");
    fs::create_dir_all(a_user_drop.join("web")).unwrap();
    fs::create_dir_all(a_user_drop.join("art")).unwrap();
    fs::write(
        a_user_drop.join("manifest.toml"),
        manifest("z-user-cat", ""),
    )
    .unwrap();
    fs::write(a_user_drop.join("web/index.html"), "shadow-user").unwrap();
    fs::write(a_user_drop.join("art/icon.svg"), "<svg/>").unwrap();

    let official_source = SourceIdentity::parse("18-lab-dev/vosu-tools")
        .unwrap()
        .identity;
    let user_source = SourceIdentity::parse("community/tools").unwrap().identity;
    let records = vec![
        InstalledRecord {
            kind: InstalledKind::Tool,
            id: "z-cat".into(),
            version: "1.0.0".into(),
            source: official_source,
            fixture: false,
            target: "any".into(),
            sha256: "a".repeat(64),
            artifact: None,
            process_digests: None,
            approval: None,
            backend: None,
            local_build: false,
            installed_for: InstalledFor::Requested,
        },
        InstalledRecord {
            kind: InstalledKind::Tool,
            id: "z-user-cat".into(),
            version: "1.0.0".into(),
            source: user_source,
            fixture: false,
            target: "any".into(),
            sha256: "b".repeat(64),
            artifact: None,
            process_digests: None,
            approval: None,
            backend: None,
            local_build: false,
            installed_for: InstalledFor::Requested,
        },
    ];
    atomic_json(
        &catalog_state.join(RECORDS_FILE),
        &json!({"format": 1, "generation": 1, "records": records}),
    )
    .unwrap();
    let layout = InstallLayout::new(
        catalog_state.clone(),
        catalog_state.join("plugins"),
        tools_dir.clone(),
        root.path().join("overlays"),
        root.path().join("downloads"),
    )
    .unwrap();
    let installed = Arc::new(InstalledStore::open(layout).unwrap());

    let registry = bounded!(ToolRegistry::new(
        root.path().join("config"),
        tools_dir.clone(),
        root.path().join("cache"),
        ExtraRoots {
            dev: Vec::new(),
            catalog: Some(installed),
        },
        "http://127.0.0.1:25150".into(),
        Some("http://127.0.0.1:25151".into()),
        semver::Version::parse(FIXTURE_VERSION).unwrap(),
    ))
    .unwrap();
    registry.activate(None);

    // Official catalog tool `z-cat` keeps its canonical slot and stays running.
    let z_cat = registry.entry("z-cat").unwrap();
    assert_eq!(z_cat.root, tools_dir.join("z-cat"));
    assert_eq!(z_cat.source, "official");
    assert_eq!(registry.status(&z_cat).0, "running");
    assert_eq!(
        post(&registry, "/api/tools/z-cat/launch", b"")
            .await
            .status(),
        StatusCode::OK
    );
    // `a-drop` is quarantined as an invalid user duplicate, not official.
    let dup_official = registry.entry("z-cat:duplicate-user").unwrap();
    assert_eq!(dup_official.root, a_drop);
    assert_eq!(dup_official.source, "user");
    assert_eq!(registry.status(&dup_official).0, "invalid");

    // User catalog tool `z-user-cat` also keeps its canonical slot unshadowed.
    let z_user = registry.entry("z-user-cat").unwrap();
    assert_eq!(z_user.root, tools_dir.join("z-user-cat"));
    assert!(z_user.error.is_none());
    let dup_user = {
        let entries = registry.entries.lock();
        entries
            .iter()
            .find(|(k, _)| k.starts_with("z-user-cat:duplicate-"))
            .map(|(_, e)| e.clone())
            .expect("mismatched drop-in must be recorded as duplicate")
    };
    assert_eq!(dup_user.root, a_user_drop);
    assert_eq!(registry.status(&dup_user).0, "invalid");

    bounded!(registry.shutdown());
}

/// A local official build may replace only a tool installed from an official
/// catalog source, only once the `local-official-builds` startup switch is
/// on; the catalog record stays but no longer vouches for the files.
#[tokio::test]
async fn local_official_builds_replace_only_official_catalog_tools_and_need_their_own_trust() {
    use crate::catalog::install::{
        InstallLayout, InstalledFor, InstalledKind, InstalledRecord, InstalledStore, RECORDS_FILE,
    };
    use crate::catalog::sources::SourceIdentity;

    let root = tempfile::tempdir().unwrap();
    let tools_dir = root.path().join("data");
    let catalog_state = root.path().join("catalog");
    fs::create_dir_all(&catalog_state).unwrap();
    put(&tools_dir, "z-cat", "");
    put(&tools_dir, "z-user-cat", "");
    let record = |id: &str, source: &str| InstalledRecord {
        kind: InstalledKind::Tool,
        id: id.into(),
        version: "1.0.0".into(),
        source: SourceIdentity::parse(source).unwrap().identity,
        fixture: false,
        target: "any".into(),
        sha256: "a".repeat(64),
        artifact: None,
        process_digests: None,
        approval: None,
        backend: None,
        local_build: false,
        installed_for: InstalledFor::Requested,
    };
    atomic_json(
        &catalog_state.join(RECORDS_FILE),
        &json!({"format": 1, "generation": 1, "records": [
            record("z-cat", "18-lab-dev/vosu-tools"),
            record("z-user-cat", "community/tools"),
        ]}),
    )
    .unwrap();
    let layout = InstallLayout::new(
        catalog_state.clone(),
        catalog_state.join("plugins"),
        tools_dir.clone(),
        root.path().join("overlays"),
        root.path().join("downloads"),
    )
    .unwrap();
    let installed = Arc::new(InstalledStore::open(layout).unwrap());
    let registry = bounded!(ToolRegistry::new(
        root.path().join("config"),
        tools_dir.clone(),
        root.path().join("cache"),
        ExtraRoots {
            dev: Vec::new(),
            catalog: Some(Arc::clone(&installed)),
        },
        "http://127.0.0.1:25150".into(),
        Some("http://127.0.0.1:25151".into()),
        semver::Version::parse(FIXTURE_VERSION).unwrap(),
    ))
    .unwrap();
    registry.activate(None);

    let listing = || async {
        value(bounded!(
            registry.dashboard(request(Method::GET, "/api/tools"), Bytes::new())
        ))
        .await
    };
    // Without the switch no catalog tool is replaceable.
    assert!(!registry.local_official_replacement("z-cat"));
    assert!(listing().await.get("local_official_builds").is_none());
    registry.set_local_official(true);
    assert!(registry.local_official_replacement("z-cat"));
    assert!(!registry.local_official_replacement("z-user-cat"));
    assert!(!registry.local_official_replacement("not-installed"));
    assert_eq!(listing().await["local_official_builds"], true);

    // The import's own steps: revoke the old package, swap the files in, rescan.
    let folder = tools_dir.join("z-cat");
    registry.prepare_import("z-cat", &folder).unwrap();
    installed.set_local_build("z-cat", true).unwrap();
    fs::write(folder.join("web/index.html"), "local build").unwrap();
    bounded!(registry.rescan_installed());
    let entry = registry.entry("z-cat").unwrap();
    assert_eq!(entry.root, folder);
    assert_eq!(entry.source, "user");
    assert_eq!(registry.status(&entry).0, "untrusted");
    let view = registry.tool_view(&entry);
    assert_eq!(view["local_build"], true);
    // The next local build can still replace this one.
    assert!(registry.local_official_replacement("z-cat"));
    registry.set_trusted("z-cat", true).unwrap();
    assert_eq!(registry.status(&entry).0, "running");
    assert_eq!(
        post(&registry, "/api/tools/z-cat/launch", b"")
            .await
            .status(),
        StatusCode::OK
    );

    bounded!(registry.shutdown());
}

#[tokio::test]
async fn a_removed_tools_data_and_settings_are_deleted_separately_and_only_for_it() {
    let root = tempfile::tempdir().unwrap();
    let registry = bounded!(host(root.path(), Vec::new()));
    let data = |id: &str| registry.tool_data(id).join("cache.bin");
    for id in ["gone", "kept"] {
        for file in [data(id), registry.tool_settings(id)] {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, r#"{"API_KEY":"sentinel"}"#).unwrap();
        }
    }
    let outside = root.path().join("config/outside.json");
    fs::write(&outside, "{}").unwrap();

    bounded!(registry.remove_installed_data("gone")).unwrap();
    assert!(!data("gone").exists());
    assert!(registry.installed_settings_file("gone").is_some());
    bounded!(registry.remove_installed_settings("gone")).unwrap();
    assert_eq!(registry.installed_settings_file("gone"), None);
    // Nothing is left to delete, and an id is never a path.
    bounded!(registry.remove_installed_settings("gone")).unwrap();
    bounded!(registry.remove_installed_settings("../outside")).unwrap();
    assert!(outside.is_file());
    assert!(data("kept").is_file());
    assert!(registry.installed_settings_file("kept").is_some());
    bounded!(registry.shutdown());
}

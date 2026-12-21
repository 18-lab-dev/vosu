//! Data and saved settings of removed packages: named first, deleted only by
//! an explicit choice per package.
use super::*;

#[tokio::test]
async fn autoremove_preserves_data_and_only_explicit_choice_removes_target_data() {
    let fixture = Fixture::new(&[
        plugin("acme.app", Req).requires(&["field:acme.dep"]),
        plugin("acme.dep", Dep).provides(&["field:acme.dep"]),
    ]);
    let mut request = fixture.request(InstalledKind::Plugin, "acme.app");
    request.remove_data = vec![data_of("acme.app")];
    let job = fixture.uninstall(request).await.unwrap();
    assert_eq!(job.status, "completed", "{:?}", job.error);
    assert!(fixture.ids().is_empty());
    assert!(!fixture.data.join("acme.app").exists());
    assert_eq!(
        std::fs::read_to_string(fixture.data.join("acme.dep/settings.json")).unwrap(),
        "acme.dep"
    );
    assert_eq!(
        fixture.recorder.events(),
        [
            "stop acme.app,acme.dep installed=true",
            "removed acme.app,acme.dep gone=true",
            "data Plugin acme.app",
        ]
    );
    // Default: an explicit uninstall preserves its own data too.
    let fixture = Fixture::new(&[plugin("acme.solo", Req)]);
    fixture.remove("acme.solo").await;
    assert!(fixture.data.join("acme.solo/settings.json").is_file());
}

fn data_of(id: &str) -> DataTarget {
    DataTarget {
        kind: InstalledKind::Plugin,
        id: id.into(),
    }
}

#[tokio::test]
async fn an_autoremoved_providers_data_is_named_and_removable_with_its_tool() {
    let packages = [
        plugin("acme.app", Req).requires(&["field:acme.dep"]),
        plugin("acme.dep", Dep).provides(&["field:acme.dep"]),
        plugin("acme.other", Req),
    ];
    let fixture = Fixture::new(&packages);
    let mut request = fixture.request(InstalledKind::Plugin, "acme.app");
    // The review names each package's folder and size, and deletes nothing.
    let preview = fixture.service.preview(&request).await.unwrap();
    let stored = |id: &str| StoredData {
        target: data_of(id),
        paths: vec![StoredPath {
            path: fixture.data.join(id).display().to_string(),
            bytes: Some(id.len() as u64),
        }],
        settings: Vec::new(),
        in_use: false,
    };
    assert_eq!(preview.data, [stored("acme.app"), stored("acme.dep")]);
    // A package this uninstall does not remove is refused before anything stops.
    request.remove_data = vec![data_of("acme.dep"), data_of("acme.other")];
    assert_eq!(
        fixture.uninstall(request.clone()).await.unwrap_err(),
        UninstallError::DataNotRemoved("acme.other".into())
    );
    assert!(fixture.recorder.events().is_empty());
    // Only the provider's data was chosen.
    request.remove_data.pop();
    let job = fixture.uninstall(request).await.unwrap();
    assert_eq!((job.status.as_str(), job.error), ("completed", None));
    assert_eq!(fixture.ids(), ["acme.other"]);
    assert!(!fixture.data.join("acme.dep").exists());
    assert!(fixture.data.join("acme.app/settings.json").is_file());
}

#[tokio::test]
async fn one_failed_data_removal_is_reported_without_stopping_the_others() {
    let fixture = Fixture::new(&[
        plugin("acme.app", Req).requires(&["field:acme.dep"]),
        plugin("acme.dep", Dep).provides(&["field:acme.dep"]),
    ]);
    std::fs::remove_dir_all(fixture.data.join("acme.app")).unwrap();
    let mut request = fixture.request(InstalledKind::Plugin, "acme.app");
    request.remove_data = vec![data_of("acme.app"), data_of("acme.dep")];
    let job = fixture.uninstall(request).await.unwrap();
    assert_eq!(
        job.error.as_deref(),
        Some(
            "package removed, but not everything you selected could be deleted: \
             acme.app: entity not found"
        )
    );
    assert!(!fixture.data.join("acme.dep").exists());
}

#[tokio::test]
async fn saved_settings_go_only_by_their_own_choice() {
    let packages = [
        plugin("acme.app", Req).requires(&["field:acme.locked"]),
        plugin("acme.locked", Dep).provides(&["field:acme.locked"]),
    ];
    let settings_events = |fixture: &Fixture| -> Vec<String> {
        let mut events = fixture.recorder.events();
        events.retain(|event| event.starts_with("settings"));
        events
    };
    // Choosing all data says nothing about the settings.
    let fixture = Fixture::new(&packages);
    let mut request = fixture.request(InstalledKind::Plugin, "acme.app");
    request.remove_data = vec![data_of("acme.app"), data_of("acme.locked")];
    let job = fixture.uninstall(request).await.unwrap();
    assert_eq!(job.error, None);
    assert!(settings_events(&fixture).is_empty());

    let fixture = Fixture::new(&packages);
    let mut request = fixture.request(InstalledKind::Plugin, "acme.app");
    // A package this uninstall keeps is refused before anything stops.
    request.remove_settings = vec![data_of("acme.other")];
    assert_eq!(
        fixture.uninstall(request.clone()).await.unwrap_err(),
        UninstallError::DataNotRemoved("acme.other".into())
    );
    assert!(fixture.recorder.events().is_empty());
    request.remove_settings = vec![data_of("acme.locked"), data_of("acme.app")];
    let job = fixture.uninstall(request).await.unwrap();
    assert_eq!(
        job.error.as_deref(),
        Some(
            "package removed, but not everything you selected could be deleted: \
             acme.locked settings: locked"
        )
    );
    assert_eq!(
        settings_events(&fixture),
        ["settings Plugin acme.locked", "settings Plugin acme.app"]
    );
    // Neither package's data was chosen.
    assert!(fixture.data.join("acme.app").exists() && fixture.data.join("acme.locked").exists());

    // The same two choices for what was left behind.
    let remove = |data, settings| {
        let choice = LeftoverRemoval {
            kind: InstalledKind::Plugin,
            id: "acme.app".into(),
            data,
            settings,
        };
        fixture
            .service
            .remove_leftover_data(&fixture.registry, choice)
    };
    remove(false, true).await.unwrap();
    fixture.service.wait_idle().await;
    assert_eq!(settings_events(&fixture).len(), 3);
    assert!(fixture.data.join("acme.app").exists());
    remove(true, false).await.unwrap();
    fixture.service.wait_idle().await;
    assert_eq!(settings_events(&fixture).len(), 3);
    assert!(!fixture.data.join("acme.app").exists());
}

#[tokio::test]
async fn data_kept_by_an_uninstall_can_be_deleted_later_but_never_an_installed_plugins() {
    let fixture = Fixture::new(&[
        plugin("acme.app", Req).requires(&["field:acme.dep"]),
        plugin("acme.dep", Dep).provides(&["field:acme.dep"]),
        plugin("acme.other", Req),
    ]);
    assert!(fixture.service.leftover_data().await.is_empty());
    fixture.remove("acme.app").await;
    let left: Vec<_> = fixture
        .service
        .leftover_data()
        .await
        .into_iter()
        .map(|data| data.target)
        .collect();
    assert_eq!(left, [data_of("acme.app"), data_of("acme.dep")]);
    let remove = |id: &'static str| {
        let choice = LeftoverRemoval {
            kind: InstalledKind::Plugin,
            id: id.into(),
            data: true,
            settings: false,
        };
        fixture
            .service
            .remove_leftover_data(&fixture.registry, choice)
    };
    // The same id as another kind of package is not this plugin.
    let overlay = LeftoverRemoval {
        kind: InstalledKind::Overlay,
        id: "acme.dep".into(),
        data: true,
        settings: true,
    };
    let refused = fixture
        .service
        .remove_leftover_data(&fixture.registry, overlay);
    assert_eq!(
        refused.await.unwrap_err(),
        UninstallError::NoLeftoverData("acme.dep".into())
    );
    for id in ["acme.other", "../data", "acme.unknown"] {
        let error = remove(id).await.unwrap_err();
        assert_eq!(error, UninstallError::NoLeftoverData(id.into()));
        assert_eq!(error.status_code(), 404);
    }
    let job = remove("acme.dep").await.unwrap();
    fixture.service.wait_idle().await;
    assert_eq!(
        fixture.registry.job(&job.job_id).unwrap().status,
        "completed"
    );
    assert!(!fixture.data.join("acme.dep").exists());
    assert!(fixture.data.join("acme.app").exists());
    assert!(fixture.data.join("acme.other").exists());
    // The refusals and the job all released the operation gate.
    drop(fixture.registry.begin_operation().unwrap());
}

use super::*;
use std::path::Path;

const ZIP_ID: &str = "test.import.zip";

fn package(dir: &Path, id: &str, bytes: &[u8]) -> plugin::LoadedPlugin {
    std::fs::create_dir_all(dir).unwrap();
    write_development_package(dir, id, "u0-target", "process", "plugin.bin", bytes).unwrap();
    plugin::load_development(
        &semver::Version::parse("2.0.0-alpha.1").unwrap(),
        &plugin::ValidationSnapshot::default(),
        dir,
        false,
    )
    .unwrap()
}

async fn replace_folder_trusted_plugin(previous_id: &str) {
    let fixture = fixture().await;
    let local = fixture.management.import_root().unwrap();
    let destination = local.join(ZIP_ID);
    let old = package(&destination, previous_id, b"trusted library");
    fixture
        .management
        .register_import(previous_id, destination.clone(), old)
        .unwrap();
    let instance = fixture.management.find(previous_id).unwrap().instance();
    let pending = fixture.plugin(previous_id).await;
    let mut review = pending["approval"].clone();
    review["trust_folder"] = pending["provenance"]["path"].clone();
    let (status, running) = fixture
        .call(
            Method::POST,
            &format!("/api/plugins/{previous_id}/approval"),
            review,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{running}");
    assert_eq!(running["state"], "running");
    assert_eq!(running["folder_trust"], true);
    let launches = fixture.launches();

    let staged = tempfile::tempdir_in(local).unwrap();
    let source = staged.path().join("package");
    let uploaded = package(&source, ZIP_ID, b"unreviewed library");
    let dest = fixture.management.import_destination(ZIP_ID).unwrap();
    let replacement = fixture
        .management
        .replace_package(
            ZIP_ID,
            &source,
            &dest,
            true,
            Candidate::Process(Box::new(uploaded)),
            false,
        )
        .unwrap();
    assert!(replacement.errors.is_empty(), "{replacement:?}");
    let imported = fixture.plugin(ZIP_ID).await;
    assert_eq!(imported["state"], "approval_required");
    assert_eq!(imported["folder_trust"], false);
    assert_eq!(fixture.launches(), launches);
    if previous_id != ZIP_ID {
        assert!(fixture.management.find(previous_id).is_none());
        assert!(fixture.host.process_status(instance).is_none());
    }
    fixture.shutdown().await;
}

#[tokio::test]
async fn plugin_import_replacement_requires_fresh_folder_approval() {
    vosu_proptest::bounded!(replace_folder_trusted_plugin(ZIP_ID));
}

#[tokio::test]
async fn plugin_import_replacement_retires_the_old_id_at_destination() {
    vosu_proptest::bounded!(replace_folder_trusted_plugin("test.import.displaced"));
}

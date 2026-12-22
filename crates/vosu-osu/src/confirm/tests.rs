#![cfg_attr(
    test,
    expect(
        clippy::disallowed_methods,
        reason = "disposable files in the test's own temporary directory"
    )
)]

use std::path::PathBuf;

use vosu_osu_model::launch::InstanceSettings;
use vosu_plugin_api::Bitness;

use super::*;

/// PID 0 never names a real process, so only the folder is ever read.
fn candidate(client: ClientType, folder: &Path) -> Identified {
    Identified {
        client,
        settings: InstanceSettings {
            tournament_spectator: false,
            tournament_ipc_id: None,
            devserver_endpoint: None,
        },
        root: PathBuf::new(),
        executable_root: folder.to_owned(),
        pid: 0,
        generation: 1,
        bitness: Bitness::X64,
    }
}

fn folder(files: &[(&str, &str)]) -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    for (name, contents) in files {
        std::fs::write(folder.path().join(name), contents).unwrap();
    }
    folder
}

/// Official, brand-new and forked builds all count, and only a canonical
/// version is reported.
#[test]
fn lazer_is_confirmed_by_its_dependency_file() {
    for (deps, version) in [
        (
            r#"{"libraries":{"osu!/2026.921.0-lazer":{}}}"#,
            "2026.921.0",
        ),
        // Newer than any offsets vosu ships.
        (
            r#"{"libraries":{"osu!/2099.101.0-lazer":{}}}"#,
            "2099.101.0",
        ),
        (r#"{"libraries":{"osu!/1.0.0":{}}}"#, ""),
        (r#"{"libraries":{"osu.Game/1.0.0":{}}}"#, ""),
    ] {
        let folder = folder(&[("osu!.deps.json", deps)]);
        match look(&candidate(ClientType::Lazer, folder.path())) {
            Evidence::Client(found) => assert_eq!(found.unwrap_or_default(), version, "{deps}"),
            other => panic!("{deps}: {other:?}"),
        }
    }
}

/// The stand-in that opened sessions for the owner: a shell called `osu!`
/// beside an empty `osu.Game.dll`. A half-written or foreign dependency
/// file is no proof either.
#[test]
fn a_lookalike_lazer_folder_is_not_a_client() {
    for files in [
        &[][..],
        &[("osu!", "#!/bin/sh"), ("osu.Game.dll", "")],
        &[("osu!.deps.json", r#"{"libraries":{"osu!/2026"#)],
        &[("osu!.deps.json", r#"{"libraries":{"Other/1.0.0":{}}}"#)],
        // Stable's files don't make a lazer client.
        &[("bass.dll", "")],
    ] {
        let folder = folder(files);
        assert!(
            matches!(
                look(&candidate(ClientType::Lazer, folder.path())),
                Evidence::Absent(_)
            ),
            "{files:?}"
        );
    }
}

#[test]
fn stable_is_confirmed_by_any_library_it_ships() {
    for name in STABLE_FILES {
        let folder = folder(&[("osu!.exe", ""), (name, "")]);
        assert!(
            matches!(
                look(&candidate(ClientType::Stable, folder.path())),
                Evidence::Client(Ok(version)) if version.is_empty()
            ),
            "{name}"
        );
    }
    let folder = folder(&[("osu!.exe", "")]);
    assert!(matches!(
        look(&candidate(ClientType::Stable, folder.path())),
        Evidence::Absent(_)
    ));
}

/// Wine under an emulator: the executable is the emulator, and only the
/// resolved osu! folder shows the client.
#[test]
fn stable_is_confirmed_by_its_resolved_folder() {
    let emulator = folder(&[]);
    let osu = folder(&[("osu!auth.dll", "")]);
    let mut candidate = candidate(ClientType::Stable, emulator.path());
    assert!(matches!(look(&candidate), Evidence::Absent(_)));
    candidate.root = osu.path().to_owned();
    assert!(matches!(look(&candidate), Evidence::Client(Ok(_))));
}

/// lazer's own tournament client is presented as the stable manager.
#[test]
fn a_tournament_manager_may_be_lazer() {
    let folder = folder(&[(
        "osu!.deps.json",
        r#"{"libraries":{"osu!/2026.921.0-lazer":{}}}"#,
    )]);
    assert!(matches!(
        look(&candidate(ClientType::Stable, folder.path())),
        Evidence::Client(Ok(version)) if version.is_empty()
    ));
}

/// Without a `path` fact nothing was looked at: neither proof nor disproof,
/// and never a read relative to vosu's own working directory.
#[test]
fn a_missing_path_is_unreadable_and_never_a_relative_read() {
    assert!(matches!(
        lazer_with(
            0,
            Path::new(""),
            |_, _| Err(LazerVersionError::MissingProcessRoot),
            |_| panic!("must never read a relative root"),
        ),
        Evidence::Unreadable
    ));
    assert!(matches!(
        look(&candidate(ClientType::Stable, Path::new(""))),
        Evidence::Unreadable
    ));
}

/// A refused look must not count as "no client here", in either view.
#[test]
fn a_denied_folder_is_unreadable() {
    fn denied() -> Result<String, LazerVersionError> {
        Err(io::Error::from(io::ErrorKind::PermissionDenied).into())
    }
    fn missing() -> Result<String, LazerVersionError> {
        Err(io::Error::from(io::ErrorKind::NotFound).into())
    }
    let root = std::env::temp_dir();
    for evidence in [
        lazer_with(0, &root, |_, _| denied(), |_| missing()),
        lazer_with(0, &root, |_, _| missing(), |_| denied()),
    ] {
        assert!(matches!(evidence, Evidence::Unreadable));
    }
    assert!(matches!(
        lazer_with(0, &root, |_, _| denied(), |_| Ok("2026.921.0".to_owned())),
        Evidence::Client(Ok(_))
    ));
}

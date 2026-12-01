//! Startup outcome helpers shared by `run_cli` and the binary's exit status.

use std::{future::Future, io, path::Path};

use crate::app::{ARCHIVE_WARNING, StartupGuard, StartupOutcome};

pub(super) const ALREADY_RUNNING_NO_DASHBOARD_MESSAGE: &str =
    "vosu is already running (dashboard is disabled; use the tray icon or vosu logs)";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum DaemonExit {
    Normal,
    Guarded(StartupGuard),
    AlreadyRunningNoDashboard,
}

#[derive(Debug)]
pub(super) struct StartupOwnerConflict;

impl std::fmt::Display for StartupOwnerConflict {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("another updater owner is still alive")
    }
}

impl std::error::Error for StartupOwnerConflict {}

/// Identifies the typed startup ownership conflict mapped by the binary to the
/// updater contract's dedicated exit status 75.
pub fn is_startup_owner_conflict(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|source| source.downcast_ref::<StartupOwnerConflict>().is_some())
}

pub(super) fn recovery_error_is_nonfatal(error: &crate::updater::UpdateError) -> bool {
    matches!(error, crate::updater::UpdateError::Quarantined(_))
}

pub(super) async fn finish_runtime_run(
    run_result: io::Result<StartupOutcome>,
    shutdown: impl Future<Output = io::Result<()>>,
) -> io::Result<()> {
    let shutdown_result = shutdown.await;
    match (run_result, shutdown_result) {
        (Err(run_error), _) => Err(run_error),
        (Ok(_), Err(shutdown_error)) => Err(shutdown_error),
        (Ok(_), Ok(())) => Ok(()),
    }
}

pub(super) fn startup_guard_dialog_message(guard: StartupGuard, logs_dir: Option<&Path>) -> String {
    let body = match guard {
        StartupGuard::Archive => ARCHIVE_WARNING.replace("%vosu%", "vosu"),
    };
    append_log_hint(body, logs_dir)
}

#[cfg(windows)]
pub(super) fn windows_storage_notice(
    paths: &vosu_sys::platform::Paths,
    onedrive_bypass: bool,
) -> Option<String> {
    use vosu_sys::platform::WindowsStorage;
    let reason = match paths.windows_storage() {
        WindowsStorage::PortableOneDrive if !onedrive_bypass => {
            return Some("Existing portable data stays beside vosu. OneDrive can cause sync conflicts and slowdowns; move vosu and its data to a local folder to update.".into());
        }
        WindowsStorage::PortableReadOnly => {
            return Some("Existing portable data stays beside vosu, but its folder is not writable. Move vosu and its data to a writable folder to save changes.".into());
        }
        WindowsStorage::OneDriveFallback => "vosu is running from OneDrive",
        WindowsStorage::ReadOnlyFallback => "The vosu program folder is not writable",
        _ => return None,
    };
    Some(format!(
        "{reason}. Configuration: {}. Data: {}.",
        paths.config().display(),
        paths.data().display()
    ))
}

pub(super) fn startup_error_dialog_message(error: &io::Error, logs_dir: Option<&Path>) -> String {
    append_log_hint(format!("vosu could not start:\n{error}"), logs_dir)
}

fn append_log_hint(mut message: String, logs_dir: Option<&Path>) -> String {
    if let Some(dir) = logs_dir {
        message.push_str(&format!("\n\nLogs: {}", dir.display()));
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_storage_notice_reports_profile_then_preserved_portable_data() {
        use crate::app::EnvironmentSnapshot;
        use vosu_sys::platform::{BuildChannel, Paths};

        let root = tempfile::tempdir().unwrap();
        let onedrive = root.path().join("OneDrive");
        let program = onedrive.join("program");
        let config = root.path().join("Roaming");
        let data = root.path().join("Local");
        std::fs::create_dir_all(&program).unwrap();
        let environment = EnvironmentSnapshot::from_lookup(|name| {
            let path = match name {
                "APPDATA" => &config,
                "LOCALAPPDATA" => &data,
                "OneDriveConsumer" => &onedrive,
                _ => return None,
            };
            Some(path.as_os_str().into())
        });
        let resolver = super::super::SnapshotPathResolver {
            executable: program.join("vosu.exe"),
            launch: program.clone(),
            environment: &environment,
        };
        let paths = Paths::resolve(&resolver, BuildChannel::Release).unwrap();
        let notice = windows_storage_notice(&paths, false).unwrap();
        assert!(notice.contains(&format!("Configuration: {}", config.join("vosu").display())));
        assert!(notice.contains(&format!("Data: {}", data.join("vosu").display())));

        std::fs::create_dir(program.join("static")).unwrap();
        let paths = Paths::resolve(&resolver, BuildChannel::Release).unwrap();
        let notice = windows_storage_notice(&paths, false).unwrap();
        assert_eq!(paths.data(), program);
        assert!(notice.contains("Existing portable data stays beside vosu"));
        assert!(notice.contains("OneDrive can cause sync conflicts"));
        assert!(windows_storage_notice(&paths, true).is_none());
    }

    #[test]
    fn guard_dialog_messages_strip_log_markers_and_include_log_hint() {
        let logs = Path::new("/tmp/vosu-logs");
        let archive = startup_guard_dialog_message(StartupGuard::Archive, Some(logs));
        assert!(!archive.contains("%vosu%"));
        assert!(archive.contains("extract it to a folder"));
        assert!(archive.contains("Logs: /tmp/vosu-logs"));

        assert!(!startup_guard_dialog_message(StartupGuard::Archive, None).contains("Logs:"));
    }

    #[test]
    fn startup_error_dialog_message_includes_error_and_optional_logs() {
        let error = io::Error::other("address already in use");
        let with_logs = startup_error_dialog_message(&error, Some(Path::new("/var/log/vosu")));
        assert!(with_logs.contains("address already in use"));
        assert!(with_logs.contains("Logs: /var/log/vosu"));

        let without_logs = startup_error_dialog_message(&error, None);
        assert!(without_logs.contains("address already in use"));
        assert!(!without_logs.contains("Logs:"));
    }
}

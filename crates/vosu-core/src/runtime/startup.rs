//! Startup outcome helpers shared by `run_cli` and the binary's exit status.

use std::{future::Future, io, path::Path};

use crate::app::{
    ARCHIVE_WARNING, ONEDRIVE_MOVE_WARNING, ONEDRIVE_WARNING, StartupGuard, StartupOutcome,
};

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
        StartupGuard::OneDrive => format!(
            "{}\n{}",
            ONEDRIVE_WARNING.replace("%vosu%", "vosu"),
            ONEDRIVE_MOVE_WARNING.replace("%vosu%", "vosu"),
        ),
    };
    append_log_hint(body, logs_dir)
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

    #[test]
    fn guard_dialog_messages_strip_log_markers_and_include_log_hint() {
        let logs = Path::new("/tmp/vosu-logs");
        let archive = startup_guard_dialog_message(StartupGuard::Archive, Some(logs));
        assert!(!archive.contains("%vosu%"));
        assert!(archive.contains("extract it to a folder"));
        assert!(archive.contains("Logs: /tmp/vosu-logs"));

        let onedrive = startup_guard_dialog_message(StartupGuard::OneDrive, None);
        assert!(!onedrive.contains("%vosu%"));
        assert!(onedrive.contains("OneDrive"));
        assert!(onedrive.contains("move vosu"));
        assert!(!onedrive.contains("Logs:"));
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

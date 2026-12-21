//! The fixture launcher behind the management routes' approval gate.
use std::sync::{Arc, Mutex, PoisonError};

use crate::plugin::approval::ApprovedLaunch;
use crate::plugin::process::control::{StartupFailure, StartupStage};
use crate::plugin::test_support::RecordingLauncher;
use crate::plugin::{HostError, ProcessEndpoint, ProcessLaunch, ProcessLauncher};

pub(super) struct Approved {
    pub(super) inner: Arc<RecordingLauncher>,
    pub(super) digests: Mutex<Vec<[u8; 32]>>,
    /// A library digest whose child never becomes ready.
    pub(super) refuse: Mutex<Option<[u8; 32]>>,
}

/// Records each approved digest, then launches nothing real.
pub(super) struct ApprovedLauncher(pub(super) Arc<Approved>);

impl ApprovedLaunch for ApprovedLauncher {
    fn launch_approved(
        &self,
        launch: ProcessLaunch<'_>,
        library_sha256: [u8; 32],
    ) -> Result<Arc<dyn ProcessEndpoint>, HostError> {
        self.0
            .digests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(library_sha256);
        if *self.0.refuse.lock().unwrap_or_else(PoisonError::into_inner) == Some(library_sha256) {
            return Err(HostError::ProcessStartupFailed(StartupFailure::new(
                StartupStage::Library,
                "fixture",
                "the refused library never became ready",
            )));
        }
        self.0.inner.launch(launch)
    }
}

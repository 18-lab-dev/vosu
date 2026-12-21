use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::*;

/// How long to wait before scanning again for code osu! had not compiled yet.
const RETRY: Duration = Duration::from_secs(5);

/// Finds a signature osu! compiles only once the feature behind it is used.
///
/// The scan walks osu!'s whole address space, which can take seconds. It runs on its own thread
/// because the capture that needs the address also carries the judgement counts.
#[derive(Default)]
pub(super) struct BackgroundScan {
    running: Option<JoinHandle<Result<Option<usize>, MemoryError>>>,
    retry_at: Option<Instant>,
}

impl BackgroundScan {
    /// Returns the address once a scan has found it, starting a scan when none is running.
    pub(super) fn poll(
        &mut self,
        process: &ProcessHandle,
        signature: &'static str,
    ) -> Option<usize> {
        if let Some(scan) = self.running.take_if(|scan| scan.is_finished()) {
            if let Ok(Ok(Some(address))) = scan.join() {
                return Some(address);
            }
            self.retry_at = Some(Instant::now() + RETRY);
        }
        if self.running.is_none() && self.retry_at.is_none_or(|at| Instant::now() >= at) {
            let process = process.clone();
            self.running = std::thread::Builder::new()
                .name("vosu-stable-scan".into())
                .spawn(move || {
                    let pattern =
                        Pattern::parse(signature, false).map_err(|e| MemoryError::Backend {
                            operation: "parse stable pattern",
                            message: e.to_string(),
                        })?;
                    process.scan_first(&pattern)
                })
                .ok();
        }
        None
    }
}

impl Drop for BackgroundScan {
    /// The scan runs plugin code, so it must end before the plugin can unload. Session
    /// teardown cancels outstanding scans before it joins the reader that owns this one.
    fn drop(&mut self) {
        if let Some(scan) = self.running.take() {
            let _ = scan.join();
        }
    }
}

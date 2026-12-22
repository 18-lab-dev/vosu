//! Confirming a candidate: a process that only looks like osu! stays an
//! unidentified, hidden offer while [`crate::confirm`] looks for a real
//! client's files. It then becomes a session, or is declined.
//!
//! The first look runs at once. A client may still be unpacking, so a
//! periodic host timer repeats the look, [`MAX_LOOKS`] times in all, and
//! one log line reports the outcome. Every look runs on its own thread,
//! because it reads files. A process that turns into another program in
//! place (an AppImage launcher, a wrapper script) is offered again by core
//! with its new facts, so nothing here waits for that.

use std::thread;

use super::*;
use crate::confirm::{self, Evidence};

const LOOK_INTERVAL: Duration = Duration::from_millis(500);
/// About 3.5 s in all: a decline lands before core's own 5-second
/// "not identified" report (plugin-abi.md §6.2), so a lookalike is logged once.
pub(super) const MAX_LOOKS: u32 = 8;

pub(super) struct Candidate {
    identified: Identified,
    /// The process name, for the log.
    name: String,
    looks: u32,
    /// A look is running: a stalled filesystem must not pile up threads.
    looking: bool,
}

impl Candidate {
    /// Whether the timer named by this candidate's handle is running.
    pub(super) fn is_repeating(&self) -> bool {
        self.looks > 0
    }
}

/// What to do after a look, decided under the state lock.
enum Next {
    Register(String),
    Repeat,
    Decline(String),
    /// The files can't be looked at: core keeps the offer hidden and
    /// reports it.
    LeaveHidden,
}

impl<H: HostServices + Send + Sync + Clone + 'static, G: OffsetGenerator + 'static>
    OsuPlugin<H, G>
{
    pub(super) fn start_confirming(&self, handle: u64, name: String, identified: Identified) {
        {
            let mut state = self.state.lock().expect("plugin state mutex poisoned");
            if !state.live_handles.contains(&handle) {
                return;
            }
            state.candidates.insert(
                handle,
                Candidate {
                    identified: identified.clone(),
                    name,
                    looks: 0,
                    looking: true,
                },
            );
        }
        self.spawn_look(handle, identified);
    }

    /// The candidate's timer (its id is the handle) fired.
    pub(super) fn look_again(&self, fired: &TimerFired) {
        let identified = {
            let mut state = self.state.lock().expect("plugin state mutex poisoned");
            match state.candidates.get_mut(&fired.timer) {
                Some(candidate) if candidate.looking => return,
                Some(candidate) => {
                    candidate.looking = true;
                    Some(candidate.identified.clone())
                }
                None => None,
            }
        };
        match identified {
            Some(identified) => self.spawn_look(fired.timer, identified),
            // Settled while this fire was queued, or detached while the
            // timer was being set: make sure it is gone.
            None => {
                let _ = self.host.cancel_timer(fired.timer);
            }
        }
    }

    fn spawn_look(&self, handle: u64, identified: Identified) {
        let lookup = Arc::new(Lookup {
            host: Arc::clone(&self.host),
            state: Arc::clone(&self.state),
            scan_waiters: Arc::clone(&self.scan_waiters),
            loader: Arc::clone(&self.loader),
            runtime_handle: self.runtime_handle.clone(),
            handle,
            identified,
        });
        let threaded = Arc::clone(&lookup);
        let spawned = thread::Builder::new()
            .name("vosu-osu-confirm".to_owned())
            .spawn(move || threaded.run());
        match spawned {
            Ok(thread) => {
                let mut state = self.state.lock().expect("plugin state mutex poisoned");
                state.lookups.retain(|lookup| !lookup.is_finished());
                state.lookups.push(thread);
            }
            // Out of threads: look inline rather than lose the client.
            Err(_) => lookup.run(),
        }
    }
}

/// One look at one candidate, with everything registering it needs.
struct Lookup<H: HostServices + Send + Sync + Clone + 'static, G: OffsetGenerator + 'static> {
    host: Arc<H>,
    state: Arc<Mutex<PluginState>>,
    scan_waiters: Arc<ScanWaiters>,
    loader: Arc<LazerOffsetLoader<G>>,
    runtime_handle: Handle,
    handle: u64,
    identified: Identified,
}

impl<H: HostServices + Send + Sync + Clone + 'static, G: OffsetGenerator + 'static> Lookup<H, G> {
    fn run(&self) {
        self.act_on(confirm::look(&self.identified));
    }

    fn act_on(&self, evidence: Evidence) {
        let Some((mut next, mut name, repeating)) = self.settle(&evidence, false) else {
            return; // Detached, or the plugin is shutting down.
        };
        if matches!(next, Next::Repeat) {
            if repeating
                || self.host.set_timer(self.handle, Some(LOOK_INTERVAL)) == vosu_status::VOSU_OK
            {
                return;
            }
            // No timer to repeat with (the per-plugin cap): this look decides.
            let Some(settled) = self.settle(&evidence, true) else {
                return;
            };
            (next, name, _) = settled;
        } else if repeating {
            let _ = self.host.cancel_timer(self.handle);
        }
        match next {
            Next::Register(version) => {
                if let Evidence::Client(Err(error)) = &evidence {
                    self.log(
                        LogLevel::Warn,
                        &format!(
                            "osu!lazer (PID {}) has no version vosu knows how to read: {error}",
                            self.identified.pid
                        ),
                    );
                }
                let _ = register_session(
                    &self.host,
                    &self.state,
                    &self.scan_waiters,
                    &self.loader,
                    &self.runtime_handle,
                    self.handle,
                    &self.identified,
                    version,
                );
            }
            Next::Decline(reason) => {
                self.log(
                    LogLevel::Info,
                    &format!(
                        "Ignoring PID {} ({name}): it is named like osu!, but no client is installed in {}: {reason}",
                        self.identified.pid,
                        self.identified.executable_root.display()
                    ),
                );
                let _ = send_decline(self.host.as_ref(), self.handle);
            }
            Next::LeaveHidden | Next::Repeat => {}
        }
    }

    fn log(&self, level: LogLevel, message: &str) {
        let _ = self.host.log(level, message, CborValue::Map(Vec::new()));
    }

    /// Counts this look and picks the next step; a settled candidate leaves
    /// the map in the same critical section, so it is settled exactly once.
    /// Also returns the process name and whether its timer is running.
    fn settle(&self, evidence: &Evidence, last: bool) -> Option<(Next, String, bool)> {
        let mut state = self.state.lock().expect("plugin state mutex poisoned");
        let candidate = state.candidates.get_mut(&self.handle)?;
        let repeating = candidate.is_repeating();
        candidate.looks += 1;
        candidate.looking = false;
        let next = match evidence {
            Evidence::Client(version) => Next::Register(
                version
                    .as_ref()
                    .map_or_else(|_| String::new(), Clone::clone),
            ),
            _ if !last && candidate.looks < MAX_LOOKS => {
                return Some((Next::Repeat, String::new(), repeating));
            }
            Evidence::Absent(reason) => Next::Decline(reason.clone()),
            Evidence::Unreadable => Next::LeaveHidden,
        };
        let name = state
            .candidates
            .remove(&self.handle)
            .map(|candidate| candidate.name)
            .unwrap_or_default();
        Some((next, name, repeating))
    }
}

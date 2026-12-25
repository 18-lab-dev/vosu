//! Prints every thread's stack when one replay runs far longer than it ever
//! should. A golden test once hung on hosted Windows until nextest killed it
//! (CI run 51760151272), which left no trace of where. This only reports:
//! the replay keeps running and nextest's limit still decides the result.
use std::{
    path::Path,
    process::{Command, Stdio},
    sync::mpsc::{RecvTimeoutError, SyncSender, sync_channel},
    time::Duration,
};

/// Replays take about a second on hosted Windows. The report needs a few
/// seconds and must be out before nextest ends the test at 60 s.
const STALLED: Duration = Duration::from_secs(30);

/// Watches from creation until drop.
pub struct Watch(#[expect(dead_code, reason = "dropping it ends the watch")] SyncSender<()>);

impl Watch {
    pub fn start() -> Self {
        let (done, dropped) = sync_channel(0);
        std::thread::spawn(move || {
            if dropped.recv_timeout(STALLED) == Err(RecvTimeoutError::Timeout) {
                eprintln!("a replay is still running after {STALLED:?}; thread stacks:");
                report();
            }
        });
        Self(done)
    }
}

/// Runs the Windows SDK's console debugger, which hosted runners have, on
/// this process. It attaches without owning the process, so its exit leaves
/// the test running. It prints stacks only: a dump would hold the process's
/// memory and environment, and CI logs are public.
fn report() {
    let kits = std::env::var_os("ProgramFiles(x86)").unwrap_or_default();
    let executable = std::env::current_exe().unwrap_or_default();
    let mut debugger =
        Command::new(Path::new(&kits).join(r"Windows Kits\10\Debuggers\x64\cdb.exe"));
    debugger
        .args(["-pv", "-p", &std::process::id().to_string()])
        // Rust executables name their PDB without a directory.
        .arg("-y")
        .arg(executable.parent().unwrap_or(Path::new("")))
        .args(["-c", ".lines -e; !runaway 7; ~*kn 70; !locks; q"])
        .stdin(Stdio::null());
    match debugger.status() {
        Ok(status) => eprintln!("cdb: {status}"),
        Err(error) => eprintln!("no thread stacks, cdb did not start: {error}"),
    }
}

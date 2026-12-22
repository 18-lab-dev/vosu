//! Whether a process that only *looks* like osu! belongs to a real client.
//!
//! The matcher accepts a process by name, and test stand-ins, wrapper
//! scripts and AppImage helpers carry osu!'s name too. A candidate counts
//! as a client once the client's own files are beside its executable:
//!
//! - lazer: a readable `osu!.deps.json` naming osu!. Offsets come from that
//!   file's version, so a process without it could never be read anyway. A
//!   version vosu has no offsets for still counts, as does a fork whose
//!   version vosu can't parse;
//! - stable: one of the libraries stable always ships, beside the executable
//!   or in the resolved osu! folder. (Under Wine the attach facts already
//!   prove it, [`crate::classify::decide`].)
//!
//! Game memory is never consulted, so a client vosu has no permission to
//! read still becomes a session and the dashboard can say what is wrong.

use std::io;
use std::path::Path;

use vosu_osu_model::enums::ClientType;
use vosu_osu_reader::memory::lazer_version::{
    LazerVersionError, discover_for_process, discover_from_root,
};

use crate::classify::Identified;

/// What one look at a candidate's installation showed.
#[derive(Debug)]
pub enum Evidence {
    /// A real client. `Err` carries why its lazer version is unknown.
    Client(Result<String, LazerVersionError>),
    /// The folder was readable and holds no such client (yet).
    Absent(String),
    /// The folder could not be looked at, which proves nothing either way.
    Unreadable,
}

/// Libraries installed beside every stable `osu!.exe`.
const STABLE_FILES: [&str; 5] = [
    "osu!auth.dll",
    "osu!gameplay.dll",
    "osu!ui.dll",
    "bass.dll",
    "OpenTK.dll",
];

/// Looks for the client `candidate` claims to be. Blocking file reads:
/// never call it on a dispatch thread.
#[must_use]
pub fn look(candidate: &Identified) -> Evidence {
    let lazer = || {
        lazer_with(
            candidate.pid,
            &candidate.executable_root,
            discover_for_process,
            discover_from_root,
        )
    };
    match candidate.client {
        ClientType::Lazer => lazer(),
        // A tournament manager is always presented as stable, lazer's too.
        ClientType::Stable => {
            let beside = stable(&candidate.executable_root);
            if matches!(beside, Evidence::Client(_)) {
                return beside;
            }
            if matches!(stable(&candidate.root), Evidence::Client(_))
                || matches!(lazer(), Evidence::Client(_))
            {
                return Evidence::Client(Ok(String::new()));
            }
            beside
        }
    }
}

/// Reads the version through the target's own filesystem view first, so a
/// sandboxed client is found, then through the daemon's view of the same
/// folder. An empty (absent) folder never becomes a cwd-relative read.
fn lazer_with(
    pid: u32,
    executable_root: &Path,
    for_process: fn(u32, &Path) -> Result<String, LazerVersionError>,
    from_root: fn(&Path) -> Result<String, LazerVersionError>,
) -> Evidence {
    let target_view = lazer_evidence(for_process(pid, executable_root));
    if matches!(target_view, Evidence::Client(_)) || !executable_root.is_absolute() {
        return target_view;
    }
    match (target_view, lazer_evidence(from_root(executable_root))) {
        (_, client @ Evidence::Client(_)) => client,
        (Evidence::Unreadable, _) | (_, Evidence::Unreadable) => Evidence::Unreadable,
        (absent, _) => absent,
    }
}

fn lazer_evidence(version: Result<String, LazerVersionError>) -> Evidence {
    match version {
        Ok(_) | Err(LazerVersionError::Unversioned | LazerVersionError::Invalid(_)) => {
            Evidence::Client(version)
        }
        Err(LazerVersionError::MissingProcessRoot) => Evidence::Unreadable,
        Err(LazerVersionError::Io(error)) if !is_absence(&error) => Evidence::Unreadable,
        // Includes a file that is still being written.
        Err(error) => Evidence::Absent(error.to_string()),
    }
}

fn stable(executable_root: &Path) -> Evidence {
    if !executable_root.is_absolute() {
        return Evidence::Unreadable;
    }
    let mut unreadable = false;
    for name in STABLE_FILES {
        match std::fs::metadata(executable_root.join(name)) {
            Ok(file) if file.is_file() => return Evidence::Client(Ok(String::new())),
            Ok(_) => {}
            Err(error) => unreadable |= !is_absence(&error),
        }
    }
    if unreadable {
        Evidence::Unreadable
    } else {
        Evidence::Absent("none of osu!stable's libraries are there".to_owned())
    }
}

fn is_absence(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory | io::ErrorKind::InvalidData
    )
}

#[cfg(test)]
mod tests;

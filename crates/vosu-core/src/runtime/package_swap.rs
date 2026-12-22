//! Replacing one local package folder with a staged one so that the old one can
//! come back. The old folder waits in a hidden sibling until its successor is
//! known to work; discovery skips dot-names. [`settle_interrupted`] finishes
//! what a crash left behind.
use std::{
    io,
    path::{Path, PathBuf},
};

use vosu_net::streaming::rename_directory_no_replace;

/// The hidden sibling a replaced package waits in.
pub(super) const REPLACED_PREFIX: &str = ".replaced-";
/// The hidden sibling of a package that did not work, until it is deleted.
const FAILED_PREFIX: &str = ".failed-";

pub(super) fn backup_path(destination: &Path, prefix: &str) -> io::Result<PathBuf> {
    let name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "package folder name"))?;
    Ok(destination.with_file_name(format!("{prefix}{name}")))
}

fn remove(folder: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(folder) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Moves the package at `destination` to `backup`, if there is one, runs
/// `before_visible` and publishes `source`. After an error the old package may
/// still be in `backup`: see [`take_back`].
pub(super) fn publish(
    source: &Path,
    destination: &Path,
    backup: Option<&Path>,
    before_visible: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    if let Some(backup) = backup {
        remove(backup)?;
        rename_directory_no_replace(destination, backup)?;
    }
    before_visible()?;
    rename_directory_no_replace(source, destination)
}

/// Undoes a [`publish`] that failed, so `destination` is either untouched or
/// vacant.
pub(super) fn take_back(destination: &Path, backup: Option<&Path>) -> io::Result<()> {
    match backup {
        Some(backup) if backup.symlink_metadata().is_ok() => {
            rename_directory_no_replace(backup, destination)
        }
        _ => Ok(()),
    }
}

/// Replaces the published package with the old one. The published files get
/// out of the way first, so that from then on a crash brings the old package
/// back, and `before_visible` runs in between.
pub(super) fn restore(
    destination: &Path,
    backup: Option<&Path>,
    before_visible: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let failed = backup_path(destination, FAILED_PREFIX)?;
    remove(&failed)?;
    match rename_directory_no_replace(destination, &failed) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    before_visible()?;
    take_back(destination, backup)?;
    discard(Some(failed));
    Ok(())
}

pub(super) fn discard(backup: Option<PathBuf>) {
    if let Some(backup) = backup
        && let Err(error) = remove(&backup)
    {
        tracing::warn!(path = %backup.display(), %error, "could not remove the replaced package folder");
    }
}

/// Settles replacements a crash interrupted: a package whose successor was
/// never published is restored, after `before_restore` for its folder name,
/// and one whose successor was published is removed.
pub(super) fn settle_interrupted(
    root: &Path,
    prefix: &str,
    before_restore: impl Fn(&str) -> io::Result<()>,
) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name
            .to_str()
            .is_some_and(|name| name.starts_with(FAILED_PREFIX))
        {
            discard(Some(entry.path()));
            continue;
        }
        let Some(folder) = name
            .to_str()
            .and_then(|name| name.strip_prefix(prefix))
            .filter(|folder| !folder.is_empty() && !folder.starts_with('.'))
        else {
            continue;
        };
        let backup = entry.path();
        let target = root.join(folder);
        let settled = match target.symlink_metadata() {
            Ok(_) => std::fs::remove_dir_all(&backup),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                before_restore(folder).and_then(|()| rename_directory_no_replace(&backup, &target))
            }
            Err(error) => Err(error),
        };
        if let Err(error) = settled {
            tracing::warn!(path = %backup.display(), %error, "could not settle an interrupted package replacement");
        }
    }
}

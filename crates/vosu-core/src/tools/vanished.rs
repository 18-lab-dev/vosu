//! Trust goes with a tool that was deleted by hand.
//!
//! Trust is saved by tool id, so without this the next package with that id
//! would inherit it. But a missing folder is no proof: the tools folder may be
//! unreadable, or on a drive that is not mounted and has left an empty folder
//! in its place. Therefore a trusted tool remembers the tools folder it was
//! seen in, by the token in that folder's [`MARKER`]. Its trust goes only once
//! the folder with the same token has been without the tool for [`GRACE`].
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write as _},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use super::{Entry, PackageKind, ToolRegistry, replaces::edit_saved, secret};

const MARKER: &str = ".vosu-tools-folder";
/// Longer than anyone takes to replace a folder by hand.
pub(crate) const GRACE: Duration = Duration::from_secs(60);

/// When each trusted tool was first found missing.
pub(super) type Missing = BTreeMap<String, Instant>;

fn read_token(root: &Path) -> io::Result<String> {
    let token = fs::read_to_string(root.join(MARKER))?;
    if token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(token)
    } else {
        Err(io::ErrorKind::InvalidData.into())
    }
}

fn token(root: &Path) -> io::Result<String> {
    match read_token(root) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        known => return known,
    }
    let token = secret()?;
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    file.write_all(token.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist_noclobber(root.join(MARKER))?;
    Ok(token)
}

/// Whether `name` is the folder of `id`, or a hidden one that waits for it to
/// return.
fn belongs_to(name: &str, id: &str) -> bool {
    name == id
        || [".replaced-", ".catalog-"]
            .iter()
            .any(|prefix| name.strip_prefix(prefix) == Some(id))
        || name
            .strip_prefix(".vosu-backup-")
            .and_then(|rest| rest.strip_prefix(id))
            .is_some_and(|rest| rest.starts_with('-'))
}

impl ToolRegistry {
    /// Runs after every discovery, whose gate the caller holds.
    pub(crate) fn forget_vanished(&self, now: Instant) {
        let entries: Vec<Arc<Entry>> = self.entries.lock().values().cloned().collect();
        let present: BTreeSet<&str> = entries.iter().map(|entry| entry.id.as_str()).collect();
        let (mut unmarked, mut gone) = (Vec::new(), Vec::new());
        for (id, state) in self.saved.lock().iter() {
            // What 1.x saved about a tool belongs to the migration.
            if !state.trusted || state.official || state.catalog_source.is_some() {
                continue;
            }
            if present.contains(id.as_str()) {
                unmarked.push((id.clone(), state.folder.clone()));
            } else if let Some(folder) = &state.folder {
                gone.push((id.clone(), folder.clone()));
            }
        }
        unmarked.retain(|(id, _)| {
            entries
                .iter()
                .any(|entry| entry.id == *id && entry.root.parent() == Some(&self.data))
        });
        self.mark_seen(unmarked);
        gone.retain(|(id, _)| {
            let recorded = self
                .catalog
                .as_ref()
                .and_then(|store| store.map_record(PackageKind::Tool, id, |_| ()));
            recorded.is_none()
        });
        // A folder whose manifest cannot be read may be any of them.
        let unknown = entries.iter().any(|entry| {
            entry.manifest.is_none() && !entry.legacy && entry.root.parent() == Some(&self.data)
        });
        let mut missing = self.missing.lock();
        if gone.is_empty() || unknown {
            return missing.clear();
        }
        let Some((token, names)) = self.whole_folder() else {
            return missing.clear();
        };
        gone.retain(|(id, folder)| {
            *folder == token && !names.iter().any(|name| belongs_to(name, id))
        });
        missing.retain(|id, _| gone.iter().any(|(known, _)| known == id));
        gone.retain(|(id, _)| {
            let since = *missing.entry(id.clone()).or_insert(now);
            now.saturating_duration_since(since) >= GRACE
        });
        if gone.is_empty() {
            return;
        }
        let forgotten = edit_saved(&self.config, Some(self), |saved| {
            for (id, _) in &gone {
                if let Some(state) = saved.get_mut(id) {
                    state.trusted = false;
                    state.folder = None;
                }
            }
            Ok(true)
        });
        match forgotten {
            Ok(()) => {
                for (id, _) in gone {
                    tracing::info!(tool = %id, "its folder was deleted, so vosu no longer trusts this tool id");
                }
            }
            Err(error) => tracing::warn!(%error, "could not forget the trust of deleted tools"),
        }
    }

    /// Remembers that these trusted tools are in the tools folder as it is now.
    fn mark_seen(&self, mut tools: Vec<(String, Option<String>)>) {
        if tools.is_empty() {
            return;
        }
        let known = self.folder_token.lock().clone();
        tools.retain(|(_, folder)| folder.is_none() || *folder != known);
        if tools.is_empty() {
            return;
        }
        let marked = token(&self.data).and_then(|token| {
            edit_saved(&self.config, Some(self), |saved| {
                let mut changed = false;
                for (id, _) in &tools {
                    if let Some(state) = saved.get_mut(id)
                        && state.folder.as_ref() != Some(&token)
                    {
                        state.folder = Some(token.clone());
                        changed = true;
                    }
                }
                Ok(changed)
            })?;
            *self.folder_token.lock() = Some(token);
            Ok(())
        });
        if let Err(error) = marked {
            tracing::debug!(%error, "the tools folder cannot be marked; the trust of deleted tools stays");
        }
    }

    /// The tools folder's token and every name in it, or `None` if any of it
    /// cannot be read.
    fn whole_folder(&self) -> Option<(String, Vec<String>)> {
        let names = fs::read_dir(&self.data)
            .and_then(|entries| {
                entries
                    .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
                    .collect::<io::Result<Vec<_>>>()
            })
            .ok()?;
        // Read last: the folder listed above is the one with this token.
        Some((read_token(&self.data).ok()?, names))
    }
}

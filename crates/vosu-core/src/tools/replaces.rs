//! Roll-forward recovery of a 1.x catalog identity migration (`replaces`).
//! Official 2.0 intents reuse its no-overwrite moves and saved-state
//! publication, but their new package tree belongs to the catalog install journal.
use super::*;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Replacement {
    old: String,
    new: String,
    state: Saved,
    data: bool,
    settings: bool,
    cache: bool,
}

fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
fn sync_parent(path: &Path) -> io::Result<()> {
    fs::File::open(
        path.parent()
            .ok_or_else(|| io::Error::other("missing parent"))?,
    )?
    .sync_all()
}
#[cfg(windows)]
fn sync_parent(_: &Path) -> io::Result<()> {
    Ok(())
}

// std::fs::rename can overwrite an empty directory on Unix. Neither a user
// folder nor settings may be clobbered, including between check and rename.
#[cfg(target_os = "linux")]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to_c = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both paths are live NUL-terminated C strings; no pointers escape.
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to_c.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    sync_parent(to)?;
    Ok(())
}
#[cfg(windows)]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};
    let from: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: both paths are live NUL-terminated UTF-16 strings.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn move_once(from: &Path, to: &Path, present: bool) -> io::Result<()> {
    match (exists(from)?, exists(to)?, present) {
        (true, false, true) => {
            fs::create_dir_all(
                to.parent()
                    .ok_or_else(|| io::Error::other("missing parent"))?,
            )?;
            rename_new(from, to)?;
            sync_parent(from)
        }
        (false, true, true) | (false, false, false) => Ok(()),
        _ => Err(io::Error::other(format!(
            "replacement storage conflict: {} -> {}",
            from.display(),
            to.display()
        ))),
    }
}

impl ToolRegistry {
    #[cfg(test)]
    fn replacement_journal(&self) -> PathBuf {
        self.config.join("tool-replacement.json")
    }
    #[cfg(test)]
    fn replacement_stage(&self) -> PathBuf {
        // Nested below a directory without a manifest: discovery never sees it.
        self.data.join(".replacement-stage").join("package")
    }
    pub(super) fn recover_replacement(&self) -> Result<(), String> {
        let recovered = recover_legacy(&self.config, &self.data, &self.cache, Some(self))
            .map_err(|e| format!("tool replacement recovery: {e}"))?;
        if let Some(old) = recovered {
            self.invalidate_tool(&old);
        }
        Ok(())
    }
}

fn validate_ids(old: &str, new: &str) -> io::Result<()> {
    if !crate::server::ids::valid_id(old) || !crate::server::ids::valid_id(new) || old == new {
        return Err(io::Error::other("invalid tool replacement identity"));
    }
    Ok(())
}

fn recover_legacy(
    config: &Path,
    data: &Path,
    cache: &Path,
    registry: Option<&ToolRegistry>,
) -> io::Result<Option<String>> {
    let path = config.join("tool-replacement.json");
    let bytes = match vosu_sys::platform::read_published(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let tx: Replacement = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    validate_ids(&tx.old, &tx.new)?;
    if !tx.state.trusted
        || tx.state.catalog_source.is_none()
        || !tx.state.replaces.contains(&tx.old)
    {
        return Err(io::Error::other("invalid tool replacement journal"));
    }
    let stage = data.join(".replacement-stage");
    let durable_data = data.with_file_name("tool-data");
    let settings = |id: &str| config.join("settings").join(format!("{id}.json"));
    move_once(&stage.join("package"), &data.join(&tx.new), true)?;
    move_once(
        &durable_data.join(&tx.old),
        &durable_data.join(&tx.new),
        tx.data,
    )?;
    move_once(&settings(&tx.old), &settings(&tx.new), tx.settings)?;
    move_once(&cache.join(&tx.old), &cache.join(&tx.new), tx.cache)?;
    edit_saved(config, registry, |saved| {
        saved.remove(&tx.old);
        saved.insert(tx.new, tx.state);
        Ok(true)
    })?;
    let old_root = data.join(&tx.old);
    if exists(&old_root)? {
        fs::remove_dir_all(&old_root)?;
        sync_parent(&old_root)?;
    }
    if exists(&stage)? {
        fs::remove_dir(&stage)?;
        sync_parent(&stage)?;
    }
    fs::remove_file(&path)?;
    sync_parent(&path)?;
    Ok(Some(tx.old))
}

pub(crate) fn recover_legacy_before_migration(
    config: &Path,
    data: &Path,
    cache: &Path,
) -> io::Result<()> {
    recover_legacy(
        &config.join("tools"),
        &data.join("tools"),
        &cache.join("tools"),
        None,
    )?;
    Ok(())
}

fn read_saved(path: &Path) -> io::Result<BTreeMap<String, Saved>> {
    match vosu_sys::platform::read_published(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(error) => Err(error),
    }
}

pub(super) fn edit_saved(
    config: &Path,
    registry: Option<&ToolRegistry>,
    edit: impl FnOnce(&mut BTreeMap<String, Saved>) -> io::Result<bool>,
) -> io::Result<()> {
    let path = config.join("state.json");
    if let Some(registry) = registry {
        let mut saved = registry.saved.lock();
        let mut next = saved.clone();
        if edit(&mut next)? {
            atomic_json(&path, &next)?;
            *saved = next;
        }
    } else {
        let mut saved = read_saved(&path)?;
        if edit(&mut saved)? {
            atomic_json(&path, &saved)?;
        }
    }
    Ok(())
}

fn preference_paths(
    config: &Path,
    kind: PackageKind,
    old: &str,
    new: &str,
    af2: bool,
) -> impl Iterator<Item = (PathBuf, PathBuf)> {
    let files: &[(&str, &str)] = match kind {
        // AF.2 partitions and copies allowlisted keys, never renaming the
        // whole legacy settings file into the web-facing store.
        PackageKind::Tool if !af2 => &[("tools/settings", ".json")],
        PackageKind::Overlay => &[
            ("settings", ".settings.toml"),
            ("settings", ".settings.values.toml"),
            ("settings", ".settings.json"),
            ("settings", ".values.json"),
        ],
        _ => &[],
    };
    files.iter().map(move |(dir, suffix)| {
        let root = config.join(dir);
        (
            root.join(format!("{old}{suffix}")),
            root.join(format!("{new}{suffix}")),
        )
    })
}

pub(crate) fn validate_legacy_replacement(
    config: &Path,
    kind: PackageKind,
    old: &str,
    new: &str,
    af2: bool,
) -> io::Result<()> {
    validate_ids(old, new)?;
    if kind == PackageKind::Tool && read_saved(&config.join("tools/state.json"))?.contains_key(new)
    {
        return Err(io::Error::other("replacement preferences already exist"));
    }
    for (from, to) in preference_paths(config, kind, old, new, af2) {
        if exists(&from)? && exists(&to)? {
            return Err(io::Error::other("replacement preferences already exist"));
        }
    }
    Ok(())
}

pub(crate) fn finish_legacy_replacement(
    config: &Path,
    registry: Option<&ToolRegistry>,
    kind: PackageKind,
    old: &str,
    new: &str,
    af2: bool,
    keep_legacy_record: bool,
) -> io::Result<()> {
    validate_ids(old, new)?;
    for (from, to) in preference_paths(config, kind, old, new, af2) {
        if exists(&from)? {
            move_once(&from, &to, true)?;
        }
    }
    if kind == PackageKind::Overlay {
        let path = config.join("tools/overlay-catalog-state.json");
        let mut records: BTreeMap<String, serde_json::Value> =
            match vosu_sys::platform::read_published(&path) {
                Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other)?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error),
            };
        if records.remove(old).is_some() {
            atomic_json(&path, &records)?;
        }
        return Ok(());
    }
    edit_saved(&config.join("tools"), registry, |saved| {
        let Some(mut state) = saved.get(old).cloned() else {
            return Ok(false);
        };
        state.official = false;
        state.catalog_source = None;
        state.replaces.clear();
        if let Some(existing) = saved.get(new) {
            if !keep_legacy_record || existing != &state {
                return Err(io::Error::other("replacement preferences already exist"));
            }
            return Ok(false);
        }
        if !keep_legacy_record {
            saved.remove(old);
        }
        saved.insert(new.to_owned(), state);
        Ok(true)
    })?;
    if let Some(registry) = registry {
        registry.invalidate_tool(old);
    }
    Ok(())
}

pub(crate) fn retire_legacy_tool(
    config: &Path,
    registry: Option<&ToolRegistry>,
    old: &str,
    has_web_successor: bool,
) -> io::Result<()> {
    edit_saved(&config.join("tools"), registry, |saved| {
        if !has_web_successor {
            return Ok(saved.remove(old).is_some());
        }
        let Some(state) = saved.get_mut(old) else {
            return Ok(false);
        };
        // Keep web preferences until the user installs the separate successor.
        let changed = state.official || state.catalog_source.is_some();
        state.official = false;
        state.catalog_source = None;
        Ok(changed)
    })
}

#[cfg(test)]
#[path = "replaces_tests.rs"]
mod tests;

//! One-time copy of tosu's settings and overlays into vosu's folders on Linux.
//!
//! tosu's folders are only read, so the user can go back to tosu. The copy is
//! `tosu.env`, `settings/` and the overlay folder; tosu's cache and logs are of
//! no use to vosu.
//!
//! `<config>/tosu-import.json` records the decision and the progress of the two
//! steps (settings in the config root, overlays in the data root):
//!
//! 1. Without a record, the import starts only if vosu has no state of its own.
//!    Folders alone prove nothing: startup, a log or an alpha create them.
//! 2. `pending`: everything is copied into `<root>/tosu-import.partial`. A start
//!    that finds this state discards the partial copy and copies again.
//! 3. `copied`: the staged entries are renamed into place unless vosu already
//!    has one of that name. A start that finds this state goes on with what is
//!    left in the stage and does not read that part of tosu again, so an overlay
//!    that was published and then deleted by the user cannot return.
//! 4. `done`: the step never runs again.
//!
//! A failure never stops vosu: the step keeps its state for the next start.

use std::fs::{self, DirBuilder, File, FileTimes, Metadata, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::config::{MAX_CONFIG_BYTES, OVERLAY_HOST_LEGACY_KEY, snapshot_legacy_config};
use super::journal::{JOURNAL_FILENAME, atomic_publish_bytes};
use super::{ImportReport, MigrationError, MigrationSchemas};
use crate::config::{PRE_RENAME_ENV_FILENAME, parse_env, without_env_binding};

/// Marks a write that the tests can make fail or end the process at.
macro_rules! fault {
    ($path:expr) => {
        #[cfg(test)]
        tests::fault().at($path)?;
    };
}

const RECORD: &str = "tosu-import.json";
const RECORD_VERSION: u32 = 1;
const STAGE: &str = "tosu-import.partial";

/// What may exist in vosu's config or data root before the first import: the
/// alpha's own root, logs, and the credentials of a running instance. Any other
/// file is state of an existing installation.
const INCIDENTAL: [&str; 4] = ["prerelease", "logs", "broker.json", "control.sock"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Step {
    Pending,
    Copied,
    Done,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u32,
    settings: Step,
    overlays: Step,
}

/// vosu's roots, tosu's sibling roots and the directory vosu was started in.
#[derive(Debug)]
pub struct TosuImportRoots {
    config: PathBuf,
    data: PathBuf,
    tosu_config: PathBuf,
    tosu_data: PathBuf,
    /// All of tosu's roots, as spelled and as resolved.
    tosu: Vec<PathBuf>,
    launch: PathBuf,
}

#[derive(Debug, thiserror::Error)]
#[error("{}: {error}", .path.display())]
struct ImportError {
    path: PathBuf,
    error: io::Error,
}

type Result<T, E = ImportError> = std::result::Result<T, E>;

/// Names the file an I/O error is about.
trait At<T> {
    fn at(self, path: &Path) -> Result<T>;
}

impl<T> At<T> for io::Result<T> {
    fn at(self, path: &Path) -> Result<T> {
        self.map_err(|error| ImportError {
            path: path.to_owned(),
            error,
        })
    }
}

#[derive(Default)]
struct Findings {
    settings: bool,
    overlays: usize,
    skipped: Vec<PathBuf>,
    notes: Vec<String>,
    errors: Vec<ImportError>,
}

impl TosuImportRoots {
    pub fn new(config: &Path, data: &Path, cache: &Path, launch: &Path) -> Self {
        let [tosu_config, tosu_data, tosu_cache] =
            [config, data, cache].map(|root| root.with_file_name("tosu"));
        let mut tosu = Vec::with_capacity(6);
        for root in [&tosu_config, &tosu_data, &tosu_cache] {
            tosu.extend(fs::canonicalize(root));
            tosu.push(root.clone());
        }
        Self {
            config: config.to_owned(),
            data: data.to_owned(),
            tosu_config,
            tosu_data,
            tosu,
            launch: launch.to_owned(),
        }
    }

    fn tosu_exists(&self) -> bool {
        self.tosu_config.join(PRE_RENAME_ENV_FILENAME).exists()
            || self.tosu_config.join("settings").exists()
            || self.tosu_data.join("static").exists()
    }

    fn in_tosu(&self, path: &Path) -> bool {
        self.tosu.iter().any(|root| path.starts_with(root))
    }

    /// The overlay folder to copy, or `None` if the user keeps it outside tosu's
    /// own folders: then it is the user's, and vosu uses it where it is.
    fn overlay_source(&self, env: Option<&[u8]>) -> Option<PathBuf> {
        let configured = env
            .and_then(|env| {
                parse_env(&String::from_utf8_lossy(env)).remove(OVERLAY_HOST_LEGACY_KEY)
            })
            .filter(|path| !path.is_empty() && !path.eq_ignore_ascii_case("./static"));
        let Some(configured) = configured else {
            return Some(self.tosu_data.join("static"));
        };
        let path = self.launch.join(configured);
        (self.in_tosu(&normalize(&path)) || self.in_tosu(&resolve(&path))).then_some(path)
    }
}

/// Runs or finishes the import. It does not fail: problems are in the report.
#[cold]
#[inline(never)]
pub fn import_from_tosu(roots: &TosuImportRoots, schemas: &MigrationSchemas) -> ImportReport {
    let mut findings = Findings::default();
    if let Err(error) = import(roots, schemas, &mut findings) {
        findings.errors.push(error);
    }
    findings.report(&roots.config.join(RECORD))
}

fn import(
    roots: &TosuImportRoots,
    schemas: &MigrationSchemas,
    findings: &mut Findings,
) -> Result<()> {
    let record_path = roots.config.join(RECORD);
    match load_record(&record_path)? {
        Some(record) if record.settings == Step::Done && record.overlays == Step::Done => {
            return Ok(());
        }
        None if !roots.tosu_exists() => return Ok(()),
        _ => {}
    }
    // A second launch waits here instead of discarding the first one's stage,
    // then reads what the first one recorded. Without lock support on the
    // filesystem only that protection is lost.
    let lock = File::open(&roots.config).at(&roots.config)?;
    let _ = lock.lock();
    let mut record = match load_record(&record_path)? {
        Some(record) => record,
        None if has_state(&roots.config)? || has_state(&roots.data)? => return Ok(()),
        None => {
            let record = Record {
                version: RECORD_VERSION,
                settings: Step::Pending,
                overlays: Step::Pending,
            };
            save_record(&record_path, &record)?;
            record
        }
    };
    let env = if record.settings == Step::Pending || record.overlays == Step::Pending {
        read_env(&roots.tosu_config.join(PRE_RENAME_ENV_FILENAME))?
    } else {
        None
    };
    let overlays = roots.overlay_source(env.as_deref());

    // A failure of one step does not hold up the other.
    if let Err(error) = import_settings(
        roots,
        schemas,
        env.as_deref(),
        overlays.is_some(),
        &mut record,
        findings,
    ) {
        findings.errors.push(error);
    }
    import_overlays(roots, overlays.as_deref(), &mut record, findings)
}

fn import_settings(
    roots: &TosuImportRoots,
    schemas: &MigrationSchemas,
    env: Option<&[u8]>,
    overlays_copied: bool,
    record: &mut Record,
    findings: &mut Findings,
) -> Result<()> {
    if record.settings == Step::Done {
        return Ok(());
    }
    let record_path = roots.config.join(RECORD);
    let stage = roots.config.join(STAGE);
    let staged_env = stage.join(PRE_RENAME_ENV_FILENAME);
    if record.settings == Step::Pending {
        fill_stage(&stage, || {
            if let Some(env) = env {
                // The copied overlays are in vosu's default folder. The old path
                // would make vosu write into tosu's.
                let without_path = std::str::from_utf8(env)
                    .ok()
                    .filter(|_| overlays_copied)
                    .map(|env| without_env_binding(env, OVERLAY_HOST_LEGACY_KEY));
                let env = without_path.as_deref().map_or(env, str::as_bytes);
                create_file(&staged_env)
                    .and_then(|mut file| file.write_all(env))
                    .at(&staged_env)?;
                if let Err(error) = snapshot_legacy_config(&stage, schemas) {
                    fs::remove_file(&staged_env).at(&staged_env)?;
                    findings.notes.push(unusable_env(&error));
                }
            }
            copy_tree(
                roots,
                &roots.tosu_config.join("settings"),
                &stage.join("settings"),
                Links::ToFileContents,
                &mut findings.skipped,
            )
        })?;
        record.settings = Step::Copied;
        save_record(&record_path, record)?;
    }
    findings.settings |= publish(&stage.join("settings"), &roots.config.join("settings"))? > 0;
    if exists(&staged_env)? {
        // vosu may have started without the import and written its own settings.
        if exists(&roots.config.join("vosu.toml"))? || exists(&roots.config.join(JOURNAL_FILENAME))?
        {
            findings.notes.push(
                "vosu already has settings of its own, so tosu.env was not imported.".to_owned(),
            );
        } else {
            let target = roots.config.join(PRE_RENAME_ENV_FILENAME);
            fault!(&target);
            fs::rename(&staged_env, &target).at(&target)?;
            findings.settings = true;
        }
    }
    clear_stage(&stage, &roots.config)?;
    record.settings = Step::Done;
    save_record(&record_path, record)
}

fn import_overlays(
    roots: &TosuImportRoots,
    source: Option<&Path>,
    record: &mut Record,
    findings: &mut Findings,
) -> Result<()> {
    if record.overlays == Step::Done {
        return Ok(());
    }
    let record_path = roots.config.join(RECORD);
    let stage = roots.data.join(STAGE);
    if record.overlays == Step::Pending {
        fill_stage(&stage, || match source {
            Some(source) => copy_tree(
                roots,
                source,
                &stage.join("static"),
                Links::Kept,
                &mut findings.skipped,
            ),
            None => Ok(()),
        })?;
        record.overlays = Step::Copied;
        save_record(&record_path, record)?;
    }
    findings.overlays = publish(&stage.join("static"), &roots.data.join("static"))?;
    clear_stage(&stage, &roots.data)?;
    record.overlays = Step::Done;
    save_record(&record_path, record)
}

impl Findings {
    fn report(self, record: &Path) -> ImportReport {
        let info = (self.settings || self.overlays > 0).then(|| {
            format!(
                "Copied from tosu: settings: {}, overlays: {}. tosu's own files are unchanged.",
                if self.settings { "yes" } else { "none" },
                self.overlays
            )
        });
        let mut warnings = self.notes;
        if let Some(first) = self.skipped.first() {
            let more = match self.skipped.len() - 1 {
                0 => String::new(),
                more => format!(" and {more} more"),
            };
            warnings.push(format!(
                "Not copied from tosu, because it is a special file or a link into another tosu folder: {}{more}.",
                first.display()
            ));
        }
        if !self.errors.is_empty() {
            let errors: Vec<_> = self.errors.iter().map(ToString::to_string).collect();
            let next = if record.exists() {
                format!(
                    "vosu tries again at the next start; to stop that, delete {}.",
                    record.display()
                )
            } else {
                "Nothing was imported.".to_owned()
            };
            warnings.push(format!(
                "The import from tosu failed: {}. tosu's own files are unchanged. {next}",
                errors.join("; ")
            ));
        }
        ImportReport {
            info,
            warning: (!warnings.is_empty()).then(|| warnings.join(" ")),
        }
    }
}

fn unusable_env(error: &MigrationError) -> String {
    let reason = match error {
        MigrationError::InvalidSetting { key } => format!("its value for {key} is invalid"),
        _ => "vosu cannot read it".to_owned(),
    };
    format!("tosu.env was not imported: {reason}. Set your settings again in vosu's dashboard.")
}

fn load_record(path: &Path) -> Result<Option<Record>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).at(path),
    };
    serde_json::from_slice::<Record>(&bytes)
        .map_err(io::Error::from)
        .and_then(|record| match record.version {
            RECORD_VERSION => Ok(Some(record)),
            version => Err(io::Error::other(format!("unknown version {version}"))),
        })
        .at(path)
}

fn save_record(path: &Path, record: &Record) -> Result<()> {
    fault!(path);
    serde_json::to_vec(record)
        .map_err(io::Error::from)
        .and_then(|bytes| atomic_publish_bytes(path, &bytes, RECORD).map_err(io::Error::other))
        .at(path)
}

/// Whether a config or data root holds a file that is not [`INCIDENTAL`].
fn has_state(root: &Path) -> Result<bool> {
    for entry in fs::read_dir(root).at(root)? {
        let entry = entry.at(root)?;
        if !INCIDENTAL.iter().any(|name| entry.file_name() == *name) && holds_file(&entry)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn holds_file(entry: &fs::DirEntry) -> Result<bool> {
    let path = entry.path();
    if !entry.file_type().at(&path)?.is_dir() {
        return Ok(true);
    }
    for entry in fs::read_dir(&path).at(&path)? {
        if holds_file(&entry.at(&path)?)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Reads at most one byte more than the settings import accepts, which then
/// rejects the file for its size.
fn read_env(path: &Path) -> Result<Option<Vec<u8>>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).at(path),
    };
    let mut bytes = Vec::new();
    file.take(MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)
        .at(path)?;
    Ok(Some(bytes))
}

/// Fills a new stage and makes it durable. An error removes it again, so that a
/// full disk gets its space back.
fn fill_stage(stage: &Path, fill: impl FnOnce() -> Result<()>) -> Result<()> {
    remove_stage(stage)?;
    let filled = create_dir(stage)
        .and_then(|()| fill())
        .and_then(|()| sync_filesystem(stage));
    if filled.is_err() {
        // The next start removes what cannot be removed now.
        let _ = remove_stage(stage);
    }
    filled
}

/// Moves each staged entry to `target` unless vosu has one of that name.
/// Returns how many moved.
fn publish(stage: &Path, target: &Path) -> Result<usize> {
    let entries = match fs::read_dir(stage) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error).at(stage),
    };
    fs::create_dir_all(target).at(target)?;
    let mut published = 0;
    for entry in entries {
        let entry = entry.at(stage)?;
        let destination = target.join(entry.file_name());
        if !exists(&destination)? {
            fault!(&destination);
            fs::rename(entry.path(), &destination).at(&destination)?;
            published += 1;
        }
    }
    Ok(published)
}

/// Makes the published entries durable before the emptied stage and, after it,
/// the record say that the step is complete.
fn clear_stage(stage: &Path, root: &Path) -> Result<()> {
    sync_filesystem(root)?;
    remove_stage(stage)
}

fn remove_stage(stage: &Path) -> Result<()> {
    fault!(stage);
    match fs::remove_dir_all(stage) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error).at(stage),
        _ => Ok(()),
    }
}

/// One `syncfs` instead of an `fsync` for each of possibly thousands of files.
fn sync_filesystem(directory: &Path) -> Result<()> {
    fault!(directory);
    let open = File::open(directory).at(directory)?;
    // SAFETY: `open` keeps the descriptor valid for the duration of the call.
    if unsafe { libc::syncfs(open.as_raw_fd()) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error()).at(directory)
    }
}

#[derive(Clone, Copy)]
enum Links {
    /// Overlays: a link stays a link, so that an overlay under development stays
    /// connected to its project folder. Links inside the tree lead to the copy.
    Kept,
    /// Settings: vosu rewrites these files, so it gets its own copy of the
    /// contents and never writes through a link.
    ToFileContents,
}

struct TreeCopy<'a> {
    roots: &'a TosuImportRoots,
    source: PathBuf,
    links: Links,
    skipped: &'a mut Vec<PathBuf>,
}

/// Copies a folder that may be a link itself. Permission bits and modification
/// times are kept; the owner can always read and write the copy. Owner, ACLs,
/// extended attributes and hard links are not carried over.
fn copy_tree(
    roots: &TosuImportRoots,
    source: &Path,
    target: &Path,
    links: Links,
    skipped: &mut Vec<PathBuf>,
) -> Result<()> {
    let source = match fs::canonicalize(source) {
        Ok(source) => source,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).at(source),
    };
    let metadata = fs::metadata(&source).at(&source)?;
    if !metadata.is_dir() {
        skipped.push(source);
        return Ok(());
    }
    let from = source.clone();
    TreeCopy {
        roots,
        source,
        links,
        skipped,
    }
    .directory(&from, target, &metadata)
}

impl TreeCopy<'_> {
    fn directory(&mut self, from: &Path, to: &Path, metadata: &Metadata) -> Result<()> {
        create_dir(to)?;
        for entry in fs::read_dir(from).at(from)? {
            let entry = entry.at(from)?;
            let source = entry.path();
            let target = to.join(entry.file_name());
            let metadata = entry.metadata().at(&source)?;
            if metadata.is_dir() {
                self.directory(&source, &target, &metadata)?;
            } else if metadata.is_file() {
                copy_file(&source, &target, libc::O_NOFOLLOW)?;
            } else if metadata.is_symlink() {
                self.link(source, &target)?;
            } else {
                self.skipped.push(source);
            }
        }
        // Last, because adding entries changes the modification time.
        let directory = File::open(to).at(to)?;
        keep_attributes(&directory, metadata, 0o700).at(to)
    }

    fn link(&mut self, from: PathBuf, to: &Path) -> Result<()> {
        fault!(to);
        if matches!(self.links, Links::ToFileContents) {
            if fs::metadata(&from).is_ok_and(|metadata| metadata.is_file()) {
                return copy_file(&from, to, 0);
            }
            self.skipped.push(from);
            return Ok(());
        }
        let resolved = resolve(&from);
        if let Ok(inside) = resolved.strip_prefix(&self.source) {
            let depth = from
                .strip_prefix(&self.source)
                .map_or(0, |link| link.components().count().saturating_sub(1));
            let mut relative = PathBuf::from(".");
            relative.extend(std::iter::repeat_n("..", depth));
            relative.push(inside);
            symlink(relative, to).at(to)
        } else if self.roots.in_tosu(&resolved) {
            self.skipped.push(from);
            Ok(())
        } else {
            symlink(resolved, to).at(to)
        }
    }
}

/// `io::copy` shares the blocks on filesystems that can.
fn copy_file(from: &Path, to: &Path, flags: libc::c_int) -> Result<()> {
    fault!(to);
    let mut source = OpenOptions::new()
        .read(true)
        .custom_flags(flags | libc::O_NONBLOCK)
        .open(from)
        .at(from)?;
    let before = source.metadata().at(from)?;
    let mut target = create_file(to).at(to)?;
    let copied = io::copy(&mut source, &mut target).at(to)?;
    let after = source.metadata().at(from)?;
    if copied != before.len()
        || after.len() != before.len()
        || after.modified().at(from)? != before.modified().at(from)?
    {
        return Err(io::Error::other("changed while it was copied")).at(from);
    }
    keep_attributes(&target, &before, 0o600).at(to)
}

fn keep_attributes(target: &File, source: &Metadata, owner: u32) -> io::Result<()> {
    let mode = (source.permissions().mode() & 0o777) | owner;
    target.set_permissions(Permissions::from_mode(mode))?;
    target.set_times(FileTimes::new().set_modified(source.modified()?))
}

fn create_dir(path: &Path) -> Result<()> {
    fault!(path);
    DirBuilder::new().mode(0o700).create(path).at(path)
}

fn create_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

/// Whether anything has this name, a broken link included.
fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).at(path),
    }
}

/// Where `path` leads, by its spelling if it leads to nothing.
fn resolve(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| {
        let target = fs::read_link(path).unwrap_or_default();
        normalize(&match path.parent() {
            Some(parent) if !target.as_os_str().is_empty() => parent.join(target),
            _ => path.to_owned(),
        })
    })
}

fn normalize(path: &Path) -> PathBuf {
    let mut normal = PathBuf::with_capacity(path.as_os_str().len());
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normal.pop();
            }
            component => normal.push(component),
        }
    }
    normal
}

#[cfg(test)]
#[path = "tests_tosu_import.rs"]
mod tests;

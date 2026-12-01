//! Windows-native platform integration.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_CALL_NOT_IMPLEMENTED, ERROR_FILE_NOT_FOUND, ERROR_INVALID_FUNCTION,
    ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION,
    GENERIC_WRITE,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_FLAG_WRITE_THROUGH, FILE_RENAME_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FileRenameInfoEx, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    MoveFileExW, ReplaceFileW, SetFileInformationByHandle,
};

const STAGE_PREFIX: &str = ".vosu-atomic-";

/// Stable identity of an open file, including across renames.
pub(super) fn file_identity(file: &File) -> io::Result<(u64, u64)> {
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut information = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: file owns a live handle; the output points to a correctly sized
    // writable structure which is read only when the API initializes it.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), information.as_mut_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the successful API call initialized the entire structure.
    let information = unsafe { information.assume_init() };
    Ok((
        u64::from(information.dwVolumeSerialNumber),
        (u64::from(information.nFileIndexHigh) << 32) | u64::from(information.nFileIndexLow),
    ))
}

struct Stage {
    // Fields drop in declaration order: the exclusive lease must close before
    // TempDir removes its directory, including on an early return or unwind.
    lease: File,
    directory: tempfile::TempDir,
}
impl Stage {
    fn new(parent: &Path) -> io::Result<Self> {
        let directory = tempfile::Builder::new()
            .prefix(STAGE_PREFIX)
            .tempdir_in(parent)?;
        let lease = OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(directory.path().join("lease"))?;
        Ok(Self { lease, directory })
    }
    fn replacement(&self) -> PathBuf {
        self.directory.path().join("replacement")
    }
    fn finish(self, result: io::Result<()>) -> io::Result<()> {
        drop(self.lease);
        self.directory.close().map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "atomic replacement staging cleanup failed: {error}; operation: {result:?}"
                ),
            )
        })?;
        result
    }
}

pub(super) fn atomic_replace(temp: &Path, target: &Path) -> io::Result<()> {
    atomic_replace_with_link(temp, target, |from, to| fs::hard_link(from, to))
}

fn atomic_replace_with_link(
    temp: &Path,
    target: &Path,
    mut link: impl FnMut(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let target_wide = wide(target);
    let temp_wide = wide(temp);
    let metadata = match fs::metadata(target) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return legacy_replace(&temp_wide, &target_wide, deadline);
        }
        Err(error) => return Err(error),
    };
    // A read-only hard link could not be removed during error cleanup. The
    // previous ReplaceFileW implementation refused read-only targets as well.
    if metadata.permissions().readonly() {
        return Err(io::Error::from_raw_os_error(ERROR_ACCESS_DENIED as i32));
    }
    // Acquire delete access before creating a second link. Existing readers
    // without share-delete must drain first; new ones cannot open until this
    // guard closes. Thus even a failed merge can unlink its private alias.
    let mut delete_guard = Some(
        match retry(deadline, || {
            OpenOptions::new()
                .read(true)
                .access_mode(DELETE)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                .open(target)
        }) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return legacy_replace(&temp_wide, &target_wide, deadline);
            }
            Err(error) => return Err(error),
        },
    );
    let stage = Stage::new(
        target
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new(".")),
    )?;
    let replacement = stage.replacement();
    let result = (|| {
        if let Err(error) = retry(deadline, || link(target, &replacement)) {
            if error.kind() == io::ErrorKind::NotFound || unsupported_links(&error) {
                // FAT/exFAT and some remote filesystems have no hard links.
                // Retain their existing ReplaceFileW semantics, including its
                // documented weaker concurrent-reader visibility guarantee.
                drop(delete_guard.take());
                return legacy_replace(&temp_wide, &target_wide, deadline);
            }
            return Err(error);
        }
        let replacement_wide = wide(&replacement);
        // ReplaceFileW merges DACLs, creation time, ADS, encryption/compression
        // and other metadata, but can temporarily remove its replaced name.
        // Merge on a private hard link, not the public config/settings name.
        retry(deadline, || replace_file(&temp_wide, &replacement_wide))?;
        // POSIX rename keeps old open handles usable and directs new opens to
        // the replacement. Legacy MoveFileExW can starve on continuous readers.
        match publish_file(&replacement, target, &target_wide, deadline) {
            Err(error)
                if unsupported_links(&error)
                    || error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) =>
            {
                // Downlevel/remote filesystems may support hard links but not
                // FileRenameInfoEx. Keep the existing bounded native rename.
                drop(delete_guard.take());
                retry(deadline, || move_file(&replacement_wide, &target_wide))
            }
            result => result,
        }
    })();
    stage.finish(result)
}

fn unsupported_links(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error().map(|code| code as u32),
        Some(ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED | ERROR_CALL_NOT_IMPLEMENTED)
    )
}

fn replace_file(temp: &[u16], target: &[u16]) -> io::Result<()> {
    // SAFETY: both slices contain live NUL-terminated UTF-16 paths. Optional
    // pointers are null. REPLACEFILE_WRITE_THROUGH is unsupported by Windows;
    // the final handle-based rename flushes the merged file before and after publication.
    let result = unsafe {
        ReplaceFileW(
            target.as_ptr(),
            temp.as_ptr(),
            std::ptr::null(),
            0,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn move_file(temp: &[u16], target: &[u16]) -> io::Result<()> {
    // SAFETY: both slices contain live NUL-terminated UTF-16 paths.
    let result = unsafe {
        MoveFileExW(
            temp.as_ptr(),
            target.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Merges metadata and publishes `candidate` as `target`'s name through a
/// cross-directory `FILE_RENAME_POSIX_SEMANTICS` rename.
///
/// **Measured guarantee (2026-11-23, `windows_tests::raw_concurrent_readers_characterize_missing_file_rate`
/// and the heavy-load evidence run on hosted-CI-shaped hardware):**
///
/// | Load | Runs | Missing-name observations |
/// |---|---|---|
/// | Normal (idle to ~capped background build load), NTFS | 20 (0/20 across two row repeats) | 0 |
/// | Normal, ReFS | 10 | 0 |
/// | Extreme: 16 build jobs plus a second concurrent full `cargo build --workspace` | 10 | 1 run, 674 misses (all within 0.8-40ms of the rename call, inside this function; `writer=Ok(())` every time — the rename itself always succeeds) |
///
/// This is **not** a reliability claim of zero missing-name windows: under
/// extreme Windows CPU contention a concurrent reader can transiently see
/// `NotFound` for a name this function is actively (and successfully)
/// replacing. `atomic_replace`'s own caller observes no such gap (it waits
/// for this call to return); readers in a different thread or process
/// should go through `read_published`/`read_published_async`, which retry a
/// `NotFound` briefly to absorb exactly this window.
fn publish_file(
    candidate: &Path,
    target: &Path,
    target_wide: &[u16],
    deadline: Instant,
) -> io::Result<()> {
    let file = retry(deadline, || {
        OpenOptions::new()
            .write(true)
            .access_mode(DELETE | GENERIC_WRITE)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_WRITE_THROUGH)
            .open(candidate)
    })?;
    // Metadata and streams were merged after the caller synced its contents.
    file.sync_all()?;
    let absolute;
    let name = if target.is_absolute() {
        target_wide
    } else {
        absolute = wide(&std::path::absolute(target)?);
        &absolute
    };
    let name_bytes = (name.len() - 1) * std::mem::size_of::<u16>();
    let size = std::mem::size_of::<FILE_RENAME_INFO>() + name_bytes;
    let size_u32 = u32::try_from(size).map_err(|_| io::Error::other("rename path is too long"))?;
    // FILE_RENAME_INFO has a variable-length trailing UTF-16 name. u64 storage
    // supplies the native alignment without an unaligned struct reference.
    let mut buffer = vec![0_u64; size.div_ceil(std::mem::size_of::<u64>())];
    let information = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS, documented at
    // https://learn.microsoft.com/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_rename_information
    // SAFETY: the aligned allocation covers the header plus the complete name;
    // `name` includes its terminator, but FileNameLength excludes that terminator.
    unsafe {
        (*information).Anonymous.Flags = 0x1 | 0x2;
        (*information).RootDirectory = std::ptr::null_mut();
        (*information).FileNameLength = name_bytes as u32;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            std::ptr::addr_of_mut!((*information).FileName).cast::<u16>(),
            name.len() - 1,
        );
    }
    retry(deadline, || {
        // SAFETY: the live file has delete access and the buffer is initialized
        // for FileRenameInfoEx. Windows does not retain either pointer.
        let renamed = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileRenameInfoEx,
                information.cast(),
                size_u32,
            )
        };
        if renamed == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    })?;
    file.sync_all()
}

fn legacy_replace(temp: &[u16], target: &[u16], deadline: Instant) -> io::Result<()> {
    retry(deadline, || match replace_file(temp, target) {
        Err(error)
            if matches!(
                error.raw_os_error().map(|code| code as u32),
                Some(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND)
            ) =>
        {
            move_file(temp, target)
        }
        result => result,
    })
}

#[cfg_attr(test, track_caller)]
fn retry<T>(deadline: Instant, mut operation: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut delay = Duration::from_millis(10);
    let mut cooperative_attempts = 0;
    loop {
        match operation() {
            Err(error)
                if matches!(
                    error.raw_os_error().map(|code| code as u32),
                    Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)
                ) && Instant::now() < deadline =>
            {
                // Brief readers can reopen on the same coarse timer boundary
                // as this writer. A bounded cooperative burst lets them drain
                // without extending the deadline or busy-waiting on long locks.
                if cooperative_attempts < 32 {
                    cooperative_attempts += 1;
                    thread::yield_now();
                } else {
                    cooperative_attempts = 0;
                    #[expect(
                        clippy::disallowed_methods,
                        reason = "synchronous same-directory replacement backing off from another process's lock until the deadline"
                    )]
                    thread::sleep(delay.min(deadline.saturating_duration_since(Instant::now())));
                    delay = (delay * 2).min(Duration::from_millis(250));
                }
            }
            result => {
                #[cfg(test)]
                if let Err(error) = &result {
                    eprintln!(
                        "atomic replacement operation at {}: {error}",
                        std::panic::Location::caller()
                    );
                }
                return result;
            }
        }
    }
}

/// Bounded startup recovery, confined to our own regular-file staging layout.
/// A live writer holds `lease` without sharing; another process cannot sweep it.
/// Windows config/data/cache roots all live below the program directory.
pub(super) fn cleanup_stale_replacements(root: &Path) {
    fn visit(root: &Path, depth: usize, remaining: &mut usize) {
        let Ok(entries) = fs::read_dir(root) else {
            return;
        };
        for entry in entries {
            if *remaining == 0 {
                break;
            }
            *remaining -= 1;
            let Ok(entry) = entry else {
                continue;
            };
            if !entry
                .file_type()
                .is_ok_and(|kind| kind.is_dir() && !kind.is_symlink())
            {
                continue;
            }
            if entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(STAGE_PREFIX))
            {
                cleanup_stage(&entry.path());
            } else if depth > 0 {
                visit(&entry.path(), depth - 1, remaining);
            }
        }
    }
    visit(root, 4, &mut 2048);
}

fn cleanup_stage(path: &Path) {
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    let mut count = 0;
    for entry in entries {
        count += 1;
        let Ok(entry) = entry else {
            return;
        };
        if count > 2
            || !matches!(entry.file_name().to_str(), Some("lease" | "replacement"))
            || !entry.file_type().is_ok_and(|kind| kind.is_file())
        {
            return;
        }
    }
    match OpenOptions::new()
        .write(true)
        .share_mode(0)
        .open(path.join("lease"))
    {
        Ok(lease) => drop(lease),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return,
    }
    if let Err(error) = fs::remove_dir_all(path) {
        tracing::warn!(%error, path = %path.display(), "cannot clean stale atomic replacement staging");
    }
}

/// Bounded retry count for [`read_published`]/[`read_published_async`]:
/// the measured evidence on [`publish_file`] resolved every observed
/// transient miss within 40ms of the rename call, so 3 reads spread across
/// [`READ_RETRY_DELAY`] (2 waits of 25ms = 50ms total) covers every
/// recorded case with margin.
const READ_RETRY_ATTEMPTS: u32 = 3;
const READ_RETRY_DELAY: Duration = Duration::from_millis(25);

pub(super) fn read_published(path: &Path) -> io::Result<Vec<u8>> {
    let mut attempt = 1;
    loop {
        match fs::read(path) {
            Err(error)
                if error.kind() == io::ErrorKind::NotFound && attempt < READ_RETRY_ATTEMPTS =>
            {
                attempt += 1;
                #[cfg(test)]
                test_hooks::fire_first_missing_retry();
                #[expect(
                    clippy::disallowed_methods,
                    reason = "bounded (READ_RETRY_ATTEMPTS, deadline <=50ms) blocking retry absorbing the measured transient missing-name window of a cross-directory atomic_replace publish; read_published is the synchronous-caller variant only, callers already on a Tokio runtime must use read_published_async instead"
                )]
                thread::sleep(READ_RETRY_DELAY);
            }
            result => return result,
        }
    }
}

pub(super) async fn read_published_async(path: &Path) -> io::Result<Vec<u8>> {
    let mut attempt = 1;
    loop {
        match tokio::fs::read(path).await {
            Err(error)
                if error.kind() == io::ErrorKind::NotFound && attempt < READ_RETRY_ATTEMPTS =>
            {
                attempt += 1;
                tokio::time::sleep(READ_RETRY_DELAY).await;
            }
            result => return result,
        }
    }
}

pub(super) async fn open_published_async(path: &Path) -> io::Result<tokio::fs::File> {
    let mut attempt = 1;
    loop {
        match tokio::fs::File::open(path).await {
            Err(error)
                if error.kind() == io::ErrorKind::NotFound && attempt < READ_RETRY_ATTEMPTS =>
            {
                attempt += 1;
                tokio::time::sleep(READ_RETRY_DELAY).await;
            }
            result => return result,
        }
    }
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn wide_str(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE_NAME: &str = "vosu";

struct RegKey(windows_sys::Win32::System::Registry::HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was opened by `RegCreateKeyExW` or `RegOpenKeyExW`
            // and is closed exactly once on drop.
            unsafe {
                windows_sys::Win32::System::Registry::RegCloseKey(self.0);
            }
        }
    }
}

fn format_windows_run_command(executable: &Path) -> io::Result<Vec<u16>> {
    if !executable.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "executable path must be absolute",
        ));
    }
    let units: Vec<u16> = executable.as_os_str().encode_wide().collect();
    if units.is_empty() || units.contains(&0) || units.contains(&(b'"' as u16)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "executable path must not be empty or contain quotes or NUL",
        ));
    }
    let mut quoted = Vec::with_capacity(units.len() + 3);
    quoted.push(b'"' as u16);
    quoted.extend_from_slice(&units);
    quoted.push(b'"' as u16);
    quoted.push(0);
    Ok(quoted)
}

pub(super) fn sync_windows_start_at_login(enabled: bool, executable: &Path) -> io::Result<()> {
    sync_windows_start_at_login_in_subkey(RUN_SUBKEY, enabled, executable)
}

fn sync_windows_start_at_login_in_subkey(
    subkey: &str,
    enabled: bool,
    executable: &Path,
) -> io::Result<()> {
    use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
    use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
        RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    };

    let subkey_wide = wide_str(subkey);
    let value_wide = wide_str(RUN_VALUE_NAME);
    let command_wide = format_windows_run_command(executable)?;
    let byte_len = u32::try_from(command_wide.len() * std::mem::size_of::<u16>())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "executable path too long"))?;
    if enabled {
        let mut raw_key: HKEY = std::ptr::null_mut();
        // SAFETY: `subkey_wide` is NUL-terminated UTF-16; optional class and
        // security pointers are null; `raw_key` receives the opened handle.
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey_wide.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                std::ptr::null(),
                &mut raw_key,
                std::ptr::null_mut(),
            )
        };
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let key = RegKey(raw_key);
        // SAFETY: `key.0` is a live HKCU handle opened with `KEY_SET_VALUE`;
        // `value_wide` and `command_wide` are NUL-terminated UTF-16 buffers and
        // `byte_len` is the exact byte length of `command_wide`.
        let status = unsafe {
            RegSetValueExW(
                key.0,
                value_wide.as_ptr(),
                0,
                REG_SZ,
                command_wide.as_ptr().cast::<u8>(),
                byte_len,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        Ok(())
    } else {
        let mut raw_key: HKEY = std::ptr::null_mut();
        // SAFETY: `subkey_wide` is NUL-terminated UTF-16 and `raw_key` is a
        // valid output pointer for `RegOpenKeyExW`.
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey_wide.as_ptr(),
                0,
                KEY_QUERY_VALUE | KEY_SET_VALUE,
                &mut raw_key,
            )
        };
        if status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND {
            return Ok(());
        }
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let key = RegKey(raw_key);
        // The installer and Settings must not remove a value left by another
        // executable. Query into an exact-length buffer; longer values cannot match.
        let mut existing = vec![0_u16; command_wide.len()];
        let mut existing_len = byte_len;
        let mut kind = 0;
        // SAFETY: key is live, value_wide is NUL-terminated, and the length
        // initially describes the entire writable existing buffer.
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                value_wide.as_ptr(),
                std::ptr::null(),
                &mut kind,
                existing.as_mut_ptr().cast::<u8>(),
                &mut existing_len,
            )
        };
        if status == ERROR_FILE_NOT_FOUND || status == ERROR_MORE_DATA {
            return Ok(());
        }
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        if kind != REG_SZ || existing_len != byte_len {
            return Ok(());
        }
        let chars = i32::try_from(command_wide.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "executable path too long"))?;
        // SAFETY: both buffers hold exactly `chars` UTF-16 code units; the
        // explicit lengths include the terminator and exclude trailing data.
        let comparison = unsafe {
            CompareStringOrdinal(existing.as_ptr(), chars, command_wide.as_ptr(), chars, 1)
        };
        if comparison != CSTR_EQUAL {
            return Ok(());
        }
        // SAFETY: `key.0` is a live HKCU handle opened with `KEY_SET_VALUE` and
        // `value_wide` is NUL-terminated UTF-16.
        let status = unsafe { RegDeleteValueW(key.0, value_wide.as_ptr()) };
        if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(status as i32))
        }
    }
}

/// Test-only seam letting `windows_tests` prove
/// [`read_published`]'s retry path actually ran, instead of racing a
/// fixed wall-clock sleep against a writer thread.
#[cfg(test)]
mod test_hooks {
    use std::cell::RefCell;

    thread_local! {
        static ON_FIRST_MISSING_RETRY: RefCell<Option<Box<dyn FnOnce()>>> =
            const { RefCell::new(None) };
    }

    /// Installs a one-shot callback invoked on this thread the next time
    /// [`super::read_published`] observes a transient `NotFound` and is
    /// about to retry.
    pub(super) fn on_first_missing_retry(callback: impl FnOnce() + 'static) {
        ON_FIRST_MISSING_RETRY.with(|cell| *cell.borrow_mut() = Some(Box::new(callback)));
    }

    pub(super) fn fire_first_missing_retry() {
        ON_FIRST_MISSING_RETRY.with(|cell| {
            if let Some(callback) = cell.borrow_mut().take() {
                callback();
            }
        });
    }
}

#[cfg(test)]
#[path = "windows_tests.rs"]
mod tests;

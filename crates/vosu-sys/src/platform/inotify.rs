//! Direct Linux `inotify` watcher integrated into Tokio's epoll reactor via
//! `AsyncFd`, avoiding `notify`'s dedicated background OS thread.

use std::ffi::{CString, OsString};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

const WATCH_MASK: u32 =
    libc::IN_CREATE | libc::IN_MODIFY | libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO;

/// Watches a single filename beneath a directory, including atomic replacement.
pub struct FileWatcher {
    fd: AsyncFd<OwnedFd>,
    target_name: OsString,
}

impl FileWatcher {
    /// Registers the directory with the current Tokio runtime.
    pub fn new(parent: &Path, target_name: OsString) -> io::Result<Self> {
        let raw_fd = unsafe {
            // SAFETY: inotify_init1 takes no pointer arguments; a non-negative descriptor is owned immediately.
            libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC)
        };
        if raw_fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let fd = unsafe {
            // SAFETY: raw_fd was just returned by inotify_init1 and has not been transferred elsewhere.
            OwnedFd::from_raw_fd(raw_fd)
        };
        let c_path = CString::new(parent.as_os_str().as_bytes()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "configuration directory path contains an interior NUL byte",
            )
        })?;
        let wd = unsafe {
            // SAFETY: fd is a live inotify descriptor and c_path is a live NUL-terminated path.
            libc::inotify_add_watch(fd.as_raw_fd(), c_path.as_ptr(), WATCH_MASK)
        };
        if wd < 0 {
            return Err(io::Error::last_os_error());
        }
        let fd = unsafe {
            // SAFETY: OwnedFd always returns the same descriptor and keeps it open until AsyncFd drops it.
            AsyncFd::register_with_interest(fd, Interest::READABLE)?
        };
        Ok(Self { fd, target_name })
    }

    /// Waits for a matching event or a queue overflow that requires a reread.
    pub async fn wait_change(&mut self) -> Option<()> {
        let mut buf = [0_u8; 4096];
        loop {
            let mut guard = self.fd.readable().await.ok()?;
            let mut matched = false;
            loop {
                let read = unsafe {
                    // SAFETY: fd is a live nonblocking inotify descriptor and buf is writable for its full length.
                    libc::read(self.fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len())
                };
                if read < 0 {
                    let error = io::Error::last_os_error();
                    match error.raw_os_error() {
                        Some(libc::EINTR) => continue,
                        Some(libc::EAGAIN) => {
                            guard.clear_ready();
                            break;
                        }
                        _ => return None,
                    }
                }
                if read == 0 {
                    return None;
                }
                if events_match_target(&buf[..read as usize], self.target_name.as_bytes()) {
                    matched = true;
                }
            }
            if matched {
                return Some(());
            }
        }
    }
}

fn events_match_target(bytes: &[u8], target: &[u8]) -> bool {
    let header_size = std::mem::size_of::<libc::inotify_event>();
    let mut offset = 0;
    while offset + header_size <= bytes.len() {
        let event = unsafe {
            // SAFETY: bytes[offset..] has at least size_of::<inotify_event>() initialized bytes; read_unaligned requires no alignment.
            std::ptr::read_unaligned(bytes[offset..].as_ptr().cast::<libc::inotify_event>())
        };
        let name_start = offset + header_size;
        let name_len = event.len as usize;
        let Some(next) = name_start.checked_add(name_len) else {
            return true;
        };
        if next > bytes.len() {
            return true;
        }
        if event.mask & libc::IN_Q_OVERFLOW != 0 {
            return true;
        }
        if event.mask & WATCH_MASK != 0 {
            let raw_name = &bytes[name_start..next];
            let end = raw_name
                .iter()
                .position(|&byte| byte == 0)
                .unwrap_or(raw_name.len());
            if end == 0 || &raw_name[..end] == target {
                return true;
            }
        }
        offset = next;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_event(mask: u32, name: &[u8]) -> Vec<u8> {
        let header_size = std::mem::size_of::<libc::inotify_event>();
        let padded_len = if name.is_empty() {
            0
        } else {
            (name.len() + 1 + 3) & !3
        };
        let mut out = vec![0_u8; header_size + padded_len];
        let event = libc::inotify_event {
            wd: 1,
            mask,
            cookie: 0,
            len: padded_len as u32,
        };
        unsafe {
            // SAFETY: out has size_of::<inotify_event>() writable bytes at offset 0.
            std::ptr::write_unaligned(out.as_mut_ptr().cast::<libc::inotify_event>(), event);
        }
        if !name.is_empty() {
            out[header_size..header_size + name.len()].copy_from_slice(name);
        }
        out
    }

    #[test]
    fn matches_only_target_filename_or_overflow() {
        let unrelated = encode_event(libc::IN_MODIFY, b"other.toml");
        assert!(!events_match_target(&unrelated, b"vosu.toml"));

        let matching = encode_event(libc::IN_MOVED_TO, b"vosu.toml");
        assert!(events_match_target(&matching, b"vosu.toml"));

        let overflow = encode_event(libc::IN_Q_OVERFLOW, b"");
        assert!(events_match_target(&overflow, b"vosu.toml"));
    }
}

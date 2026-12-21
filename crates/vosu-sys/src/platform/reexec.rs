//! Applying newly granted file capabilities to a running Linux daemon.
//!
//! File capabilities take effect only at `execve`, so the daemon re-executes
//! its own image in place: the process ID, its supervisor and its listening
//! sockets survive, and only the process image (with the new permitted set)
//! changes. This module owns the native half of that: the capability
//! snapshot that decides whether a re-exec gains anything, and the exact
//! hand-off of listening sockets across the exec.

use std::ffi::{CString, OsString};
use std::io;
use std::mem::MaybeUninit;
use std::net::{SocketAddr, TcpListener};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

/// The variable an in-place re-exec passes to its next image:
/// `<pid>;<generation>;<fd>@<address>,...`. The process ID binds it to this
/// exact process, so a child that inherits the environment ignores it.
pub const REEXEC_ENV: &str = "VOSU_REEXEC";

pub const CAP_SYS_PTRACE: u32 = 19;
pub const CAP_SYS_RESOURCE: u32 = 24;
pub const CAP_PERFMON: u32 = 38;
pub const CAP_BPF: u32 = 39;

const SELF_EXE: &str = "/proc/self/exe";
const VFS_CAP_REVISION_MASK: u32 = 0xff00_0000;
const VFS_CAP_FLAGS_EFFECTIVE: u32 = 0x0000_0001;
const VFS_CAP_REVISION_1: u32 = 0x0100_0000;
const VFS_CAP_REVISION_2: u32 = 0x0200_0000;
const VFS_CAP_REVISION_3: u32 = 0x0300_0000;
/// The largest `vfs_cap_data` (revision 3, with its root ID).
const VFS_CAP_MAX_BYTES: usize = 24;

/// Everything that decides what an exec of this process's own executable
/// would grant.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CapabilitySnapshot {
    /// `CapEff`: what this process can use now.
    pub effective: u64,
    /// `CapBnd`: the ceiling on anything an exec can add.
    pub bounding: u64,
    /// `NoNewPrivs`: an exec ignores file capabilities while it is set.
    pub no_new_privs: bool,
    /// The executable's `security.capability`, if any.
    pub file: Option<FileCapabilities>,
    /// The executable's mount ignores file capabilities (`nosuid`).
    pub nosuid: bool,
}

/// A file's capability set as the kernel applies it at exec.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FileCapabilities {
    pub permitted: u64,
    /// The effective flag (`=ep`): permitted capabilities start effective.
    pub effective: bool,
}

pub const fn capability_bit(capability: u32) -> u64 {
    1 << capability
}

/// Reads this process's capability state and its executable's file
/// capabilities.
pub fn capability_snapshot() -> io::Result<CapabilitySnapshot> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let (effective, bounding, no_new_privs) = parse_process_capabilities(&status)?;
    let executable = Path::new(SELF_EXE);
    Ok(CapabilitySnapshot {
        effective,
        bounding,
        no_new_privs,
        file: read_file_capabilities(executable)?,
        nosuid: mounted_nosuid(executable)?,
    })
}

fn parse_process_capabilities(status: &str) -> io::Result<(u64, u64, bool)> {
    let field = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))
            .map(str::trim)
    };
    let mask = |name: &str| {
        let value = field(name).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, format!("{name} is missing"))
        })?;
        u64::from_str_radix(value, 16).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{name} is not hexadecimal: {error}"),
            )
        })
    };
    // `NoNewPrivs` exists since Linux 4.10; older kernels cannot set it from
    // a sandbox this daemon runs under, so absence reads as unset.
    let no_new_privs = field("NoNewPrivs").is_some_and(|value| value != "0");
    Ok((mask("CapEff")?, mask("CapBnd")?, no_new_privs))
}

fn read_file_capabilities(path: &Path) -> io::Result<Option<FileCapabilities>> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    let mut buffer = [0_u8; VFS_CAP_MAX_BYTES];
    // SAFETY: both names are NUL-terminated and outlive the call, and the
    // kernel writes at most `buffer.len()` bytes into the writable buffer.
    let length = unsafe {
        libc::getxattr(
            path.as_ptr(),
            c"security.capability".as_ptr(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
        )
    };
    if length < 0 {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::ENODATA | libc::ENOTSUP) => Ok(None),
            _ => Err(error),
        };
    }
    let length = usize::try_from(length).map_err(io::Error::other)?;
    parse_vfs_cap_data(&buffer[..length]).map(Some)
}

/// Decodes the kernel's little-endian `vfs_cap_data` (revisions 1-3).
fn parse_vfs_cap_data(bytes: &[u8]) -> io::Result<FileCapabilities> {
    let word = |index: usize| -> Option<u32> {
        let start = index * 4;
        Some(u32::from_le_bytes(
            bytes.get(start..start + 4)?.try_into().ok()?,
        ))
    };
    let invalid = |message: &str| io::Error::new(io::ErrorKind::InvalidData, message.to_owned());
    let magic = word(0).ok_or_else(|| invalid("file capabilities are truncated"))?;
    let (expected, words) = match magic & VFS_CAP_REVISION_MASK {
        VFS_CAP_REVISION_1 => (12, 1),
        VFS_CAP_REVISION_2 => (20, 2),
        VFS_CAP_REVISION_3 => (24, 2),
        _ => return Err(invalid("unknown file capability revision")),
    };
    if bytes.len() != expected {
        return Err(invalid("file capability size does not match its revision"));
    }
    let low = u64::from(word(1).unwrap_or_default());
    let high = if words == 2 {
        u64::from(word(3).unwrap_or_default())
    } else {
        0
    };
    Ok(FileCapabilities {
        permitted: low | (high << 32),
        effective: magic & VFS_CAP_FLAGS_EFFECTIVE != 0,
    })
}

fn mounted_nosuid(path: &Path) -> io::Result<bool> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    let mut stat = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` is NUL-terminated and `stat` is writable for one
    // `statvfs`, which the kernel fills on success.
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: statvfs returned 0, so it initialized the whole structure.
    let stat = unsafe { stat.assume_init() };
    Ok(stat.f_flag & libc::ST_NOSUID != 0)
}

/// What the previous image of this process handed over.
#[derive(Debug, Default)]
pub struct Inheritance {
    /// How many in-place re-execs this process has gone through.
    pub generation: u64,
    pub listeners: Vec<(SocketAddr, TcpListener)>,
    /// Handed-over descriptors that could not be adopted.
    pub warnings: Vec<String>,
}

static INHERITANCE_TAKEN: AtomicBool = AtomicBool::new(false);

/// Adopts the listening sockets the previous image of this process handed
/// over through [`REEXEC_ENV`]. Only the first call in a process adopts
/// anything; `None` when this image was not started by an in-place re-exec.
pub fn take_inheritance() -> Option<Inheritance> {
    if INHERITANCE_TAKEN.swap(true, Ordering::AcqRel) {
        return None;
    }
    let value = std::env::var(REEXEC_ENV).ok()?;
    let mut inheritance = Inheritance::default();
    let entries = match parse_reexec_env(&value, std::process::id()) {
        Ok(Some((generation, entries))) => {
            inheritance.generation = generation;
            entries
        }
        Ok(None) => return None,
        Err(error) => {
            inheritance
                .warnings
                .push(format!("ignored malformed {REEXEC_ENV}: {error}"));
            return Some(inheritance);
        }
    };
    for (fd, address) in entries {
        // SAFETY: the previous image of this exact process (the PID matched)
        // published `fd` solely for this hand-off, the once-only guard above
        // means nothing else in this image adopts it, and `parse_reexec_env`
        // rejected duplicates.
        match unsafe { adopt_listener(fd, address) } {
            Ok(listener) => inheritance.listeners.push((address, listener)),
            Err(error) => inheritance
                .warnings
                .push(format!("inherited listener {fd}@{address}: {error}")),
        }
    }
    Some(inheritance)
}

type ReexecEntries = Vec<(RawFd, SocketAddr)>;

fn parse_reexec_env(value: &str, pid: u32) -> io::Result<Option<(u64, ReexecEntries)>> {
    let invalid = |message: &str| io::Error::new(io::ErrorKind::InvalidData, message.to_owned());
    let mut parts = value.splitn(3, ';');
    let owner: u32 = parts
        .next()
        .and_then(|part| part.parse().ok())
        .ok_or_else(|| invalid("missing process ID"))?;
    if owner != pid {
        return Ok(None);
    }
    let generation = parts
        .next()
        .and_then(|part| part.parse().ok())
        .ok_or_else(|| invalid("missing generation"))?;
    let mut entries: ReexecEntries = Vec::new();
    for entry in parts.next().unwrap_or_default().split(',') {
        if entry.is_empty() {
            continue;
        }
        let (fd, address) = entry
            .split_once('@')
            .ok_or_else(|| invalid("listener entry is not <fd>@<address>"))?;
        let fd: RawFd = fd
            .parse()
            .map_err(|_| invalid("listener fd is not a number"))?;
        let address: SocketAddr = address
            .parse()
            .map_err(|_| invalid("listener address is not a socket address"))?;
        if fd <= libc::STDERR_FILENO || entries.iter().any(|(other, _)| *other == fd) {
            return Err(invalid("listener fd is reserved or repeated"));
        }
        entries.push((fd, address));
    }
    Ok(Some((generation, entries)))
}

/// # Safety
///
/// `fd` must be a descriptor this image owns exclusively and nothing else
/// will close or adopt.
unsafe fn adopt_listener(fd: RawFd, expected: SocketAddr) -> io::Result<TcpListener> {
    // SAFETY: F_GETFD only reads the descriptor flags of an integer fd.
    if unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut accepting: libc::c_int = 0;
    let mut length = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: the out-pointers are valid for one c_int and its length.
    if unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_ACCEPTCONN,
            (&raw mut accepting).cast(),
            &raw mut length,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    if accepting == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a listening socket",
        ));
    }
    // SAFETY: the caller guarantees exclusive ownership of the open `fd`,
    // checked above to be a listening socket.
    let listener = TcpListener::from(unsafe { OwnedFd::from_raw_fd(fd) });
    set_close_on_exec(&listener, true)?;
    if listener.local_addr()? != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "inherited listener is bound to a different address",
        ));
    }
    Ok(listener)
}

fn set_close_on_exec(fd: &impl AsFd, close: bool) -> io::Result<()> {
    let fd = fd.as_fd().as_raw_fd();
    let flags = if close { libc::FD_CLOEXEC } else { 0 };
    // SAFETY: `fd` is borrowed open for the call; F_SETFD only changes its
    // descriptor flags.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Replaces this process image with its own executable (`/proc/self/exe`,
/// the exact file this image runs and whose capabilities setup changed),
/// keeping `listeners` open for the next image. Returns only on failure.
pub fn reexec(
    args: &[OsString],
    generation: u64,
    listeners: &[(SocketAddr, OwnedFd)],
) -> io::Error {
    let mut value = format!("{};{generation};", std::process::id());
    for (index, (address, fd)) in listeners.iter().enumerate() {
        if let Err(error) = set_close_on_exec(fd, false) {
            return error;
        }
        if index > 0 {
            value.push(',');
        }
        value.push_str(&format!("{}@{address}", fd.as_raw_fd()));
    }
    let mut command = Command::new(SELF_EXE);
    if let Some((program, arguments)) = args.split_first() {
        command.arg0(program).args(arguments);
    }
    command.env(REEXEC_ENV, value).exec()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn revision2(permitted: u64, effective: bool) -> Vec<u8> {
        let magic = VFS_CAP_REVISION_2 | u32::from(effective);
        [magic, permitted as u32, 0, (permitted >> 32) as u32, 0]
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect()
    }

    #[test]
    fn vfs_cap_data_decodes_every_revision_and_the_effective_flag() {
        let bpf = capability_bit(CAP_SYS_PTRACE) | capability_bit(CAP_BPF);
        assert_eq!(
            parse_vfs_cap_data(&revision2(bpf, true)).unwrap(),
            FileCapabilities {
                permitted: bpf,
                effective: true
            }
        );
        let mut revision3 = revision2(capability_bit(CAP_SYS_PTRACE), false);
        revision3[3] = 0x03;
        revision3.extend(0_u32.to_le_bytes());
        assert_eq!(
            parse_vfs_cap_data(&revision3).unwrap(),
            FileCapabilities {
                permitted: capability_bit(CAP_SYS_PTRACE),
                effective: false
            }
        );
        let revision1: Vec<u8> = [VFS_CAP_REVISION_1 | 1, 1 << CAP_SYS_PTRACE, 0]
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect();
        assert_eq!(
            parse_vfs_cap_data(&revision1).unwrap().permitted,
            capability_bit(CAP_SYS_PTRACE)
        );
    }

    #[test]
    fn vfs_cap_data_rejects_truncated_unknown_and_mismatched_sizes() {
        assert!(parse_vfs_cap_data(&[0x02]).is_err());
        let mut unknown = revision2(1, true);
        unknown[3] = 0x07;
        assert!(parse_vfs_cap_data(&unknown).is_err());
        let mut long = revision2(1, true);
        long.push(0);
        assert!(parse_vfs_cap_data(&long).is_err());
    }

    #[test]
    fn process_capabilities_read_effective_bounding_and_no_new_privs() {
        let status =
            "Name:\tvosu\nCapEff:\t0000000000080000\nCapBnd:\t000001ffffffffff\nNoNewPrivs:\t1\n";
        assert_eq!(
            parse_process_capabilities(status).unwrap(),
            (1 << 19, 0x1ff_ffff_ffff, true)
        );
        let old_kernel = "CapEff:\t0\nCapBnd:\tffffffffff\n";
        assert!(!parse_process_capabilities(old_kernel).unwrap().2);
        assert!(parse_process_capabilities("CapEff:\t0\n").is_err());
    }

    #[test]
    fn reexec_env_is_bound_to_this_process_and_rejects_unsafe_entries() {
        assert_eq!(
            parse_reexec_env("41;2;7@127.0.0.1:24050,8@[::1]:24051", 41).unwrap(),
            Some((
                2,
                vec![
                    (7, "127.0.0.1:24050".parse().unwrap()),
                    (8, "[::1]:24051".parse().unwrap())
                ]
            ))
        );
        assert_eq!(parse_reexec_env("41;1;", 41).unwrap(), Some((1, vec![])));
        assert_eq!(parse_reexec_env("40;1;7@127.0.0.1:1", 41).unwrap(), None);
        for malformed in [
            "41",
            "41;x;",
            "41;1;7",
            "41;1;2@127.0.0.1:1",
            "41;1;7@127.0.0.1:1,7@127.0.0.1:2",
            "41;1;7@nowhere",
        ] {
            assert!(parse_reexec_env(malformed, 41).is_err(), "{malformed}");
        }
    }

    #[test]
    fn handed_over_listener_keeps_queued_connections_and_is_close_on_exec_again() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handed = listener.as_fd().try_clone_to_owned().unwrap();
        drop(listener);
        // A client connecting while no image accepts is queued, not refused.
        let mut client = std::net::TcpStream::connect(address).unwrap();
        set_close_on_exec(&handed, false).unwrap();
        let fd = std::os::fd::IntoRawFd::into_raw_fd(handed);
        // SAFETY: `fd` came from `into_raw_fd` above and is adopted once.
        let adopted = unsafe { adopt_listener(fd, address) }.unwrap();
        // SAFETY: F_GETFD only reads the flags of the adopted descriptor.
        let flags = unsafe { libc::fcntl(adopted.as_raw_fd(), libc::F_GETFD) };
        assert_eq!(flags & libc::FD_CLOEXEC, libc::FD_CLOEXEC);
        let (mut accepted, _) = adopted.accept().unwrap();
        std::io::Write::write_all(&mut client, b"x").unwrap();
        let mut byte = [0];
        std::io::Read::read_exact(&mut accepted, &mut byte).unwrap();
        assert_eq!(&byte, b"x");
    }

    #[test]
    fn adoption_rejects_non_listening_and_rebound_descriptors() {
        let stream_owner = TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = std::net::TcpStream::connect(stream_owner.local_addr().unwrap()).unwrap();
        let fd = std::os::fd::IntoRawFd::into_raw_fd(OwnedFd::from(stream));
        // SAFETY: `fd` came from `into_raw_fd` above; on failure it stays
        // unowned by the adoption, so close it here.
        let error = unsafe { adopt_listener(fd, stream_owner.local_addr().unwrap()) }.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        // SAFETY: the failed adoption above did not take ownership of `fd`.
        drop(unsafe { OwnedFd::from_raw_fd(fd) });

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let other: SocketAddr = "127.0.0.1:1".parse().unwrap();
        let fd = std::os::fd::IntoRawFd::into_raw_fd(OwnedFd::from(listener));
        // SAFETY: `fd` came from `into_raw_fd` above and is adopted once.
        let error = unsafe { adopt_listener(fd, other) }.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
}

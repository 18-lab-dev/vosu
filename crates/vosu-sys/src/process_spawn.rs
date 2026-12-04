//! The one way this process creates child processes
//! (`docs/v2/plugin-abi.md` §7.4).
//!
//! On Windows a plugin-host spawn briefly holds inheritable duplicates of
//! its ring objects, and any `CreateProcess` call with
//! `bInheritHandles = TRUE` and no handle list would inherit them. Rust's
//! `std::process::Command` (and so `tokio::process::Command`) passes exactly
//! that, under a lock private to the standard library. Every child-process
//! creation in the daemon therefore goes through this module, which holds
//! one process-wide gate around the creation itself; the plugin-host spawn
//! holds the same gate from creating its duplicates until it has closed
//! them. Waiting for a child happens outside the gate, so a long-running
//! child never delays a plugin-host spawn.
//!
//! `clippy.toml` disallows the direct `spawn`/`output`/`status` calls and
//! the `open` launchers that create processes internally, naming these
//! wrappers. On Linux, where every descriptor Rust opens is close-on-exec,
//! the gate is a passthrough and the wrappers only keep one convention.

use std::ffi::OsStr;
use std::io;
use std::process::{Child, Command, ExitStatus, Output, Stdio};

#[cfg(windows)]
static GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Proof that this thread holds the creation gate.
#[must_use = "the gate is released when the guard drops"]
pub(crate) struct GateGuard {
    #[cfg(windows)]
    _guard: std::sync::MutexGuard<'static, ()>,
}

/// Takes the process-wide creation gate. Hold it only around the system
/// calls that create a process (and, for a plugin-host spawn, its
/// inheritable duplicates), never across a wait for a child.
pub(crate) fn hold() -> GateGuard {
    GateGuard {
        // The gate guards no data, so a panic while it was held leaves
        // nothing inconsistent.
        #[cfg(windows)]
        _guard: GATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    }
}

#[cfg(target_os = "linux")]
fn linux_open_commands(target: &OsStr) -> impl Iterator<Item = Command> {
    let distro = std::env::var_os("WSL_DISTRO_NAME");
    let wsl = distro.is_some()
        || std::env::var_os("WSL_INTEROP").is_some()
        || std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .is_ok_and(|release| release.to_ascii_lowercase().contains("microsoft"));
    linux_open_commands_for(target, wsl, distro)
}

#[cfg(target_os = "linux")]
fn linux_open_commands_for(
    target: &OsStr,
    wsl: bool,
    distro: Option<std::ffi::OsString>,
) -> impl Iterator<Item = Command> {
    let safe_path = if target.as_encoded_bytes().starts_with(b"-") {
        std::borrow::Cow::Owned({
            let mut path = std::ffi::OsString::from("./");
            path.push(target);
            path
        })
    } else {
        std::borrow::Cow::Borrowed(target)
    };
    wsl.then_some(["wslview", "powershell.exe"])
        .into_iter()
        .flatten()
        .chain(["xdg-open", "gio", "gnome-open", "kde-open"])
        .map(move |program| {
            let mut command = Command::new(program);
            match program {
                "powershell.exe" => {
                    // Stock WSL need not have wslview. Transfer the fallback
                    // target as data, never interpolate it into a command line.
                    let mut wslenv = std::env::var_os("WSLENV").unwrap_or_default();
                    if !wslenv.is_empty() {
                        wslenv.push(":");
                    }
                    wslenv.push("VOSU_OPEN_TARGET/w");
                    command
                        .args([
                            "-NoProfile",
                            "-NonInteractive",
                            "-Command",
                            "Start-Process -FilePath $env:VOSU_OPEN_TARGET",
                        ])
                        .env("WSLENV", wslenv)
                        .env(
                            "VOSU_OPEN_TARGET",
                            wsl_open_target(target, distro.as_deref()),
                        );
                }
                "kde-open" => {
                    command.arg("--").arg(target);
                }
                "gio" => {
                    command.arg("open").arg(&safe_path);
                }
                _ => {
                    command.arg(&safe_path);
                }
            }
            command
        })
}

#[cfg(target_os = "linux")]
fn wsl_open_target<'a>(target: &'a OsStr, distro: Option<&OsStr>) -> std::borrow::Cow<'a, OsStr> {
    if let Some(path) = target.to_str().filter(|path| path.starts_with('/')) {
        if let Some(mount) = path.strip_prefix("/mnt/")
            && let [drive] = mount.split('/').next().unwrap_or_default().as_bytes()
            && drive.is_ascii_alphabetic()
        {
            let drive = char::from(drive.to_ascii_uppercase());
            let relative = mount.get(2..).unwrap_or_default().replace('/', "\\");
            return std::borrow::Cow::Owned(format!("{drive}:\\{relative}").into());
        }
        if let Some(distro) = distro
            .and_then(OsStr::to_str)
            .filter(|distro| !distro.is_empty())
        {
            return std::borrow::Cow::Owned(
                format!(r"\\wsl$\{distro}{}", path.replace('/', "\\")).into(),
            );
        }
    }
    std::borrow::Cow::Borrowed(target)
}

/// Opens `target` with its default application in a new session, without
/// waiting for the launcher to exit.
#[cfg(target_os = "linux")]
pub fn open_detached(target: impl AsRef<OsStr>) -> io::Result<()> {
    use std::os::unix::process::CommandExt as _;

    let mut last = None;
    for mut command in linux_open_commands(target.as_ref()) {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: this runs after fork and before exec. It uses only
        // async-signal-safe syscalls and captures no process-owned state.
        unsafe {
            command.pre_exec(|| {
                match libc::fork() {
                    -1 => return Err(io::Error::last_os_error()),
                    0 => {}
                    _ => libc::_exit(0),
                }
                if libc::setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        // Only the short-lived intermediate child is ours to reap. The
        // launcher itself can keep running without retaining a daemon child.
        match status(&mut command) {
            Ok(_) => return Ok(()),
            Err(error) => last = Some(error),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("no launcher available")))
}

#[cfg(all(test, target_os = "linux"))]
mod linux_open_tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt;

    #[test]
    fn launchers_treat_a_non_utf8_dash_path_as_data() {
        let target = OsStr::from_bytes(b"-name-\xff");
        let safe_target = OsStr::from_bytes(b"./-name-\xff");
        let commands = linux_open_commands_for(target, false, None).collect::<Vec<_>>();
        let actual = commands
            .iter()
            .map(|command| {
                (
                    command.get_program(),
                    command.get_args().collect::<Vec<_>>(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            actual,
            [
                (OsStr::new("xdg-open"), vec![safe_target]),
                (OsStr::new("gio"), vec![OsStr::new("open"), safe_target]),
                (OsStr::new("gnome-open"), vec![safe_target]),
                (OsStr::new("kde-open"), vec![OsStr::new("--"), target]),
            ]
        );
    }

    #[test]
    fn wsl_tries_its_host_launchers_before_linux_desktop_launchers() {
        let target = OsStr::new("/home/user/a name's file");
        let mut commands = linux_open_commands_for(target, true, Some("Ubuntu".into()));
        let wslview = commands.next().unwrap();
        assert_eq!(wslview.get_program(), "wslview");
        assert_eq!(wslview.get_args().collect::<Vec<_>>(), [target]);
        let powershell = commands.next().unwrap();
        assert_eq!(powershell.get_program(), "powershell.exe");
        assert_eq!(
            powershell.get_args().last().unwrap(),
            "Start-Process -FilePath $env:VOSU_OPEN_TARGET"
        );
        assert_eq!(
            powershell
                .get_envs()
                .find_map(|(key, value)| (key == "VOSU_OPEN_TARGET").then_some(value))
                .flatten(),
            Some(OsStr::new(r"\\wsl$\Ubuntu\home\user\a name's file"))
        );
        assert_eq!(commands.next().unwrap().get_program(), "xdg-open");
    }
}

/// `open::that_detached` under the gate: opens `target` with its default
/// application without waiting for the launcher.
#[cfg(not(target_os = "linux"))]
#[expect(
    clippy::disallowed_methods,
    reason = "the gated wrapper for open's detached launcher, which only spawns"
)]
pub fn open_detached(target: impl AsRef<OsStr>) -> io::Result<()> {
    let _gate = hold();
    open::that_detached(target)
}

/// Tries each platform launcher for `target` in turn, each spawned under the
/// gate and awaited outside it, and succeeds on the first that exits successfully.
pub fn open(target: impl AsRef<OsStr>) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    let commands = linux_open_commands(target.as_ref());
    #[cfg(not(target_os = "linux"))]
    let commands = open::commands(target);

    let mut last = None;
    for mut command in commands {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match status(&mut command) {
            Ok(exit) if exit.success() => return Ok(()),
            Ok(exit) => {
                return Err(io::Error::other(format!(
                    "launcher {command:?} failed with {exit}"
                )));
            }
            Err(error) => last = Some(error),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("no launcher available")))
}

/// `Command::spawn` under the gate.
#[expect(
    clippy::disallowed_methods,
    reason = "the gated wrapper every other spawn site goes through"
)]
pub fn spawn(command: &mut Command) -> io::Result<Child> {
    let _gate = hold();
    command.spawn()
}

/// `Command::status`: spawns under the gate (with `status`'s inherited
/// standard handles) and waits outside it.
pub fn status(command: &mut Command) -> io::Result<ExitStatus> {
    spawn(command)?.wait()
}

/// `Command::output`: spawns under the gate with `output`'s standard
/// handles (stdin null, stdout and stderr captured) and waits outside it.
/// A caller that needs other standard handles uses [`spawn`] and
/// `Child::wait_with_output`.
pub fn output(command: &mut Command) -> io::Result<Output> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    spawn(command)?.wait_with_output()
}

/// `tokio::process::Command::spawn` under the gate. The gate is a short
/// synchronous critical section around `CreateProcess`, which tokio's own
/// `spawn` already performs synchronously on the calling thread.
#[expect(
    clippy::disallowed_methods,
    reason = "the gated wrapper every other spawn site goes through"
)]
pub fn spawn_tokio(command: &mut tokio::process::Command) -> io::Result<tokio::process::Child> {
    let _gate = hold();
    command.spawn()
}

/// `tokio::process::Command::output`: spawns under the gate with `output`'s
/// standard handles and awaits the output outside it. Dropping the future
/// drops the child, so `kill_on_drop` behaves as with `output`.
pub async fn output_tokio(command: &mut tokio::process::Command) -> io::Result<Output> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    spawn_tokio(command)?.wait_with_output().await
}

#[cfg(test)]
mod tests;

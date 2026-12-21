use std::{
    ffi::{OsStr, OsString},
    io,
};

#[cfg(target_os = "linux")]
use std::env;

use super::Bundle;

pub(super) const HELP_TEXT: &str = "Usage: vosu [OPTION]...\n       vosu logs [--follow] [-n N]\n       vosu x <plugin-id|tool-id> <action> [json-args] [--detach] [--session <id>]\n\nOptions:\n  -h, --help     Print this help\n  -s, --setup    Authenticate and install supported Linux capabilities\n  -V, --version  Print the version\n  --update       Enable startup update check for this run (--update=true|false)\n  --no-update    Disable startup update check for this run\n  --onedrive     Hide the portable-data warning in OneDrive (--onedrive=true|false)\n  --tool <dir>   Load a trusted development tool (repeatable)\n  --plugin <dir> Load a development plugin (repeatable; debug and prerelease builds).\n                 A process plugin runs only after you approve it on the dashboard\n\nLogs:\n  --follow      Follow live daemon logs (Ctrl-C to stop)\n  -n N          Print the last N lines (default: 50)\n";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum CliCommand {
    Help,
    Setup,
    Version,
    Logs {
        lines: usize,
        follow: bool,
        window: bool,
    },
    #[cfg(target_os = "linux")]
    ProbeBackend(BackendProbe),
    #[cfg(windows)]
    InstallerLogin {
        enable: bool,
    },
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum BackendProbe {
    Ebpf,
    CnProc,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum CommandInvocation {
    RunDaemon,
    Command(CliCommand),
    InvalidInput,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ArgumentKind {
    Other,
    Command(CliCommand),
    InvalidCommand,
}

pub(super) fn classify_command_invocation(raw_args: &[OsString]) -> CommandInvocation {
    if raw_args.len() <= 1 {
        return CommandInvocation::RunDaemon;
    }
    if raw_args.get(1).is_some_and(|arg| arg == "logs") {
        return parse_logs(&raw_args[2..])
            .map(CommandInvocation::Command)
            .unwrap_or(CommandInvocation::InvalidInput);
    }
    let mut command = None;
    let mut iter = raw_args.iter().skip(1);
    while let Some(argument) = iter.next() {
        match classify_argument(argument) {
            ArgumentKind::Command(candidate) => {
                if command.replace(candidate).is_some() {
                    return CommandInvocation::InvalidInput;
                }
            }
            ArgumentKind::InvalidCommand => return CommandInvocation::InvalidInput,
            ArgumentKind::Other => {
                if !consume_daemon_argument(argument, &mut iter) {
                    return CommandInvocation::InvalidInput;
                }
            }
        }
    }

    match command {
        None => CommandInvocation::RunDaemon,
        Some(command) if raw_args.len() == 2 => CommandInvocation::Command(command),
        Some(_) => CommandInvocation::InvalidInput,
    }
}

fn consume_daemon_argument<'a>(
    argument: &OsStr,
    rest: &mut impl Iterator<Item = &'a OsString>,
) -> bool {
    if argument == OsStr::new("--tool") || argument == OsStr::new("--plugin") {
        return rest.next().is_some_and(|value| !value.is_empty());
    }
    if has_nonempty_os_prefix(argument, "--tool=")
        || has_nonempty_os_prefix(argument, "--plugin=")
        || has_nonempty_os_prefix(argument, "--update-record=")
        || has_nonempty_os_prefix(argument, "--update-token=")
        || has_nonempty_os_prefix(argument, "--update-ready=")
    {
        return true;
    }
    matches!(
        argument.to_str(),
        Some(
            "--update"
                | "--no-update"
                | "--update=true"
                | "--update=false"
                | "--onedrive"
                | "--onedrive=true"
                | "--onedrive=false"
                | "--update-helper"
                | "--update-candidate"
                | "--update-rollback"
        )
    )
}

#[cfg(unix)]
fn has_nonempty_os_prefix(value: &OsStr, prefix: &str) -> bool {
    use std::os::unix::ffi::OsStrExt;
    value
        .as_bytes()
        .strip_prefix(prefix.as_bytes())
        .is_some_and(|tail| !tail.is_empty())
}

#[cfg(windows)]
fn has_nonempty_os_prefix(value: &OsStr, prefix: &str) -> bool {
    use std::os::windows::ffi::OsStrExt;
    let value: Vec<u16> = value.encode_wide().collect();
    let prefix: Vec<u16> = prefix.encode_utf16().collect();
    value
        .strip_prefix(prefix.as_slice())
        .is_some_and(|tail| !tail.is_empty())
}

fn parse_logs(arguments: &[OsString]) -> Option<CliCommand> {
    let mut lines = 50;
    let mut follow = false;
    let mut window = false;
    let mut count_seen = false;
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        match argument.to_str()? {
            "--follow" if !follow => follow = true,
            "--window" if !window => window = true,
            "-n" if !count_seen => {
                let value = arguments.next()?.to_str()?;
                if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                    return None;
                }
                lines = value.parse().ok()?;
                count_seen = true;
            }
            _ => return None,
        }
    }
    Some(CliCommand::Logs {
        lines,
        follow,
        window,
    })
}

fn classify_argument(argument: &OsStr) -> ArgumentKind {
    match argument.to_str() {
        Some("-h" | "--help") => ArgumentKind::Command(CliCommand::Help),
        Some("-s" | "--setup") => ArgumentKind::Command(CliCommand::Setup),
        Some("-V" | "--version") => ArgumentKind::Command(CliCommand::Version),
        #[cfg(windows)]
        Some("--installer-start-at-login") => {
            ArgumentKind::Command(CliCommand::InstallerLogin { enable: true })
        }
        #[cfg(windows)]
        Some("--installer-remove-login") => {
            ArgumentKind::Command(CliCommand::InstallerLogin { enable: false })
        }
        Some("-g" | "--generate-offsets") => ArgumentKind::InvalidCommand,
        #[cfg(target_os = "linux")]
        Some("--vosu-internal-probe-backend=ebpf") => {
            ArgumentKind::Command(CliCommand::ProbeBackend(BackendProbe::Ebpf))
        }
        #[cfg(target_os = "linux")]
        Some("--vosu-internal-probe-backend=cn-proc") => {
            ArgumentKind::Command(CliCommand::ProbeBackend(BackendProbe::CnProc))
        }
        Some("--setcap") => ArgumentKind::InvalidCommand,
        Some(argument) if argument.starts_with("--setcap=") => ArgumentKind::InvalidCommand,
        Some(argument) if malformed_public_command(argument) => ArgumentKind::InvalidCommand,
        #[cfg(target_os = "linux")]
        Some(argument) if malformed_backend_probe(argument) => ArgumentKind::InvalidCommand,
        Some(_) | None => ArgumentKind::Other,
    }
}

fn malformed_public_command(argument: &str) -> bool {
    argument.starts_with("--help=")
        || argument.starts_with("--setup=")
        || argument.starts_with("--version=")
        || argument.starts_with("--generate-offsets=")
        || (argument.len() > 2
            && argument.starts_with('-')
            && matches!(argument.as_bytes()[1], b'h' | b's' | b'V' | b'g'))
}

#[cfg(target_os = "linux")]
fn malformed_backend_probe(argument: &str) -> bool {
    argument == "--vosu-internal-probe-backend"
        || argument.starts_with("--vosu-internal-probe-backend=")
}

pub(super) async fn run_command(command: CliCommand, bundle: &Bundle) -> io::Result<()> {
    match command {
        CliCommand::Help => {
            print!("{HELP_TEXT}");
            Ok(())
        }
        CliCommand::Setup => run_setup(bundle).await,
        CliCommand::Version => {
            println!("vosu {}", bundle.version);
            Ok(())
        }
        CliCommand::Logs {
            lines,
            follow,
            window,
        } => {
            #[cfg(target_os = "linux")]
            if should_open_linux_log_window(window, std::io::IsTerminal::is_terminal(&io::stdout()))
            {
                let channel = vosu_sys::platform::BuildChannel::from_version(bundle.version)
                    .map_err(io::Error::other)?;
                let logs_dir = crate::logging::system_logs_dir(channel)?;
                return tokio::task::spawn_blocking(move || {
                    crate::desktop::tray_logs::show_logs(&logs_dir)
                })
                .await
                .map_err(io::Error::other)?;
            }
            #[cfg(windows)]
            if window {
                vosu_sys::platform::open_log_console()?;
            }
            #[cfg(not(any(windows, target_os = "linux")))]
            let _ = window;
            let result = async {
                let channel = vosu_sys::platform::BuildChannel::from_version(bundle.version)
                    .map_err(io::Error::other)?;
                let logs_dir = crate::logging::system_logs_dir(channel)?;
                let cancellation = tokio_util::sync::CancellationToken::new();
                let signal = cancellation.clone();
                let interrupt = tokio::spawn(async move {
                    if tokio::signal::ctrl_c().await.is_ok() {
                        signal.cancel();
                    }
                });
                let result =
                    crate::logging::print_logs(&logs_dir, lines, follow, cancellation).await;
                interrupt.abort();
                result
            }
            .await;
            #[cfg(windows)]
            if window && let Err(error) = &result {
                eprintln!("vosu logs failed: {error}");
                eprintln!("Press Enter to close...");
                let _ = tokio::task::spawn_blocking(|| {
                    let mut line = String::new();
                    let _ = io::stdin().read_line(&mut line);
                })
                .await;
            }
            result
        }
        #[cfg(target_os = "linux")]
        CliCommand::ProbeBackend(backend) => run_backend_probe(backend, bundle),
        #[cfg(windows)]
        CliCommand::InstallerLogin { enable } => installer_login(bundle, enable).await,
    }
}

#[cfg(windows)]
async fn installer_login(bundle: &Bundle, enable: bool) -> io::Result<()> {
    if enable {
        use vosu_sys::platform::{BuildChannel, Paths};
        let channel = BuildChannel::from_version(bundle.version).map_err(io::Error::other)?;
        let paths = Paths::system(channel)?;
        paths.initialize()?;
        let (config, _) =
            super::config::initialize_startup_storage(bundle, &paths, channel).await?;
        config.update(|config| config.start_at_login = true);
        config.shutdown().await?;
    }
    tokio::task::spawn_blocking(move || crate::desktop::login::reconcile(enable))
        .await
        .map_err(io::Error::other)?
}

#[cfg(target_os = "linux")]
pub(super) fn should_open_linux_log_window(window: bool, stdout_is_terminal: bool) -> bool {
    window && !stdout_is_terminal
}

/// Installs the capabilities, then applies them to a running daemon
/// in place (ADR 0028) and reports what happened.
#[cfg(target_os = "linux")]
async fn run_setup(bundle: &Bundle) -> io::Result<()> {
    let executable = env::current_exe()?;
    let run = tokio::task::spawn_blocking(move || {
        vosu_sys::platform::install_supported_capabilities(&executable)
    })
    .await
    .map_err(io::Error::other)??;
    match run {
        vosu_sys::platform::SetupRun::Elevated => {
            let socket = vosu_sys::platform::BuildChannel::from_version(bundle.version)
                .map_err(io::Error::other)
                .and_then(vosu_sys::platform::Paths::system)
                .and_then(|paths| super::control::socket_path(&paths));
            let lines = match socket {
                Ok(socket) => {
                    super::control::apply_to_running_daemon(&socket, super::control::RESTART_WAIT)
                        .await
                }
                Err(error) => vec![format!(
                    "Could not locate a running vosu ({error}); restart vosu to use the new permissions."
                )],
            };
            for line in lines {
                println!("{line}");
            }
        }
        // pkexec runs this root half for `Elevated` above, which reports;
        // a root shell (sudo) cannot reach the user's daemon.
        vosu_sys::platform::SetupRun::Configured if env::var_os("PKEXEC_UID").is_none() => {
            println!(
                "Run `vosu --setup` as your user to apply this to a running vosu, or start vosu (without sudo)."
            );
        }
        vosu_sys::platform::SetupRun::Configured => {}
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
async fn run_setup(_bundle: &Bundle) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "--setup is supported only on Linux",
    ))
}

#[cfg(all(target_os = "linux", feature = "linux-process-events"))]
fn run_backend_probe(backend: BackendProbe, bundle: &Bundle) -> io::Result<()> {
    use vosu_sys::events::{LinuxProcessEvents, ProcessEventMode};

    let mode = match backend {
        BackendProbe::Ebpf => ProcessEventMode::Ebpf,
        BackendProbe::CnProc => ProcessEventMode::CnProc,
    };
    let comm_hints = backend_probe_hints(bundle)?;
    let _events = LinuxProcessEvents::open(mode, &comm_hints)?;
    Ok(())
}

/// The CN_PROC/eBPF probe's comm hints: the unified name prefilter of every
/// bundled plugin manifest that carries a process matcher.
#[cfg(all(target_os = "linux", feature = "linux-process-events"))]
pub(super) fn backend_probe_hints(bundle: &Bundle) -> io::Result<vosu_sys::events::CommHints> {
    use crate::plugin::{MatchPlatform, MatcherEngine, Prefilter};
    let mut engine = MatcherEngine::new(MatchPlatform::Linux);
    let mut matchers = 0;
    for entry in bundle.plugins {
        let manifest = vosu_plugin_api::manifest::PackageManifest::parse(entry.manifest)
            .and_then(vosu_plugin_api::manifest::PackageManifest::into_plugin)
            .map_err(io::Error::other)?;
        if let Some(matcher) = manifest.matcher {
            engine
                .register(manifest.id, matcher)
                .map_err(io::Error::other)?;
            matchers += 1;
        }
    }
    if matchers == 0 {
        return Err(io::Error::other("no bundled plugin has a process matcher"));
    }
    let Prefilter::Names(names) = engine.prefilter() else {
        return Err(io::Error::other(
            "the backend probe requires a bounded name filter",
        ));
    };
    vosu_sys::events::CommHints::new(names.iter().map(String::as_str)).map_err(io::Error::other)
}

#[cfg(all(target_os = "linux", not(feature = "linux-process-events")))]
fn run_backend_probe(_backend: BackendProbe, _bundle: &Bundle) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "this vosu build does not include Linux process-event backends",
    ))
}

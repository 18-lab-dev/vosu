//! Attach-time classification: `SESSION_DECLINE` (D6), the stable/lazer
//! variant, and root resolution (R19). Reuses F8's
//! `vosu_osu_reader::discovery` classification predicates and startup argument
//! parser. Debug clients are declined; tournament managers are stable priority
//! sessions. A name match is only a candidate: [`crate::confirm`] looks for the
//! client's files when the attach facts alone don't prove a real client.
//!
//! [`decide`] is a pure function of [`AttachFacts`] so every row of §7 this
//! unit owns (1, 4, 5, 6) is testable on either host OS: `platform` is a
//! runtime value, not a `cfg`, and `AttachFacts` can be built by hand in a
//! test without touching the real `#[cfg(windows)]`/`#[cfg(target_os =
//! "linux")]` root-resolution code `from_attached` runs in production.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use vosu_osu_model::enums::ClientType;
use vosu_osu_model::launch::InstanceSettings;
use vosu_osu_reader::discovery::{
    StartupArgs, instance_settings, is_linux_named_name, windows_client,
};
use vosu_plugin_api::memory::ProcessBitness;
use vosu_plugin_api::{Bitness, SessionAttached};

/// Which OS this attach's facts describe. A runtime value (not a `cfg`) so
/// [`decide`] stays testable for both OSes regardless of the host building
/// this crate (plan §7 rows 1, 4, 5, 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Linux,
}

/// Process facts carried by `SESSION_ATTACHED` (A1b/DA), decoded into the
/// shapes this plugin's classification needs, plus the resolved `root`/
/// `executable_root` (R19). `name`/`path`/`args` are themselves `Option`:
/// absent means the host did not send that fact (a pre-amendment host, or
/// Windows never sending `argv`), never an empty value standing in for it.
/// [`decide`] never declines on a missing fact — see its doc comment.
#[derive(Debug, Clone)]
pub struct AttachFacts {
    pub pid: u32,
    pub generation: u64,
    pub handle: u64,
    pub bitness: Bitness,
    /// Windows: the image file name. Linux: the kernel `comm` value.
    pub name: Option<String>,
    pub path: Option<PathBuf>,
    /// Decoded startup arguments: Linux from `argv` (`StartupArgs::parse`,
    /// which itself skips `argv[0]`), Windows from `command_line`
    /// (`StartupArgs::parse_command_line`). `None` only when the host sent
    /// neither field.
    pub args: Option<StartupArgs>,
    /// Whether the facts show a Windows program under Wine (Linux only).
    pub wine: bool,
    /// The osu! data root (R19): Linux `resolve_osu_path(pid)` falling back
    /// to `path`'s parent; Windows `VOSU_OSU_PATH` or `command_line`'s
    /// `argv[0]` parent. Empty when neither `path` nor `command_line` was
    /// sent.
    pub root: PathBuf,
    /// `path`'s parent (R19); empty when `path` is absent.
    pub executable_root: PathBuf,
}
impl AttachFacts {
    #[must_use]
    pub fn from_attached(message: &SessionAttached) -> Self {
        Self::from_attached_with(message, resolve_root)
    }

    /// Like [`Self::from_attached`], with an injectable root resolver
    /// (P3 review #7): a test uses this to avoid the real `/proc`/env-var
    /// reads `resolve_root` performs. Production code (`OsuPlugin::new`)
    /// goes through this directly with `resolve_root`, not through
    /// [`Self::from_attached`], which has no caller of its own.
    #[must_use]
    pub fn from_attached_with(message: &SessionAttached, root_resolver: RootResolver) -> Self {
        let path = message.path.as_ref().map(PathBuf::from);
        let args = if let Some(argv) = &message.argv {
            Some(StartupArgs::parse(argv.iter().cloned().map(OsString::from)))
        } else {
            message
                .command_line
                .as_deref()
                .map(StartupArgs::parse_command_line)
        };
        let root = root_resolver(
            message.pid,
            path.as_deref(),
            message.command_line.as_deref(),
        );
        let executable_root = parent_or_default(path.as_deref());
        let argv0 = message.argv.as_ref().and_then(|argv| argv.first());
        let wine = runs_under_wine(path.as_deref(), argv0.map(String::as_str));
        Self {
            pid: message.pid,
            generation: message.generation,
            handle: message.handle,
            bitness: message.bitness,
            name: message.name.clone(),
            path,
            args,
            wine,
            root,
            executable_root,
        }
    }

    fn name_os(&self) -> Option<OsString> {
        self.name.as_deref().map(OsString::from)
    }
}

/// A root resolver function: see [`AttachFacts::from_attached_with`] and
/// `resolve_root` (the real, default one).
pub type RootResolver = fn(u32, Option<&Path>, Option<&str>) -> PathBuf;

fn parent_or_default(path: Option<&Path>) -> PathBuf {
    path.and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

pub(crate) fn to_process_bitness(bitness: Bitness) -> ProcessBitness {
    match bitness {
        Bitness::X86 => ProcessBitness::X86,
        Bitness::X64 => ProcessBitness::X64,
    }
}

/// What a session needs once its process counts as a real client.
#[derive(Debug, Clone, PartialEq)]
pub struct Identified {
    pub client: ClientType,
    pub settings: InstanceSettings,
    pub root: PathBuf,
    pub executable_root: PathBuf,
    pub pid: u32,
    pub generation: u64,
    /// Carried through to P4's `OsuSession::process`
    /// (`ProcessHandle::with_scan_backend`'s pointer width).
    pub bitness: Bitness,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AttachDecision {
    /// A truthy debug-client-id: `SESSION_DECLINE`, nothing else.
    Decline,
    /// The attach facts alone already prove a real client.
    Identify(Identified),
    /// Only the name matched so far: [`crate::confirm`] must find the
    /// client's own files before this may become a session.
    Confirm(Identified),
}

fn default_settings() -> InstanceSettings {
    InstanceSettings {
        tournament_spectator: false,
        tournament_ipc_id: None,
        devserver_endpoint: None,
    }
}

/// Whether this process is a Windows program running under Wine: the
/// executable is a Wine loader (`wine-preloader`, `wine64-preloader`,
/// `wine`, also Proton's), or Wine rewrote `argv[0]` to a drive path, which
/// covers loaders started through an emulator. A native program that is
/// merely called `osu!.exe` has neither.
fn runs_under_wine(path: Option<&Path>, argv0: Option<&str>) -> bool {
    path.and_then(Path::file_name).is_some_and(|name| {
        name.to_string_lossy()
            .to_ascii_lowercase()
            .contains("wine")
    }) || argv0.is_some_and(|argv0| {
        matches!(argv0.as_bytes(), [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic())
    })
}

/// Classifies one attach (plan §7 rows 1, 4, 5, 6). The matcher only looked
/// at the process name, which any program can carry, so a name alone is
/// never enough to identify a session.
///
/// Missing `args` never decline: a decline needs positive evidence of a
/// truthy `debug-client-id`, not "we can't tell", and yields
/// `InstanceSettings::default`-shaped settings (R10/owner note: an older
/// host simply cannot express spectator/devserver flags).
#[must_use]
pub fn decide(facts: &AttachFacts, platform: Platform) -> AttachDecision {
    if facts.args.as_ref().is_some_and(|args| {
        args.get("debug-client-id")
            .is_some_and(|value| value.is_truthy())
    }) {
        return AttachDecision::Decline;
    }
    let identified = |client| Identified {
        client,
        settings: facts
            .args
            .as_ref()
            .map_or_else(default_settings, instance_settings),
        root: facts.root.clone(),
        executable_root: facts.executable_root.clone(),
        pid: facts.pid,
        generation: facts.generation,
        bitness: facts.bitness,
    };
    let tournament = facts
        .args
        .as_ref()
        .is_some_and(|args| args.get("tournament").is_some());
    let name = facts.name_os();
    let named = name.as_deref().is_some_and(is_linux_named_name);
    match platform {
        Platform::Linux if facts.wine && (named || tournament || name.is_none()) => {
            AttachDecision::Identify(identified(ClientType::Stable))
        }
        // The tournament manager is always the stable priority session.
        // `osu!.exe` outside a recognizable Wine may be one an emulator
        // hosts; the client's own folder has to show it.
        _ if tournament || (platform == Platform::Linux && named) => {
            AttachDecision::Confirm(identified(ClientType::Stable))
        }
        Platform::Linux => AttachDecision::Confirm(identified(ClientType::Lazer)),
        Platform::Windows => AttachDecision::Confirm(identified(windows_client(
            to_process_bitness(facts.bitness),
        ))),
    }
}

/// R19: Linux `resolve_osu_path(pid)` (a real `/proc` read, so gated to the
/// one target it can run on) falling back to `path`'s parent; Windows
/// `VOSU_OSU_PATH` or `command_line`'s `argv[0]` parent, via
/// [`windows_root_from_command_line`] (the "cfg(windows) root rule" the
/// native vm-test exercises directly, without the env var, to stay
/// deterministic under parallel tests).
pub(crate) fn resolve_root(pid: u32, path: Option<&Path>, command_line: Option<&str>) -> PathBuf {
    #[cfg(target_os = "linux")]
    {
        let _ = command_line;
        vosu_osu_reader::discovery::resolve_osu_path(pid)
            .unwrap_or_else(|_| parent_or_default(path))
    }
    #[cfg(windows)]
    {
        let _ = pid;
        if let Some(value) = std::env::var_os("VOSU_OSU_PATH").filter(|value| !value.is_empty()) {
            return PathBuf::from(value);
        }
        command_line
            .map(windows_root_from_command_line)
            .unwrap_or_else(|| parent_or_default(path))
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = (pid, command_line);
        parent_or_default(path)
    }
}

/// Windows root rule (R19, `src/instance/discovery.rs:300-314`): the first
/// whitespace-delimited token, or the quoted span after a leading `"`, of
/// the raw OS command line is `argv[0]`; its parent directory is the root.
/// Pure string handling — deliberately does not read `VOSU_OSU_PATH` itself
/// (that stays in [`resolve_root`]) so this one function can be exercised
/// directly and deterministically by the native `cfg(windows)` test.
#[cfg_attr(
    not(windows),
    expect(dead_code, reason = "exercised only by the windows-native test")
)]
fn windows_root_from_command_line(command_line: &str) -> PathBuf {
    let command_line = command_line.trim_start();
    let executable = if let Some(quoted) = command_line.strip_prefix('"') {
        quoted.split_once('"').map_or(quoted, |(path, _)| path)
    } else {
        command_line.split_whitespace().next().unwrap_or_default()
    };
    Path::new(executable)
        .parent()
        .unwrap_or_else(|| Path::new(""))
        .to_path_buf()
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::*;

    fn facts(name: Option<&str>, bitness: Bitness, args: Option<StartupArgs>) -> AttachFacts {
        AttachFacts {
            pid: 123,
            generation: 1,
            handle: 1,
            bitness,
            name: name.map(str::to_owned),
            path: None,
            args,
            wine: false,
            root: PathBuf::from("/osu"),
            executable_root: PathBuf::from("/osu"),
        }
    }

    fn args(flags: &[&str]) -> Option<StartupArgs> {
        Some(StartupArgs::from_array(
            flags.iter().map(|flag| OsString::from(*flag)),
        ))
    }

    /// The client a candidate would become, still unconfirmed.
    fn candidate(facts: &AttachFacts, platform: Platform) -> Identified {
        match decide(facts, platform) {
            AttachDecision::Confirm(identified) => identified,
            other => panic!("expected Confirm, got {other:?}"),
        }
    }

    /// §7 row 1: bitness picks the Windows variant; the name alone is
    /// never proof of a real client.
    #[test]
    fn windows_bitness_selects_the_variant_to_confirm() {
        let lazer = facts(Some("OSULAZER.EXE"), Bitness::X64, None);
        assert_eq!(
            candidate(&lazer, Platform::Windows).client,
            ClientType::Lazer
        );
        let stable = facts(Some("osu!.exe"), Bitness::X86, None);
        assert_eq!(
            candidate(&stable, Platform::Windows).client,
            ClientType::Stable
        );
    }

    /// §7 row 4: a Wine-hosted `osu!.exe` is stable from its facts. The same
    /// name on a native program proves nothing.
    #[test]
    fn linux_stable_needs_wine_and_every_other_process_is_only_a_candidate() {
        for name in [Some("osu!.exe"), Some("wine-osu!.exe"), None] {
            let mut attach = facts(name, Bitness::X86, None);
            attach.wine = true;
            assert!(
                matches!(
                    decide(&attach, Platform::Linux),
                    AttachDecision::Identify(Identified {
                        client: ClientType::Stable,
                        ..
                    })
                ),
                "{name:?}"
            );
        }
        for (name, wine, client) in [
            (Some("osu!"), false, ClientType::Lazer),
            (Some("osu!.exe"), false, ClientType::Stable),
            (None, false, ClientType::Lazer),
            // Wine helpers such as the installer are not the game.
            (Some("osu!install.exe"), true, ClientType::Lazer),
        ] {
            let mut attach = facts(name, Bitness::X64, None);
            attach.wine = wine;
            assert_eq!(
                candidate(&attach, Platform::Linux).client,
                client,
                "{name:?} wine={wine}"
            );
        }
    }

    #[test]
    fn wine_is_recognized_by_its_loader_or_a_drive_path() {
        for path in [
            "/usr/lib/wine/x86_64-unix/wine-preloader",
            "/steam/Proton/files/bin/wine64-preloader",
            "/opt/wine/bin/wine",
        ] {
            assert!(runs_under_wine(Some(Path::new(path)), None), "{path}");
        }
        // An emulator hosts the loader: only Wine's own argv shows it.
        assert!(runs_under_wine(
            Some(Path::new("/usr/bin/box64")),
            Some(r"D:\osu!.exe")
        ));
        for (path, argv0) in [
            ("/tmp/fake/osu!.exe", "osu!.exe"),
            ("/home/user/wine/osu!.exe", "/home/user/wine/osu!.exe"),
            ("/tmp/fake/osu!", ""),
        ] {
            assert!(
                !runs_under_wine(Some(Path::new(path)), Some(argv0)),
                "{path}"
            );
        }
        assert!(!runs_under_wine(None, None));
    }

    /// §7 row 5: `command_filters_follow_presence_and_truthiness`.
    #[test]
    fn command_filters_decline_before_classification() {
        for flag in ["--debug-client-id=1", "--debug-client-id=x"] {
            let attach = facts(Some("osu!.exe"), Bitness::X86, args(&[flag]));
            assert_eq!(decide(&attach, Platform::Windows), AttachDecision::Decline);
        }
        // `0` and the literal `false` are not truthy, and absent arguments
        // are not evidence of a debug client.
        for arguments in [
            args(&["--debug-client-id=0"]),
            args(&["--debug-client-id=false"]),
            None,
        ] {
            let attach = facts(Some("osu!.exe"), Bitness::X86, arguments);
            candidate(&attach, Platform::Windows);
        }
    }

    /// A tournament manager is stable on both platforms whatever its width.
    #[test]
    fn a_tournament_manager_is_stable() {
        let mut attach = facts(Some("osu!.exe"), Bitness::X64, args(&["--tournament="]));
        assert_eq!(
            candidate(&attach, Platform::Windows).client,
            ClientType::Stable
        );
        assert_eq!(
            candidate(&attach, Platform::Linux).client,
            ClientType::Stable
        );
        attach.wine = true;
        assert!(matches!(
            decide(&attach, Platform::Linux),
            AttachDecision::Identify(Identified {
                client: ClientType::Stable,
                ..
            })
        ));
    }

    /// §7 row 6: `spectator_and_devserver_settings_are_typed`.
    #[test]
    fn spectator_and_devserver_settings_are_typed() {
        let attach = facts(
            Some("osu!.exe"),
            Bitness::X86,
            args(&["--spectateclient=12", "--devserver=https://example.test"]),
        );
        let settings = candidate(&attach, Platform::Windows).settings;
        assert_eq!(settings.tournament_ipc_id, Some(12.0));
        assert!(settings.tournament_spectator);
        assert_eq!(
            settings.devserver_endpoint.as_deref(),
            Some(std::ffi::OsStr::new("https://example.test"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_root_rule_reads_argv0_from_the_raw_command_line() {
        assert_eq!(
            windows_root_from_command_line(r#""C:\Games\osu!\osu!.exe" --tournament"#),
            PathBuf::from(r"C:\Games\osu!")
        );
        assert_eq!(
            windows_root_from_command_line(r"C:\Games\osu!\osulazer.exe --devserver=x"),
            PathBuf::from(r"C:\Games\osu!")
        );
        // No parent (bare filename): falls back to an empty path, exactly
        // `Path::new("").to_path_buf()` (1.x `windows_instance_root`).
        assert_eq!(
            windows_root_from_command_line("osu!.exe"),
            PathBuf::from("")
        );
    }
}

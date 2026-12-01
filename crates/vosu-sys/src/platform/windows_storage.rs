use super::{BuildChannel, PathResolver};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// Where a Windows launch keeps config, data and cache.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WindowsStorage {
    Portable,
    PortableOneDrive,
    PortableReadOnly,
    Installed,
    Profile,
    OneDriveFallback,
    ReadOnlyFallback,
}

impl WindowsStorage {
    fn uses_user_roots(self) -> bool {
        matches!(
            self,
            Self::Installed | Self::Profile | Self::OneDriveFallback | Self::ReadOnlyFallback
        )
    }
}

pub(super) fn select(
    resolver: &impl PathResolver,
    program: &Path,
    channel: BuildChannel,
) -> io::Result<WindowsStorage> {
    select_with(resolver, program, channel, windows_directory_writable)
}

fn select_with(
    resolver: &impl PathResolver,
    program: &Path,
    channel: BuildChannel,
    writable: impl FnOnce(&Path) -> bool,
) -> io::Result<WindowsStorage> {
    let installed = present(&program.join("vosu-installed"))?;
    // An install can accumulate program-side directories without having any
    // portable configuration. Only actual config evidence overrides setup.
    let portable = has_state(program, CONFIG_STATE)?
        || if installed {
            has_state(&program.join("prerelease"), CONFIG_STATE)?
        } else {
            present(&program.join("prerelease"))? || has_state(program, DATA_STATE)?
        };
    if installed && !portable {
        return Ok(WindowsStorage::Installed);
    }

    let onedrive = windows_onedrive_contains(program, |name| resolver.env_var(name));
    let writable = onedrive || !program.try_exists()? || writable(program);
    if portable {
        return Ok(if onedrive {
            WindowsStorage::PortableOneDrive
        } else if writable {
            WindowsStorage::Portable
        } else {
            WindowsStorage::PortableReadOnly
        });
    }
    if onedrive {
        return Ok(WindowsStorage::OneDriveFallback);
    }
    if !writable {
        return Ok(WindowsStorage::ReadOnlyFallback);
    }

    // Moving the executable or fixing its ACLs must not abandon profile data.
    for name in ["APPDATA", "LOCALAPPDATA"] {
        if let Some(root) = profile_root(resolver, name) {
            let root = channel.root(root);
            if has_state(&root, CONFIG_STATE)? || has_state(&root, DATA_STATE)? {
                return Ok(WindowsStorage::Profile);
            }
        }
    }
    Ok(WindowsStorage::Portable)
}

fn present(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

const CONFIG_STATE: &[&str] = &[
    "vosu.toml",
    "vosu.env",
    "tosu.env",
    "api-keys.toml",
    "catalog-source-settings.json",
];

// The updater creates <program>/.cache independently of application storage.
const DATA_STATE: &[&str] = &[
    "static",
    "tools",
    "plugins",
    "local-plugins",
    "settings",
    "logs",
    "catalog",
];

fn has_state(root: &Path, names: &[&str]) -> io::Result<bool> {
    for name in names {
        if present(&root.join(name))? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn roots(
    resolver: &impl PathResolver,
    program: &Path,
    storage: WindowsStorage,
) -> io::Result<(PathBuf, PathBuf, PathBuf)> {
    if storage.uses_user_roots() {
        let appdata = user_root(resolver, "APPDATA")?;
        let local = user_root(resolver, "LOCALAPPDATA")?;
        let cache = local.join("cache");
        Ok((appdata, local, cache))
    } else {
        Ok((
            program.to_path_buf(),
            program.to_path_buf(),
            program.join(".cache"),
        ))
    }
}

fn profile_root(resolver: &impl PathResolver, name: &str) -> Option<PathBuf> {
    super::nonempty_env(resolver, name)
        .filter(|path| path.is_absolute())
        .map(|path| path.join("vosu"))
}

fn user_root(resolver: &impl PathResolver, name: &str) -> io::Result<PathBuf> {
    profile_root(resolver, name).ok_or_else(|| {
        io::Error::other(format!(
            "{name} is required as an absolute path for vosu user storage"
        ))
    })
}

/// Unlike the DOS readonly attribute, actual creation checks the directory ACL.
/// The probe is removed on drop; root selection never creates a directory.
pub fn windows_directory_writable(directory: &Path) -> bool {
    tempfile::Builder::new()
        .prefix(".vosu-write-probe-")
        .tempfile_in(directory)
        .is_ok()
}

/// Check Windows' normal, personal and organization OneDrive environment roots.
pub fn windows_onedrive_contains(
    directory: &Path,
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> bool {
    ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"]
        .into_iter()
        .filter_map(|name| lookup(name))
        .any(|root| super::windows_path_is_in(directory.as_os_str(), &root))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{BuildChannel, Paths};
    use std::ffi::OsString;

    struct Fixture {
        appdata: PathBuf,
        localappdata: PathBuf,
        program: PathBuf,
        onedrive: Option<PathBuf>,
    }

    impl Fixture {
        fn new(root: &Path, program: &str) -> Self {
            let fixture = Self {
                appdata: root.join("Roaming"),
                localappdata: root.join("Local"),
                program: root.join(program),
                onedrive: None,
            };
            fs::create_dir_all(&fixture.program).unwrap();
            fixture
        }
    }

    impl PathResolver for Fixture {
        fn current_exe(&self) -> io::Result<PathBuf> {
            Ok(self.program.join("vosu.exe"))
        }
        fn launch_dir(&self) -> io::Result<PathBuf> {
            Ok(self.program.clone())
        }
        fn env_var(&self, name: &str) -> Option<OsString> {
            match name {
                "APPDATA" => Some(self.appdata.as_os_str().into()),
                "LOCALAPPDATA" => Some(self.localappdata.as_os_str().into()),
                "OneDriveCommercial" => self.onedrive.as_ref().map(|path| path.as_os_str().into()),
                _ => None,
            }
        }
    }

    #[test]
    fn windows_storage_writable_zip_stays_portable() {
        let dir = tempfile::tempdir().unwrap();
        let input = Fixture::new(dir.path(), "portable");
        let paths = Paths::resolve(&input, BuildChannel::Release).unwrap();
        assert_eq!(paths.config(), input.program);
        assert_eq!(paths.data(), input.program);
        assert_eq!(paths.cache(), input.program.join(".cache"));
        assert_eq!(fs::read_dir(&input.program).unwrap().count(), 0);
    }

    #[test]
    fn windows_storage_readonly_falls_back_without_moving_existing_state() {
        let dir = tempfile::tempdir().unwrap();
        let input = Fixture::new(dir.path(), "readonly");
        let select =
            || select_with(&input, &input.program, BuildChannel::Release, |_| false).unwrap();
        let fallback = select();
        assert_eq!(fallback, WindowsStorage::ReadOnlyFallback);
        assert_eq!(
            roots(&input, &input.program, fallback).unwrap(),
            (
                input.appdata.join("vosu"),
                input.localappdata.join("vosu"),
                input.localappdata.join("vosu/cache"),
            )
        );

        fs::write(input.program.join("vosu.toml"), b"# retained").unwrap();
        let portable = select();
        assert_eq!(portable, WindowsStorage::PortableReadOnly);
        assert_eq!(
            roots(&input, &input.program, portable).unwrap().0,
            input.program
        );
        assert_eq!(
            fs::read(input.program.join("vosu.toml")).unwrap(),
            b"# retained"
        );
    }

    #[test]
    fn windows_storage_onedrive_falls_back_unless_portable_data_exists() {
        let dir = tempfile::tempdir().unwrap();
        let mut input = Fixture::new(dir.path(), "ONEDRIVE/ves");
        input.onedrive = Some(dir.path().join("OneDrive"));
        let channel = BuildChannel::Prerelease;
        let paths = Paths::resolve(&input, channel).unwrap();
        assert_eq!(paths.windows_storage(), WindowsStorage::OneDriveFallback);
        assert_eq!(paths.config(), input.appdata.join("vosu/prerelease"));
        assert_eq!(paths.data(), input.localappdata.join("vosu/prerelease"));
        assert_eq!(
            paths.cache(),
            input.localappdata.join("vosu/cache/prerelease")
        );
        paths.initialize().unwrap();
        assert_eq!(fs::read_dir(&input.program).unwrap().count(), 0);

        fs::create_dir(input.program.join("static")).unwrap();
        let paths = Paths::resolve(&input, channel).unwrap();
        assert_eq!(paths.windows_storage(), WindowsStorage::PortableOneDrive);
        assert_eq!(paths.data(), input.program.join("prerelease"));
        assert!(input.program.join("static").is_dir());
    }

    #[test]
    fn windows_storage_installer_uses_profile_but_executable_remains_writable() {
        let dir = tempfile::tempdir().unwrap();
        let input = Fixture::new(dir.path(), "Local/Programs/vosu");
        fs::write(input.program.join("vosu-installed"), "").unwrap();
        fs::create_dir(input.program.join(".cache")).unwrap();
        fs::create_dir(input.program.join("logs")).unwrap();
        fs::create_dir(input.program.join("settings")).unwrap();
        let paths = Paths::resolve(&input, BuildChannel::Release).unwrap();
        assert_eq!(paths.windows_storage(), WindowsStorage::Installed);
        assert_eq!(paths.config(), input.appdata.join("vosu"));
        assert_eq!(paths.data(), input.localappdata.join("vosu"));
        assert_eq!(paths.program(), input.program);
        assert!(windows_directory_writable(paths.program()));
    }

    #[test]
    fn windows_storage_installer_preserves_real_portable_config() {
        let dir = tempfile::tempdir().unwrap();
        let input = Fixture::new(dir.path(), "Local/Programs/vosu");
        fs::write(input.program.join("vosu-installed"), "").unwrap();
        fs::write(input.program.join("vosu.toml"), "# existing").unwrap();
        let paths = Paths::resolve(&input, BuildChannel::Release).unwrap();
        assert_eq!(paths.config(), input.program);
        assert_eq!(paths.data(), input.program);
    }

    #[test]
    fn windows_storage_profile_follows_a_moved_executable_in_the_same_channel() {
        let dir = tempfile::tempdir().unwrap();
        let mut input = Fixture::new(dir.path(), "OneDrive/vosu");
        input.onedrive = Some(dir.path().join("OneDrive"));
        let channel = BuildChannel::Prerelease;
        let fallback = Paths::resolve(&input, channel).unwrap();
        fallback.initialize().unwrap();
        fs::write(fallback.config().join("vosu.toml"), "# profile").unwrap();
        input.program = dir.path().join("writable");
        fs::create_dir(&input.program).unwrap();
        fs::create_dir(input.program.join(".cache")).unwrap();

        let paths = Paths::resolve(&input, channel).unwrap();
        assert_eq!(paths.windows_storage(), WindowsStorage::Profile);
        assert_eq!(paths.config(), fallback.config());
        assert_eq!(paths.data(), fallback.data());
        assert_eq!(paths.cache(), fallback.cache());

        let stable = Paths::resolve(&input, BuildChannel::Release).unwrap();
        assert_eq!(stable.config(), input.program);
        fs::create_dir(input.program.join("static")).unwrap();
        let portable = Paths::resolve(&input, channel).unwrap();
        assert_eq!(portable.config(), input.program.join("prerelease"));
    }
}

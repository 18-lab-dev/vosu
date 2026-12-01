use super::PathResolver;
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
    OneDriveFallback,
    ReadOnlyFallback,
}

impl WindowsStorage {
    fn uses_user_roots(self) -> bool {
        matches!(
            self,
            Self::Installed | Self::OneDriveFallback | Self::ReadOnlyFallback
        )
    }
}

pub(super) fn select(resolver: &impl PathResolver, program: &Path) -> io::Result<WindowsStorage> {
    select_with(resolver, program, windows_directory_writable)
}

fn select_with(
    resolver: &impl PathResolver,
    program: &Path,
    writable: impl FnOnce(&Path) -> bool,
) -> io::Result<WindowsStorage> {
    let onedrive = windows_onedrive_contains(program, |name| resolver.env_var(name));
    let writable = onedrive || !program.try_exists()? || writable(program);
    let storage = if onedrive || !writable {
        match (onedrive, has_portable_state(program)?) {
            (true, true) => WindowsStorage::PortableOneDrive,
            (true, false) => WindowsStorage::OneDriveFallback,
            (false, true) => WindowsStorage::PortableReadOnly,
            (false, false) => WindowsStorage::ReadOnlyFallback,
        }
    } else if present(&program.join("vosu-installed"))? && !has_portable_state(program)? {
        WindowsStorage::Installed
    } else {
        WindowsStorage::Portable
    };
    Ok(storage)
}

fn present(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn has_portable_state(program: &Path) -> io::Result<bool> {
    // Retain the entire portable layout even if only one channel has state.
    for name in [
        "vosu.toml",
        "vosu.env",
        "tosu.env",
        "api-keys.toml",
        "catalog-source-settings.json",
        "static",
        "tools",
        "plugins",
        "local-plugins",
        "settings",
        "logs",
        ".cache",
        "catalog",
        "prerelease",
    ] {
        if present(&program.join(name))? {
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
        let appdata = user_dir(resolver, "APPDATA")?.join("vosu");
        let local = user_dir(resolver, "LOCALAPPDATA")?.join("vosu");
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

fn user_dir(resolver: &impl PathResolver, name: &str) -> io::Result<PathBuf> {
    super::nonempty_env(resolver, name)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| {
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
        let select = || select_with(&input, &input.program, |_| false).unwrap();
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
        let paths = Paths::resolve(&input, BuildChannel::Release).unwrap();
        assert_eq!(paths.windows_storage(), WindowsStorage::Installed);
        assert_eq!(paths.config(), input.appdata.join("vosu"));
        assert_eq!(paths.data(), input.localappdata.join("vosu"));
        assert_eq!(paths.program(), input.program);
        assert!(windows_directory_writable(paths.program()));
    }
}

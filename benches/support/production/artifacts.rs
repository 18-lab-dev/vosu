//! Benchmark-only executable selection. A bundle never falls back to Cargo's
//! shared target directory, even when an override or manifest entry is missing.

use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use sha2::{Digest, Sha256};

pub enum Helper {
    Host,
    Plugin,
    Target,
}

impl Helper {
    fn key(&self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Plugin => "plugin",
            Self::Target => "target",
        }
    }

    fn variable(&self) -> &'static str {
        match self {
            Self::Host => "VOSU_BENCH_HOST_EXE",
            Self::Plugin => "VOSU_BENCH_PLUGIN_LIBRARY",
            Self::Target => "VOSU_BENCH_TARGET_EXE",
        }
    }

    pub fn resolve(&self, bundle: Option<&Bundle>, fallback: impl FnOnce() -> PathBuf) -> PathBuf {
        let override_path = std::env::var_os(self.variable()).map(PathBuf::from);
        let path = match (bundle, override_path) {
            (Some(bundle), Some(path)) => bundle
                .verify(self, &path)
                .unwrap_or_else(|error| panic!("{}: {error}", self.variable())),
            (Some(_), None) => panic!("{} must be set in bundle mode", self.variable()),
            (None, Some(path)) => {
                assert!(path.is_absolute(), "{} must be absolute", self.variable());
                path
            }
            (None, None) => fallback(),
        };
        assert!(
            path.is_file(),
            "missing benchmark helper {}",
            path.display()
        );
        path
    }
}

#[derive(Deserialize)]
struct Manifest {
    helpers: Helpers,
}

#[derive(Deserialize)]
struct Helpers {
    host: Option<Entry>,
    plugin: Option<Entry>,
    target: Option<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    path: PathBuf,
    sha256: String,
}

pub struct Bundle {
    root: PathBuf,
    manifest: Manifest,
}

impl Bundle {
    pub fn from_env() -> Option<Self> {
        let path = PathBuf::from(std::env::var_os("VOSU_BENCH_BUNDLE_MANIFEST")?);
        assert!(
            path.is_absolute(),
            "VOSU_BENCH_BUNDLE_MANIFEST must be absolute"
        );
        let root = path.parent().unwrap().canonicalize().expect("bundle root");
        let path = path.canonicalize().expect("bundle manifest path");
        assert_eq!(
            path.parent(),
            Some(root.as_path()),
            "manifest must be at the bundle root"
        );
        let file = std::fs::File::open(&path).expect("open bundle manifest");
        let manifest = serde_json::from_reader(std::io::BufReader::new(file))
            .expect("parse bundle manifest helpers");
        Some(Self { root, manifest })
    }

    fn verify(&self, helper: &Helper, path: &Path) -> Result<PathBuf, String> {
        let helpers = &self.manifest.helpers;
        let entry = match helper {
            Helper::Host => &helpers.host,
            Helper::Plugin => &helpers.plugin,
            Helper::Target => &helpers.target,
        }
        .as_ref()
        .ok_or_else(|| format!("missing manifest entry {}", helper.key()))?;
        if !path.is_absolute() {
            return Err("bundle override must be absolute".into());
        }
        if entry.path.as_os_str().is_empty()
            || !entry
                .path
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err(format!(
                "manifest entry must be bundle-relative: {}",
                entry.path.display()
            ));
        }
        let resolved = path
            .canonicalize()
            .map_err(|error| format!("{}: {error}", path.display()))?;
        if resolved.strip_prefix(&self.root).ok() != Some(entry.path.as_path()) {
            return Err(format!(
                "{} is not bundle manifest entry {}",
                resolved.display(),
                entry.path.display()
            ));
        }
        if !resolved.is_file() {
            return Err(format!("{} is not a regular file", resolved.display()));
        }
        let mut file = std::fs::File::open(&resolved).map_err(|error| error.to_string())?;
        let mut hash = Sha256::new();
        let mut bytes = [0; 8192];
        loop {
            let read = file.read(&mut bytes).map_err(|error| error.to_string())?;
            if read == 0 {
                break;
            }
            hash.update(&bytes[..read]);
        }
        let actual: String = hash
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if actual != entry.sha256 {
            return Err(format!(
                "SHA-256 mismatch for {}: found {actual}, expected {}",
                resolved.display(),
                entry.sha256
            ));
        }
        Ok(resolved)
    }
}

/// Cargo does not build examples as part of `cargo bench`.
pub fn example(name: &str) -> PathBuf {
    let exe = std::env::current_exe().expect("locate this bench executable");
    let profile = exe
        .parent()
        .and_then(Path::parent)
        .expect("Cargo profile directory");
    profile.join("examples").join(name)
}

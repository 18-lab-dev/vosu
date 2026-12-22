//! Durable data and saved settings of packages being removed, and of plugins
//! and overlays already removed. The two are separate choices, because
//! settings can hold passwords and API keys. Nothing is deleted unless the
//! user picked it for that exact package; everything here only names what a
//! choice would delete.
use super::RemovalPlan;
use crate::catalog::install::InstalledKind;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// One package whose data, or whose saved settings, the user chose to delete.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DataTarget {
    pub kind: InstalledKind,
    pub id: String,
}

/// Everything on disk that one package's two choices delete.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoredData {
    #[serde(flatten)]
    pub target: DataTarget,
    /// Data files and folders; empty when the package only saved settings.
    pub paths: Vec<StoredPath>,
    /// Every file that holds saved settings; a tool can have two.
    pub settings: Vec<StoredSettings>,
    /// Loaded plugin code still uses both, so neither can be deleted yet.
    pub in_use: bool,
}

/// One file with a package's saved settings. Never their names or values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoredSettings {
    pub file: String,
    /// How many values of this package go, when the file also holds other
    /// packages' settings, which stay. `None`: the file goes whole.
    pub values: Option<usize>,
}

/// The user's choices for one removed plugin or overlay.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeftoverRemoval {
    pub kind: InstalledKind,
    pub id: String,
    pub data: bool,
    pub settings: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoredPath {
    pub path: String,
    /// `None` when the size could not be read or the tree is too large to
    /// measure while the user waits.
    pub bytes: Option<u64>,
}
impl StoredPath {
    /// Blocking. `None` when nothing exists at `path`.
    pub fn read(path: &Path) -> Option<Self> {
        Some(Self {
            bytes: measure(path),
            ..Self::unmeasured(path)?
        })
    }
    /// The same without walking the tree for its size.
    pub fn unmeasured(path: &Path) -> Option<Self> {
        std::fs::symlink_metadata(path).ok()?;
        Some(Self {
            path: path.display().to_string(),
            bytes: None,
        })
    }
}

/// The removal closure plus the stored data of each package in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemovalPreview {
    #[serde(flatten)]
    pub plan: RemovalPlan,
    pub data: Vec<StoredData>,
}

const MAX_MEASURED_ENTRIES: usize = 100_000;

/// Total file size, links counted as themselves and never followed.
fn measure(root: &Path) -> Option<u64> {
    let mut pending = vec![root.to_path_buf()];
    let mut entries = 0;
    let mut bytes = 0u64;
    while let Some(path) = pending.pop() {
        entries += 1;
        if entries > MAX_MEASURED_ENTRIES {
            return None;
        }
        let metadata = std::fs::symlink_metadata(&path).ok()?;
        if metadata.is_dir() {
            for entry in std::fs::read_dir(&path).ok()? {
                pending.push(entry.ok()?.path());
            }
        } else {
            bytes = bytes.saturating_add(metadata.len());
        }
    }
    Some(bytes)
}

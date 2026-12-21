//! Durable data of packages being removed, and of plugins already removed.
//! Nothing is deleted unless the user picked that exact package; everything
//! here only names what a choice would delete.
use super::RemovalPlan;
use crate::catalog::install::InstalledKind;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// One package whose data the user chose to delete.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DataTarget {
    pub kind: InstalledKind,
    pub id: String,
}

/// Everything on disk that deleting one package's data removes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoredData {
    #[serde(flatten)]
    pub target: DataTarget,
    pub paths: Vec<StoredPath>,
    /// Loaded plugin code still uses it, so it cannot be deleted yet.
    pub in_use: bool,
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
        std::fs::symlink_metadata(path).ok()?;
        Some(Self {
            path: path.display().to_string(),
            bytes: measure(path),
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

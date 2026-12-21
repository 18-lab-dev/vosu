//! Which origin a tool's backend data belongs to, and what vosu asks before
//! another origin gets it (`docs/v2/tool-backends.md` "Who owns the data").
//! Install plans carry the question; the tool registry records the answer.
use serde::{Deserialize, Serialize};

use super::{installed::StoredPath, sources::SourceIdentity};

/// The exact origin a tool's backend data belongs to. A tool without an entry
/// has no known owner, which is another origin than any of these.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BackendOwner {
    Catalog {
        source: SourceIdentity,
    },
    /// Every local package shares this origin. Braces: serde would ignore
    /// unknown members beside the tag of a unit variant.
    Local {},
}

/// What the user decides about data that belongs to another origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataChoice {
    /// Delete the data folder and the backend's settings.
    Delete,
    /// The new origin becomes the owner; nothing is copied or moved.
    HandOver,
}

/// The question itself: whose data it is, who would get it and what it is.
/// It never names a setting or a value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DataQuestion {
    /// `None`: nothing recorded who the data belongs to.
    pub from: Option<BackendOwner>,
    pub to: BackendOwner,
    pub paths: Vec<StoredPath>,
    /// How many backend settings are stored.
    pub settings: usize,
    /// Whether any stored setting is text. The package that declared them may
    /// be gone, so any text may be a password.
    pub secrets: bool,
}
impl DataQuestion {
    /// Whether this is still the question the user answered.
    pub fn asks(&self, from: Option<&BackendOwner>, to: &BackendOwner) -> bool {
        self.from.as_ref() == from && self.to == *to
    }
}

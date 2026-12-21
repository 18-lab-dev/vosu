//! Who owns each tool's backend settings, secrets and data folder
//! (`docs/v2/tool-backends.md` "Who owns the data"): the frozen file format
//! and the one store that reads and writes it.
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

pub use crate::catalog::data_owner::{BackendOwner, DataChoice, DataQuestion};

/// Relative to the tools' configuration folder.
pub const OWNERS_FILE: &str = "backend-owners.json";
const VERSION: u32 = 1;

/// The whole owners file, by tool id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackendOwners(pub BTreeMap<String, BackendOwner>);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnersFile {
    version: u32,
    owners: BTreeMap<String, BackendOwner>,
}

impl BackendOwners {
    /// An unreadable file is an error, never an empty set: that would offer a
    /// tool's data to the next origin that asks.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let file: OwnersFile =
            serde_json::from_slice(bytes).map_err(|error| format!("{OWNERS_FILE}: {error}"))?;
        if file.version != VERSION {
            return Err(format!(
                "{OWNERS_FILE}: unsupported version {}",
                file.version
            ));
        }
        Ok(Self(file.owners))
    }
}

impl Serialize for BackendOwners {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut file = serializer.serialize_struct("OwnersFile", 2)?;
        file.serialize_field("version", &VERSION)?;
        file.serialize_field("owners", &self.0)?;
        file.end()
    }
}

/// The recorded owners. Every change is on disk before it counts, so a crash
/// leaves either the old or the new owner, never neither.
pub struct BackendOwnerStore {
    path: PathBuf,
    owners: Mutex<Result<BackendOwners, String>>,
}

impl BackendOwnerStore {
    /// Opens [`OWNERS_FILE`] in `tools_config`, the tools' configuration
    /// folder. An unreadable file refuses every answer and is never replaced.
    pub fn open(tools_config: &Path) -> Self {
        let path = tools_config.join(OWNERS_FILE);
        let owners = match std::fs::read(&path) {
            Ok(bytes) => BackendOwners::parse(&bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BackendOwners::default()),
            Err(error) => Err(format!("{OWNERS_FILE}: {error}")),
        };
        if let Err(error) = &owners {
            tracing::warn!(%error, "tool backends stay stopped");
        }
        Self {
            path,
            owners: Mutex::new(owners),
        }
    }

    pub fn owner(&self, tool: &str) -> Result<Option<BackendOwner>, String> {
        let owners = self.owners.lock();
        let owners = owners.as_ref().map_err(Clone::clone)?;
        Ok(owners.0.get(tool).cloned())
    }

    /// Records `owner`, or with `None` forgets the tool. Call it before the
    /// first data folder or setting of a new owner exists, and forget an owner
    /// only when nothing of its is left.
    pub fn set(&self, tool: &str, owner: Option<BackendOwner>) -> Result<(), String> {
        let mut owners = self.owners.lock();
        let mut next = owners.as_ref().map_err(Clone::clone)?.clone();
        if next.0.get(tool) == owner.as_ref() {
            return Ok(());
        }
        match owner {
            Some(owner) => next.0.insert(tool.to_owned(), owner),
            None => next.0.remove(tool),
        };
        super::atomic_json(&self.path, &next).map_err(|error| format!("{OWNERS_FILE}: {error}"))?;
        *owners = Ok(next);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::sources::SourceIdentity;
    use serde_json::json;

    #[test]
    fn an_owner_outlives_the_store_and_an_unreadable_file_answers_nothing() {
        let config = tempfile::tempdir().unwrap();
        let store = BackendOwnerStore::open(config.path());
        assert_eq!(store.owner("meter"), Ok(None));
        store.set("meter", Some(BackendOwner::Local {})).unwrap();
        let reopened = BackendOwnerStore::open(config.path());
        assert_eq!(reopened.owner("meter"), Ok(Some(BackendOwner::Local {})));
        reopened.set("meter", None).unwrap();
        let file = config.path().join(OWNERS_FILE);
        assert_eq!(
            BackendOwnerStore::open(config.path()).owner("meter"),
            Ok(None)
        );

        std::fs::write(&file, "{broken").unwrap();
        let broken = BackendOwnerStore::open(config.path());
        assert!(broken.owner("meter").is_err());
        assert!(broken.set("meter", Some(BackendOwner::Local {})).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"{broken");
    }

    #[test]
    fn the_owners_file_is_frozen_and_strict() {
        let source = |text| SourceIdentity::parse(text).unwrap().identity;
        let owners = BackendOwners(
            [
                (
                    "downloader-v2".to_owned(),
                    BackendOwner::Catalog {
                        source: source("18-lab-dev/vosu-tools"),
                    },
                ),
                ("meter".to_owned(), BackendOwner::Local {}),
            ]
            .into(),
        );
        let wire = json!({"version":1,"owners":{
            "downloader-v2":{"kind":"catalog","source":"18-lab-dev/vosu-tools"},
            "meter":{"kind":"local"}}});
        assert_eq!(serde_json::to_value(&owners).unwrap(), wire);
        assert_eq!(
            BackendOwners::parse(wire.to_string().as_bytes()),
            Ok(owners)
        );
        for (pointer, value) in [
            ("/version", json!(2)),
            ("/owners/meter/kind", json!("trusted")),
            ("/owners/meter/source", json!("acme/tools")),
            ("/extra", json!(true)),
        ] {
            let mut bad = wire.clone();
            let (parent, key) = pointer.rsplit_once('/').unwrap();
            bad.pointer_mut(parent).unwrap()[key] = value;
            assert!(
                BackendOwners::parse(bad.to_string().as_bytes()).is_err(),
                "{pointer}"
            );
        }
        assert!(BackendOwners::parse(b"").is_err());
    }
}

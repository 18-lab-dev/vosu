//! Who owns each tool's backend settings, secrets and data folder
//! (`docs/v2/tool-backends.md` "Who owns the data"). Only the frozen file
//! format lives here; nothing records or checks an owner yet.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::catalog::sources::SourceIdentity;

/// Relative to the tools' configuration folder.
pub const OWNERS_FILE: &str = "backend-owners.json";
const VERSION: u32 = 1;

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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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

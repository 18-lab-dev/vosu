//! Entries written for a newer vosu (catalog-v2 "Entries for a newer host").
//!
//! A later vosu may add catalog fields this one does not know. Of an entry
//! whose `host` needs a newer vosu, only the four identity fields are read;
//! everything else in the catalog still passes the unchanged strict SDK
//! validation. Such an entry is only ever listed: it is no candidate,
//! registration, `replaces` claim or game offer, so nothing unchecked in it
//! can be used.
use super::SourceIdentity;
use crate::catalog::install::InstalledKind;
use semver::{Comparator, Op, Version, VersionReq};
use serde::Serialize;
use serde_json::{Value, json};
use vosu_plugin_api::{
    catalog::{Catalog, CatalogEntry},
    manifest::{PackageKind, Registration, ValidationError},
};

/// All this host knows about an entry that needs a newer vosu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewerHostEntry {
    pub kind: InstalledKind,
    pub id: String,
    pub name: String,
    pub version: String,
    pub host: String,
}

/// `Catalog::parse` over every entry this host can judge, plus the entries
/// that need a newer host.
pub(super) fn parse_catalog(
    text: &str,
    source: &SourceIdentity,
    application: &Version,
) -> Result<(Catalog, Vec<NewerHostEntry>), ValidationError> {
    // A document that is not JSON has no entries; `Catalog::parse` rejects it.
    let mut document: Value = serde_json::from_str(text).unwrap_or_default();
    let mut reduced = false;
    for array in ["plugins", "tools", "overlays"] {
        let entries = document.get_mut(array).and_then(Value::as_array_mut);
        for entry in entries.into_iter().flatten() {
            if needs_newer_host(entry, application) {
                *entry = identity_only(entry, array == "plugins");
                reduced = true;
            }
        }
    }
    if !reduced {
        return Ok((Catalog::parse(text)?, Vec::new()));
    }
    // The reduced entries keep their places, so ids stay unique, other
    // entries cannot claim them, and error pointers fit the fetched text.
    let mut catalog = Catalog::parse(&document.to_string())?;
    let mut newer = Vec::new();
    for (kind, entries) in [
        (PackageKind::Plugin, &mut catalog.plugins),
        (PackageKind::Tool, &mut catalog.tools),
        (PackageKind::Overlay, &mut catalog.overlays),
    ] {
        for entry in entries.extract_if(.., |entry| host_is_newer(&entry.host, application)) {
            if !crate::plugin::owns_valid_namespace(&Registration {
                kind,
                id: &entry.id,
                source: source.as_str(),
                official: source.is_official(),
                builtin: false,
                replaces: &[],
            }) {
                return Err(ValidationError::new("catalog.newer-host-id", ""));
            }
            let CatalogEntry {
                id,
                name,
                version,
                host,
                ..
            } = entry;
            newer.push(NewerHostEntry {
                kind: InstalledKind::from(kind),
                id,
                name,
                version,
                host,
            });
        }
    }
    Ok((catalog, newer))
}

fn needs_newer_host(entry: &Value, application: &Version) -> bool {
    entry
        .get("host")
        .and_then(Value::as_str)
        .is_some_and(|host| host_is_newer(host, application))
}

/// The entry's own identity fields, with the smallest valid rest. None of the
/// filler leaves `parse_catalog`.
fn identity_only(entry: &Value, plugin: bool) -> Value {
    let package =
        json!({"url": "https://newer-host.invalid/", "sha256": "0".repeat(64), "size": 1});
    let mut reduced = if plugin {
        json!({"runtime": "process", "packages": {"x86_64-unknown-linux-gnu": package}})
    } else {
        json!({"packages": {"any": package}})
    };
    for key in ["id", "name", "version", "host"] {
        if let Some(value) = entry.get(key) {
            reduced[key] = value.clone();
        }
    }
    reduced
}

/// Whether `range` excludes `application` because it starts above it. A range
/// this version is too new for is not one, nor is a malformed range.
fn host_is_newer(range: &str, application: &Version) -> bool {
    VersionReq::parse(range).is_ok_and(|range| {
        !range.matches(application) && range.comparators.iter().any(|c| is_below(application, c))
    })
}

/// Semver precedence against the lowest version `comparator` accepts.
/// `VersionReq::matches` cannot tell: it also refuses prereleases that are
/// above the bound.
fn is_below(application: &Version, comparator: &Comparator) -> bool {
    let floor = Version {
        pre: comparator.pre.clone(),
        ..Version::new(
            comparator.major,
            comparator.minor.unwrap_or(0),
            comparator.patch.unwrap_or(0),
        )
    };
    match (comparator.op, comparator.minor, comparator.patch) {
        (Op::Less | Op::LessEq, ..) => false,
        // `>2` starts at 3.0.0 and `>2.1` at 2.2.0.
        (Op::Greater, None, _) => application.major <= comparator.major,
        (Op::Greater, Some(minor), None) => {
            (application.major, application.minor) <= (comparator.major, minor)
        }
        (Op::Greater, ..) => application.cmp_precedence(&floor).is_le(),
        _ => application.cmp_precedence(&floor).is_lt(),
    }
}

#[cfg(test)]
#[path = "newer_host_tests.rs"]
mod tests;

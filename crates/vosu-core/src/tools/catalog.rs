//! Catalog v2 uses committed installed provenance for tool trust. Saved
//! source and official flags remain only for the 1.x migration.
use super::*;
use crate::catalog::{install::InstalledRecord, sources::SourceIdentity};

const OFFICIAL_SOURCE: &str = "18-lab-dev/vosu-tools";
const VOSULAY_SOURCE: &str = "18-lab-dev/vosulay";

/// Historical default identities are migration inputs only, never trust aliases.
pub(super) fn migrated_source(source: &str) -> Option<&'static str> {
    match source {
        "shiruviaa/vosu-tools" => Some(OFFICIAL_SOURCE),
        "shiruviaa/vosulay" => Some(VOSULAY_SOURCE),
        _ => None,
    }
}

/// The catalog source that vouches for a discovered package. A package without
/// one is local, whatever record exists beside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CatalogOrigin {
    pub source: SourceIdentity,
    pub fixture: bool,
}

pub(super) fn catalog_origin(record: &InstalledRecord) -> Option<CatalogOrigin> {
    (!record.local_build).then(|| CatalogOrigin {
        source: record.source.clone(),
        fixture: record.fixture,
    })
}

/// The installed record is evidence; only the current exact source can
/// activate fixture authority. Do not store the result in tool preferences.
/// It says nothing about a local build that replaced the recorded files.
pub(super) fn installed_source(record: &InstalledRecord) -> (&'static str, bool) {
    if record.local_build {
        ("user", false)
    } else if !record.matches_fixture_source() {
        ("user", record.fixture)
    } else if record.source.is_official() {
        (
            if record.fixture {
                "official-fixture"
            } else {
                "official"
            },
            false,
        )
    } else {
        ("user", false)
    }
}

/// Whether the record installed the tool from an official source, also after a
/// local build replaced it.
pub(super) fn official_record(record: &InstalledRecord) -> bool {
    record.matches_fixture_source() && record.source.is_official()
}

/// Whether `identity` is currently marked `trusted: true` in the catalog's
/// source settings store (`catalog-source-settings.json`).
pub fn is_source_trusted(
    sources: &crate::catalog::sources::SourceStore,
    identity: &SourceIdentity,
) -> bool {
    sources.snapshot().is_ok_and(|(_, records)| {
        records
            .iter()
            .any(|record| record.identity == *identity && record.trusted)
    })
}

pub(super) fn record_source(state: &mut Saved, source: &str) {
    if state.catalog_source.as_deref() != Some(source) {
        state.trusted = false;
    }
    state.official =
        SourceIdentity::parse(source).is_ok_and(|parsed| parsed.identity.is_allowlisted());
    state.trusted |= state.official;
    state.catalog_source = Some(source.into());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_official_source_identities_grant_automatic_trust() {
        let mut state = Saved::default();
        for source in crate::catalog::sources::OFFICIAL_SOURCES {
            record_source(&mut state, source);
            assert!(state.official && state.trusted);
            // Removing and re-adding the identical source does not change identity.
            state = Saved::default();
            record_source(&mut state, source);
            assert!(state.official && state.trusted);
        }
        for source in [
            "another/tools",
            "18-lab-dev/vosu-tools@v1.0.0",
            "https://github.com/18-lab-dev/vosu-tools/releases/latest/download/catalog.json",
            "18-lab-dev/vosu-overlays@v0.4.0",
            "https://github.com/18-lab-dev/vosu-overlays/releases/latest/download/catalog.json",
            "shiruviaa/vosu-overlays",
            "18-lab-dev/vosulay@v1.5.0",
            "https://github.com/18-lab-dev/vosulay/releases/latest/download/catalog.json",
            "18-Lab-Dev/vosulay",
            // Historical identities are migration inputs, not live trust aliases.
            "shiruviaa/vosu-tools",
            "shiruviaa/vosulay",
        ] {
            record_source(&mut state, source);
            assert!(!state.official && !state.trusted, "{source}");
            state.trusted = true;
            record_source(&mut state, source);
            assert!(
                state.trusted,
                "an approved same-source update preserves approval"
            );
        }
    }
}

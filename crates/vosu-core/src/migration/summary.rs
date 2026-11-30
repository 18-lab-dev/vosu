//! Read-only 1.x -> 2.0 migration summary for the dashboard and atomic
//! dismissal marker persistence.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::MigrationError;
use super::journal::{IntentStatus, MigrationJournal, atomic_publish_bytes, load_journal};

/// Dismissal marker filename written in the config root when the user dismisses
/// the migration banner on the dashboard.
pub const DISMISSED_MARKER_FILENAME: &str = "migration-v2-dismissed";

/// Compact summary of 1.x -> 2.0 migration outcomes surfaced on
/// `DashboardStatus.migration_summary`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationSummary {
    pub disabled_legacy_tools: Vec<String>,
    pub pending_replacements: Vec<String>,
    pub migrated_sources: usize,
}

impl MigrationSummary {
    /// Summarizes a parsed migration journal. Returns `None` when the journal
    /// recorded no user-visible migration actions.
    pub fn from_journal(journal: &MigrationJournal) -> Option<Self> {
        let disabled_legacy_tools = journal
            .user_tools
            .receipt()
            .map(|receipt| receipt.disabled_user_tools.clone())
            .unwrap_or_default();
        let pending_replacements: Vec<String> = journal
            .pending_intents
            .iter()
            .filter(|intent| !matches!(intent.status, IntentStatus::Completed))
            .map(|intent| intent.legacy_id.clone())
            .collect();
        let migrated_sources = journal
            .catalog_sources
            .receipt()
            .filter(|receipt| receipt.migrated)
            .map_or(0, |receipt| receipt.source_count);
        if disabled_legacy_tools.is_empty()
            && pending_replacements.is_empty()
            && migrated_sources == 0
        {
            None
        } else {
            Some(Self {
                disabled_legacy_tools,
                pending_replacements,
                migrated_sources,
            })
        }
    }
}

/// Returns `<config_root>/migration-v2-dismissed`.
pub fn dismissed_marker_path(config_root: &Path) -> PathBuf {
    config_root.join(DISMISSED_MARKER_FILENAME)
}

/// Loads `migration-v2-journal.json` read-only and builds a
/// [`MigrationSummary`] if a journal exists, has actionable items, and has not
/// been dismissed via `migration-v2-dismissed`.
pub fn load_migration_summary(config_root: &Path) -> Option<MigrationSummary> {
    let marker = dismissed_marker_path(config_root);
    match vosu_sys::platform::read_published(&marker) {
        Ok(_) => return None,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    let journal = load_journal(config_root).ok()??;
    MigrationSummary::from_journal(&journal)
}

/// Atomically writes `<config_root>/migration-v2-dismissed` so the migration
/// summary is no longer emitted on future startups.
pub fn dismiss_migration_summary(config_root: &Path) -> Result<(), MigrationError> {
    let marker = dismissed_marker_path(config_root);
    atomic_publish_bytes(&marker, b"dismissed\n", DISMISSED_MARKER_FILENAME)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use crate::migration::journal::{
        CatalogSourcesReceipt, CoreConfigSnapshot, IntentKind, MigrationSnapshot, PendingIntent,
        StepState, UserToolsReceipt, save_journal,
    };

    fn empty_journal() -> MigrationJournal {
        MigrationJournal::new(
            MigrationSnapshot {
                fingerprints: BTreeMap::new(),
                osu_overrides: serde_json::Map::new(),
                overlay_host_overrides: serde_json::Map::new(),
                core_config: CoreConfigSnapshot {
                    canonical_toml: None,
                    stripped_keys: Vec::new(),
                    legacy_env_files: Vec::new(),
                },
                catalog_sources: None,
                user_tools_to_disable: Vec::new(),
                discovered_official_tools: Vec::new(),
                discovered_official_overlays: Vec::new(),
            },
            Vec::new(),
        )
    }

    #[test]
    fn absent_or_empty_journal_produces_no_summary() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(load_migration_summary(root.path()), None);

        let mut journal = empty_journal();
        save_journal(root.path(), &mut journal).unwrap();
        assert_eq!(load_migration_summary(root.path()), None);
    }

    #[test]
    fn summarizes_disabled_tools_pending_replacements_and_sources_until_dismissed() {
        let root = tempfile::tempdir().unwrap();
        let mut journal = empty_journal();
        journal.user_tools = StepState::Completed(UserToolsReceipt {
            disabled_user_tools: vec!["custom-tool".into()],
        });
        journal.catalog_sources = StepState::Completed(CatalogSourcesReceipt {
            migrated: true,
            source_count: 2,
            trusted_official_count: 1,
        });
        journal.pending_intents = vec![
            PendingIntent {
                intent_id: "i1".into(),
                kind: IntentKind::OfficialToolReplacement,
                legacy_id: "legacy-official-tool".into(),
                official_source: "https://example.invalid/official.json".into(),
                resolved_target_id: None,
                af2_transfer: None,
                status: IntentStatus::Pending,
            },
            PendingIntent {
                intent_id: "i2".into(),
                kind: IntentKind::OfficialOverlayReplacement,
                legacy_id: "already-done".into(),
                official_source: "https://example.invalid/official.json".into(),
                resolved_target_id: Some("done".into()),
                af2_transfer: None,
                status: IntentStatus::Completed,
            },
        ];
        save_journal(root.path(), &mut journal).unwrap();

        let summary = load_migration_summary(root.path()).expect("summary expected");
        assert_eq!(
            summary,
            MigrationSummary {
                disabled_legacy_tools: vec!["custom-tool".into()],
                pending_replacements: vec!["legacy-official-tool".into()],
                migrated_sources: 2,
            }
        );

        dismiss_migration_summary(root.path()).unwrap();
        assert!(dismissed_marker_path(root.path()).is_file());
        assert_eq!(load_migration_summary(root.path()), None);
    }
}

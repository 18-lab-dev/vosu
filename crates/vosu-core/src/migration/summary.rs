//! Read-only 1.x -> 2.0 migration summary for the dashboard and atomic
//! dismissal marker persistence.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::MigrationError;
use super::journal::{
    IntentKind, IntentStatus, MigrationJournal, atomic_publish_bytes, load_journal,
};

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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub intents: Vec<MigrationIntentView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationIntentView {
    pub intent_id: String,
    pub legacy_id: String,
    pub official_source: String,
    pub kind: IntentKind,
    pub status: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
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
        let intents: Vec<_> = journal
            .pending_intents
            .iter()
            .map(|intent| {
                let target_id = match intent.status {
                    IntentStatus::Pending => intent.resolved_target_id.clone(),
                    _ => None,
                };
                let status = if target_id.is_some() {
                    serde_json::json!({"state": "resolved"})
                } else if let IntentStatus::Conflict { candidates } = &intent.status {
                    serde_json::json!({
                        "state": "conflict",
                        "candidates": candidates,
                        "message": "The official catalog has conflicting replacement claims.",
                    })
                } else {
                    serde_json::json!(intent.status)
                };
                MigrationIntentView {
                    intent_id: intent.intent_id.clone(),
                    legacy_id: intent.legacy_id.clone(),
                    official_source: intent.official_source.clone(),
                    kind: intent.kind,
                    status,
                    target_id,
                }
            })
            .collect();
        let migrated_sources = journal
            .catalog_sources
            .receipt()
            .filter(|receipt| receipt.migrated)
            .map_or(0, |receipt| receipt.source_count);
        if disabled_legacy_tools.is_empty() && intents.is_empty() && migrated_sources == 0 {
            None
        } else {
            Some(Self {
                disabled_legacy_tools,
                pending_replacements,
                migrated_sources,
                intents,
            })
        }
    }

    pub(crate) fn without_notices(mut self) -> Option<Self> {
        self.disabled_legacy_tools.clear();
        self.migrated_sources = 0;
        self.intents.retain(|intent| {
            !matches!(
                intent.status["state"].as_str(),
                Some("completed" | "unmanaged")
            )
        });
        self.pending_replacements = self
            .intents
            .iter()
            .map(|row| row.legacy_id.clone())
            .collect();
        (!self.intents.is_empty()).then_some(self)
    }

    pub(crate) fn hide_unverified_targets(mut self) -> Self {
        for intent in &mut self.intents {
            if intent.target_id.take().is_some() {
                intent.status = serde_json::json!({"state": "pending"});
            }
        }
        self
    }
}

/// Returns `<config_root>/migration-v2-dismissed`.
pub fn dismissed_marker_path(config_root: &Path) -> PathBuf {
    config_root.join(DISMISSED_MARKER_FILENAME)
}

/// Load local notices and actionable migration state. Dismissal never hides
/// a still-pending transfer or a problem that needs the user's attention.
pub fn load_migration_summary(config_root: &Path) -> Option<MigrationSummary> {
    let dismissed = match vosu_sys::platform::read_published(&dismissed_marker_path(config_root)) {
        Ok(_) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(_) => true,
    };
    let summary = MigrationSummary::from_journal(&load_journal(config_root).ok()??)?;
    if dismissed {
        summary.without_notices()
    } else {
        Some(summary)
    }
}

/// Atomically dismisses the one-time local conversion notices.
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
            summary.disabled_legacy_tools,
            vec!["custom-tool".to_owned()]
        );
        assert_eq!(summary.pending_replacements, ["legacy-official-tool"]);
        assert_eq!(summary.migrated_sources, 2);
        assert_eq!(summary.intents[0].status["state"], "pending");
        assert_eq!(summary.intents[1].status["state"], "completed");

        dismiss_migration_summary(root.path()).unwrap();
        assert!(dismissed_marker_path(root.path()).is_file());
        let summary = load_migration_summary(root.path()).unwrap();
        assert!(summary.disabled_legacy_tools.is_empty());
        assert_eq!(summary.migrated_sources, 0);
        assert_eq!(summary.intents.len(), 1);
        assert_eq!(summary.intents[0].intent_id, "i1");
    }
}

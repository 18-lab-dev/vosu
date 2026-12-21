//! What the approval gate asks about a committed tool's private backend. The
//! gate decides (`plugin::approval`); this only reports the current record
//! and the current source policy.
use super::*;
use crate::{
    catalog::trust::TrustTier,
    plugin::backend::{BackendDigests, BackendOrigin, RecordedBackend},
};

impl CatalogRuntime {
    pub(super) fn recorded_backend(
        &self,
        tool_id: &str,
    ) -> Result<RecordedBackend, StartupFailure> {
        let record = self
            .installed
            .as_ref()
            .and_then(|store| store.map_record(PackageKind::Tool, tool_id, Clone::clone))
            .ok_or_else(|| approval_failure("approval_changed", "the tool is not installed"))?;
        let policy = self
            .fetch
            .as_ref()
            .and_then(|fetch| fetch.sources().snapshot().ok())
            .filter(|_| record.matches_fixture_source());
        let Some((generation, sources)) = policy else {
            return Err(approval_failure(
                "approvals_unreadable",
                "catalog source policy is unavailable",
            ));
        };
        let policy = CurrentPolicy {
            generation,
            sources: &sources,
        };
        let backend = record.backend.ok_or_else(|| {
            approval_failure("approval_changed", "the installed tool has no backend")
        })?;
        Ok(RecordedBackend {
            trusted: policy.source_tier(&record.source) != TrustTier::User,
            origin: BackendOrigin::Installed {
                source: record.source.as_str().to_owned(),
                fixture: record.fixture,
            },
            digests: BackendDigests {
                backend_sha256: backend.backend_sha256,
                library_sha256: backend.library_sha256,
            },
            approval: backend.approval,
        })
    }
}

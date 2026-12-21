//! Whether a tool's private backend may start (`docs/v2/tool-backends.md`
//! "Every start is checked", "What is approved").
//!
//! The digest is compared with a record even when no approval is needed, so a
//! changed file stops an official backend too. A backend and a plugin never
//! share a record: a plugin's [`ApprovalRecord`] cannot start a backend.
use super::*;
use crate::plugin::backend::BackendPackage;

/// The files on disk are not the ones that were loaded, reviewed or
/// installed. Approving cannot fix that; loading the package again can.
pub const BACKEND_CHANGED: &str = "backend_changed";
/// The backend folder has no digest at all: a link, a special file, a
/// non-portable name, a missing library or an unreadable file.
pub const BACKEND_UNVERIFIED: &str = "backend_unverified";

/// What the user allowed for one loaded backend.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct BackendConsent {
    /// An approval of exactly this backend, or a folder grant that covers it.
    pub approved: bool,
    /// The development folder is trusted, even if it now asks for more.
    pub folder: bool,
}

fn changed(message: &str) -> StartupFailure {
    approval_failure(BACKEND_CHANGED, message)
}

impl ApprovalStore {
    /// The check before every start: digests the backend folder now, then
    /// requires it to be exactly what was loaded and is authorized. Returns
    /// the library digest the child must find.
    pub(super) fn check_backend(
        &self,
        package: &ProcessPackage,
        backend: &BackendPackage,
    ) -> Result<Sha256Digest, StartupFailure> {
        let digests = backend
            .digest_now()
            .map_err(|error| approval_failure(BACKEND_UNVERIFIED, error.to_string()))?;
        // The loaded schemas and settings came from these files as well.
        if digests != backend.digests() {
            return Err(changed("the backend's files changed since it was loaded"));
        }
        self.authorize_backend(package, backend)?;
        Ok(digests.library_sha256)
    }

    /// Whether the backend as it was loaded has every authority it needs. It
    /// reads no backend file, so a status may ask; only [`Self::check`] may
    /// decide a start.
    pub(crate) fn authorize_backend(
        &self,
        package: &ProcessPackage,
        backend: &BackendPackage,
    ) -> Result<(), StartupFailure> {
        let digests = backend.digests();
        let wanted = digests.approval(backend.tool_id(), backend.origin().clone());
        let path = match backend.origin() {
            BackendOrigin::Installed { .. } => {
                let recorded = self.installed_authority()?.backend(backend.tool_id())?;
                if recorded.origin != wanted.origin || recorded.digests != digests {
                    return Err(changed("the backend differs from the installed one"));
                }
                // User namespaces need approval whoever published the backend.
                let needs_approval = !recorded.trusted
                    || (cfg!(target_os = "linux") && backend.linux_user_namespaces());
                return if needs_approval {
                    approved(recorded.approval.as_ref(), &wanted)
                } else {
                    Ok(())
                };
            }
            BackendOrigin::Local { path } => path,
        };
        let records = self.lock();
        let records = records
            .as_ref()
            .map_err(|error| approval_failure("approvals_unreadable", error.clone()))?;
        if let Some(grant) = records
            .folders
            .iter()
            .find(|grant| grant.is_for(&wanted.id, path))
        {
            return if grant.covers(package) {
                Ok(())
            } else {
                Err(approval_failure(
                    "approval_changed",
                    "the trusted folder or the backend's permissions changed; review it again",
                ))
            };
        }
        let record = records
            .backends
            .iter()
            .find(|record| record.id == wanted.id);
        approved(record, &wanted)
    }

    /// What the user allowed for this backend, whether or not its source
    /// needs it. Reads no backend file.
    pub(crate) fn backend_consent(
        &self,
        package: &ProcessPackage,
        backend: &BackendPackage,
    ) -> BackendConsent {
        let wanted = backend
            .digests()
            .approval(backend.tool_id(), backend.origin().clone());
        let BackendOrigin::Local { path } = backend.origin() else {
            let recorded = self
                .installed_authority()
                .and_then(|installed| installed.backend(backend.tool_id()));
            return BackendConsent {
                approved: recorded.is_ok_and(|recorded| recorded.approval == Some(wanted)),
                folder: false,
            };
        };
        let records = self.lock();
        let Ok(records) = records.as_ref() else {
            return BackendConsent::default();
        };
        let grant = records
            .folders
            .iter()
            .find(|grant| grant.is_for(&wanted.id, path));
        BackendConsent {
            approved: grant.map_or_else(
                || records.backends.contains(&wanted),
                |grant| grant.covers(package),
            ),
            folder: grant.is_some(),
        }
    }

    /// Persists the approval of one local backend. It replaces whatever this
    /// tool had, so going back to an older backend asks again.
    pub fn approve_backend(&self, approval: BackendApproval) -> io::Result<()> {
        if !is_local(&approval) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the catalog's installed record holds this backend's approval",
            ));
        }
        self.update(|next| {
            next.remove_backend(&approval.id);
            next.backends.push(approval);
            true
        })
        .map(|_| ())
    }

    /// Removes the approval or folder grant of `tool_id`'s local backend.
    pub fn revoke_backend(&self, tool_id: &str) -> io::Result<bool> {
        let id = vosu_plugin_api::manifest::backend_id(tool_id);
        self.update(|next| next.remove_backend(&id))
    }
}

/// Whether `approvals.json` may hold this record: the catalog's own records
/// hold every other origin.
pub(super) fn is_local(record: &BackendApproval) -> bool {
    matches!(&record.origin, BackendOrigin::Local { path } if path.is_absolute())
}

fn approved(
    record: Option<&BackendApproval>,
    wanted: &BackendApproval,
) -> Result<(), StartupFailure> {
    match record {
        Some(record) if record == wanted => Ok(()),
        Some(_) => Err(approval_failure(
            "approval_changed",
            "another version or source of this backend was approved",
        )),
        None => Err(approval_failure(
            "approval_required",
            "the backend needs approval",
        )),
    }
}

impl Records {
    pub(super) fn remove_backend(&mut self, id: &str) -> bool {
        let before = self.backends.len() + self.folders.len();
        self.backends.retain(|record| record.id != id);
        self.folders.retain(|grant| grant.id != id);
        before != self.backends.len() + self.folders.len()
    }
}

#[cfg(test)]
mod tests;

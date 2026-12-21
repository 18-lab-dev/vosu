//! What a plan shows about a tool's page and its native backend
//! (`docs/v2/tool-backends.md` "Approval").
use crate::catalog::data_owner::DataQuestion;
use serde::Serialize;
use vosu_plugin_api::{catalog::CatalogBackend, manifest::Capability};

/// One declared `requires` or `optional` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Permission {
    pub id: String,
    pub version: String,
    pub optional: bool,
}

/// One difference from the installed version: `before` alone was removed,
/// `after` alone is new, and both changed their version or became optional or
/// required.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PermissionChange {
    pub before: Option<Permission>,
    pub after: Option<Permission>,
}

/// An action the tool's page may call. A later version of the page can call it
/// too, without a new approval of the backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageAction {
    pub name: String,
    pub title: String,
}

/// The native half of a tool with a backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BackendReview {
    /// Whether this is other native code than the installed version's.
    pub changed: bool,
    pub permissions: Vec<Permission>,
    pub page_actions: Vec<PageAction>,
    /// Data another origin left under this tool id. The user decides about it
    /// when confirming the plan.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_owner: Option<DataQuestion>,
}
impl BackendReview {
    pub(super) fn new(backend: &CatalogBackend, changed: bool) -> Self {
        Self {
            changed,
            permissions: permissions(&backend.requires, &backend.optional),
            page_actions: backend
                .actions
                .iter()
                .filter(|action| action.page)
                .map(|action| PageAction {
                    name: action.name.clone(),
                    title: action.title.clone(),
                })
                .collect(),
            data_owner: None,
        }
    }
}

pub(super) fn permissions(requires: &[Capability], optional: &[Capability]) -> Vec<Permission> {
    [(requires, false), (optional, true)]
        .into_iter()
        .flat_map(|(list, optional)| {
            list.iter().map(move |capability| Permission {
                id: capability.id.clone(),
                version: capability.version.clone(),
                optional,
            })
        })
        .collect()
}

/// Added and changed permissions in their new order, then the removed ones.
/// A manifest names each capability at most once.
pub(super) fn changes(before: Vec<Permission>, after: &[Permission]) -> Vec<PermissionChange> {
    let mut before: Vec<_> = before.into_iter().map(Some).collect();
    let mut changes = Vec::new();
    for new in after {
        let old = before
            .iter_mut()
            .find(|old| old.as_ref().is_some_and(|old| old.id == new.id))
            .and_then(Option::take);
        if old.as_ref() != Some(new) {
            changes.push(PermissionChange {
                before: old,
                after: Some(new.clone()),
            });
        }
    }
    changes.extend(before.into_iter().flatten().map(|old| PermissionChange {
        before: Some(old),
        after: None,
    }));
    changes
}

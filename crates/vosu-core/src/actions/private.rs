//! Who may call a tool's private backend (`docs/v2/tool-backends.md`
//! "Identity and privacy"). The host, API v1 and the tool registry all ask here.
use vosu_plugin_api::manifest::BACKEND_NAMESPACE;

use super::{ActionDescriptor, Principal};
use crate::identity::ToolPackageIdentity;

/// Whether `id` lies in the namespace reserved for backends. No plugin can.
pub fn in_private_namespace(id: &str) -> bool {
    id.split('.').next() == Some(BACKEND_NAMESPACE)
}

/// Whether a page opened from exactly `package` may call `action`.
pub fn page_may_call(package: &ToolPackageIdentity, action: &ActionDescriptor) -> bool {
    action
        .backend
        .as_ref()
        .is_some_and(|private| private.page && private.owner.same(package))
}

/// Whether to refuse a call to `id` before looking at anything else about it.
///
/// `registered` is what the registry holds for `id`. An id in the private
/// namespace is refused alike whether or not it is registered, so the caller
/// must ask before it reports an unknown action, a session or an argument.
pub fn refuses_private_call(
    principal: &Principal,
    id: &str,
    registered: Option<&ActionDescriptor>,
) -> bool {
    let Some(action) = registered.filter(|action| action.backend.is_some()) else {
        return in_private_namespace(id);
    };
    let allowed = match principal {
        Principal::Broker => action.cli,
        Principal::Tool(caller) => caller
            .tool_package()
            .is_some_and(|package| page_may_call(package, action)),
        Principal::Plugin(_) => false,
    };
    !allowed
}

//! Exact loaded-action metadata lookup shared with tool authorization.
use std::sync::Arc;

use semver::Version;
use vosu_plugin_api::ActionSessionMode;
use vosu_plugin_api::manifest::action_schema::CompiledActionSchema;

use crate::identity::{PluginInstanceId, ToolPackageIdentity};

#[derive(Clone, Debug)]
pub struct ActionDescriptor {
    /// Full bare action id, never split to infer a provider boundary.
    pub id: String,
    pub version: Version,
    pub provider: PluginInstanceId,
    pub provider_id: String,
    pub title: String,
    pub session: ActionSessionMode,
    pub cli: bool,
    pub args_schema: Arc<CompiledActionSchema>,
    pub result_schema: Arc<CompiledActionSchema>,
    pub args_schema_json: Arc<serde_json::Value>,
    pub result_schema_json: Arc<serde_json::Value>,
    /// Set exactly when the provider is a tool's private backend.
    pub backend: Option<PrivateAction>,
}

/// Who may call a private backend's action, besides the command line.
#[derive(Clone, Debug)]
pub struct PrivateAction {
    pub owner: ToolPackageIdentity,
    /// Whether the owner's page may call it at all.
    pub page: bool,
}

/// Only currently loaded action providers may be returned.
pub trait ActionRegistry: Send + Sync {
    fn get(&self, action: &str) -> Option<Arc<ActionDescriptor>>;

    /// All currently loaded actions, sorted by exact action id.
    fn list(&self) -> Vec<Arc<ActionDescriptor>> {
        Vec::new()
    }
}

/// Live launch/grant check, consulted for every tool invocation.
/// Missing authority is deny-by-default.
pub trait ToolAuthority: Send + Sync {
    fn authorizes(&self, owner: &super::JobOwner, action: &ActionDescriptor) -> bool;
}

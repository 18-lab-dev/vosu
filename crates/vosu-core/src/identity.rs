/// Instance-scoped identity supplied to every plugin host message handler,
/// so one handler implementation can serve every loaded instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PluginInstanceId(pub(crate) u64);

impl PluginInstanceId {
    pub fn new(raw: u64) -> Self {
        Self(raw)
    }
}

/// One discovered tool package. Rediscovering a changed or replaced package
/// makes a new identity, even under the same tool id, so a page and a private
/// backend belong together only when [`Self::same`] says so.
#[derive(Debug, Clone)]
pub struct ToolPackageIdentity(std::sync::Arc<str>);

impl ToolPackageIdentity {
    pub fn new(tool_id: &str) -> Self {
        Self(tool_id.into())
    }

    pub fn tool_id(&self) -> &str {
        &self.0
    }

    /// Identity, never an id comparison.
    pub fn same(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

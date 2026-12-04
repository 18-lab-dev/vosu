//! Dashboard view of a required or optional plugin dependency.

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct PluginDependency {
    /// Absent when no installed plugin provides the requested capability version.
    pub plugin_id: Option<String>,
    pub name: String,
    pub optional: bool,
    pub satisfied: bool,
    pub capabilities: Vec<String>,
}

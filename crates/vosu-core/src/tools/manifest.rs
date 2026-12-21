//! A tool package's `manifest.toml` (`kind = "tool"`), accepted only through
//! the SDK validator. There is no `tool.toml` parser and no fallback: a
//! package with only `tool.toml` is legacy (`needs-2.0-update`, A7.2).
use super::capabilities::Requirement;
use vosu_plugin_api::manifest::{
    OverlayManifest, PackageManifest, PluginManifest, ToolManifest, ValidationError,
};

fn line_col(text: &str, byte_offset: usize) -> (usize, usize) {
    let mut end = byte_offset.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let prefix = &text[..end];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let col = prefix
        .rsplit_once('\n')
        .map_or(prefix, |(_, tail)| tail)
        .chars()
        .count()
        + 1;
    (line, col)
}

/// Formats `PackageManifest::parse` diagnostics with actionable TOML/schema
/// context (`line L, col C` and syntax or missing/unexpected field details)
/// instead of opaque `manifest.shape at `.
pub(crate) fn format_manifest_error(text: &str, error: &ValidationError) -> String {
    if error.rule != "manifest.shape" {
        return error.to_string();
    }
    let (detail, span) = match toml::from_str::<toml::Table>(text) {
        Err(toml_err) => (
            toml_err.message().to_owned(),
            error.source_span.clone().or_else(|| toml_err.span()),
        ),
        Ok(table) => match table.get("kind") {
            None => (
                "missing required field `kind` (expected \"tool\", \"overlay\", or \"plugin\")"
                    .to_owned(),
                error.source_span.clone(),
            ),
            Some(value) => match value.as_str() {
                None => (
                    "field `kind` must be a string".to_owned(),
                    error.source_span.clone(),
                ),
                Some("tool") => match toml::from_str::<ToolManifest>(text) {
                    Err(e) => (
                        e.message().to_owned(),
                        error.source_span.clone().or_else(|| e.span()),
                    ),
                    Ok(_) => (error.to_string(), error.source_span.clone()),
                },
                Some("overlay") => match toml::from_str::<OverlayManifest>(text) {
                    Err(e) => (
                        e.message().to_owned(),
                        error.source_span.clone().or_else(|| e.span()),
                    ),
                    Ok(_) => (error.to_string(), error.source_span.clone()),
                },
                Some("plugin") => match toml::from_str::<PluginManifest>(text) {
                    Err(e) => (
                        e.message().to_owned(),
                        error.source_span.clone().or_else(|| e.span()),
                    ),
                    Ok(_) => (error.to_string(), error.source_span.clone()),
                },
                Some(other) => (
                    format!("unsupported kind `{other}`"),
                    error.source_span.clone(),
                ),
            },
        },
    };
    match span {
        Some(range) => {
            let (line, col) = line_col(text, range.start);
            format!(
                "manifest.toml (line {line}, col {col}): {detail} ({})",
                error.rule
            )
        }
        None => format!("manifest.toml: {detail} ({})", error.rule),
    }
}

#[derive(Clone, Debug)]
pub(super) struct ToolPackage {
    pub tool: ToolManifest,
    pub requires: Vec<Requirement>,
    pub optional: Vec<Requirement>,
    /// What the native backend uses, if there is one.
    pub backend: Option<BackendNeeds>,
    package: PackageManifest,
}

#[derive(Clone, Debug)]
pub(super) struct BackendNeeds {
    pub requires: Vec<Requirement>,
    pub optional: Vec<Requirement>,
}

impl ToolPackage {
    pub fn parse(text: &str, version: &semver::Version) -> Result<Self, String> {
        let package = crate::catalog::install::parse_package(text)
            .map_err(|error| format_manifest_error(text, &error))?;
        if package
            .host_support(version)
            .map_err(|error| error.to_string())?
            != vosu_plugin_api::manifest::HostSupport::Supported
        {
            return Err("manifest.toml host range does not match this daemon".into());
        }
        let PackageManifest::Tool(tool) = &package else {
            return Err("manifest.toml requires kind='tool'".into());
        };
        let requirements = |capabilities: &[vosu_plugin_api::manifest::Capability]| {
            capabilities
                .iter()
                .map(Requirement::from_capability)
                .collect::<Result<Vec<_>, _>>()
        };
        Ok(Self {
            requires: requirements(&tool.shared.requires)?,
            optional: requirements(&tool.shared.optional)?,
            backend: match &tool.backend {
                Some(backend) => Some(BackendNeeds {
                    requires: requirements(&backend.requires)?,
                    optional: requirements(&backend.optional)?,
                }),
                None => None,
            },
            tool: tool.clone(),
            package,
        })
    }

    pub(super) fn registration(&self, source: &str) -> crate::plugin::PackageRegistration {
        crate::plugin::PackageRegistration::new(&self.package, source)
    }

    pub(super) fn validate_context(
        &self,
        snapshot: &crate::plugin::ValidationSnapshot,
        version: &semver::Version,
        source: &str,
    ) -> Result<(), String> {
        match snapshot
            .validate(&self.package, version, source, false)
            .map_err(|error| error.to_string())?
        {
            vosu_plugin_api::manifest::HostSupport::Supported => Ok(()),
            vosu_plugin_api::manifest::HostSupport::Unsupported => {
                Err("manifest.toml host range does not match this daemon".into())
            }
        }
    }
}

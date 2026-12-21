//! A tool's own native backend: the optional `[backend]` section of a
//! `kind = "tool"` manifest (`docs/v2/tool-backends.md`, ADR 0029).
//!
//! A backend is private to its tool. It has no id of its own, provides no
//! capability and can never be named by another package: the `tool.`
//! namespace core derives for it is reserved in every manifest. The host runs
//! it through the unchanged ABI v1 process host, which is what
//! [`ToolManifest::backend_host_manifest`] is for.
use super::{
    ActionDeclaration, ActionSessionMode, Capability, LinuxRuntime, PluginManifest, Runtime,
    Target, ToolManifest, ValidationError, relative, shared::unique, valid_native_target,
    valid_segment,
};
use crate::capability::{CapabilityId, parse_capability};
use crate::limits::VOSU_PLUGIN_ABI_MAJOR;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// First segment of every backend's host identity. No plugin id may start
/// with it and no `requires`/`optional` entry may name anything below it.
pub const BACKEND_NAMESPACE: &str = "tool";

/// The host identity of `tool_id`'s backend: action ids are
/// `tool.<tool id>.<action name>`.
pub fn backend_id(tool_id: &str) -> String {
    format!("{BACKEND_NAMESPACE}.{tool_id}")
}

/// Whether a capability id points into some tool's private backend.
pub(super) fn names_backend(id: &str) -> bool {
    match parse_capability(id) {
        Ok(
            CapabilityId::Field(suffix)
            | CapabilityId::Resource(suffix)
            | CapabilityId::Action(suffix),
        ) => suffix.split('.').next() == Some(BACKEND_NAMESPACE),
        _ => false,
    }
}

/// `[backend]`. Every path below `root` is relative to it. There is no
/// `runtime`: a backend always runs in its own process.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackendManifest {
    /// Directory holding every file the backend uses, and nothing the page does.
    pub root: String,
    pub abi_version: u32,
    #[serde(default)]
    pub concurrent_dispatch: bool,
    pub settings_schema: Option<String>,
    pub targets: BTreeMap<String, Target>,
    pub linux: Option<LinuxRuntime>,
    #[serde(default)]
    pub actions: Vec<BackendAction>,
    /// What the native code may use, never what the page may use.
    #[serde(default)]
    pub requires: Vec<Capability>,
    #[serde(default)]
    pub optional: Vec<Capability>,
}

/// `[[backend.actions]]`: callable by the tool's own page and, with `cli`,
/// from the command line. Private, so it carries no version of its own.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackendAction {
    pub name: String,
    pub title: String,
    pub args_schema: String,
    pub result_schema: String,
    pub session: ActionSessionMode,
    #[serde(default)]
    pub cli: bool,
    /// `false` keeps the action from the page, for command-line-only actions.
    #[serde(default = "page_default")]
    pub page: bool,
}
fn page_default() -> bool {
    true
}

fn fail(rule: &'static str, pointer: impl std::fmt::Display) -> ValidationError {
    ValidationError::new(rule, format!("/backend{pointer}"))
}

/// Whether one path is the other or contains it, on any supported filesystem.
fn overlap(a: &str, b: &str) -> bool {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let inside = |outer: &str, inner: &str| {
        inner
            .strip_prefix(outer)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    inside(&a, &b) || inside(&b, &a)
}

impl BackendManifest {
    pub fn linux_user_namespaces(&self) -> bool {
        self.linux.is_some_and(|linux| linux.user_namespaces)
    }

    /// `page_paths` are the package paths named outside `[backend]`.
    pub(super) fn validate<'a>(
        &self,
        page_paths: impl IntoIterator<Item = &'a str>,
    ) -> Result<(), ValidationError> {
        if !relative(&self.root) {
            return Err(fail("manifest.path", "/root"));
        }
        if page_paths.into_iter().any(|path| overlap(&self.root, path)) {
            return Err(fail("manifest.backend-root", "/root"));
        }
        if self.abi_version != VOSU_PLUGIN_ABI_MAJOR {
            return Err(fail("manifest.abi", "/abi_version"));
        }
        if self
            .settings_schema
            .as_deref()
            .is_some_and(|p| !relative(p))
        {
            return Err(fail("manifest.path", "/settings_schema"));
        }
        if self.targets.is_empty() {
            return Err(fail("manifest.target", "/targets"));
        }
        for (target, value) in &self.targets {
            if !valid_native_target(target) {
                return Err(fail("manifest.target", format!("/targets/{target}")));
            }
            if !relative(&value.library) {
                return Err(fail("manifest.path", format!("/targets/{target}/library")));
            }
        }
        unique(self.actions.iter().map(|a| a.name.as_str()), "/actions")
            .map_err(|e| fail(e.rule, e.pointer))?;
        for (i, action) in self.actions.iter().enumerate() {
            let valid_name = action
                .name
                .split('.')
                .all(|segment| valid_segment(segment, 32, false));
            for (valid, member) in [
                (valid_name, "name"),
                (!action.title.trim().is_empty(), "title"),
                (relative(&action.args_schema), "args_schema"),
                (relative(&action.result_schema), "result_schema"),
            ] {
                if !valid {
                    return Err(fail("manifest.action", format!("/actions/{i}/{member}")));
                }
            }
        }
        super::requirements::validate_lists("plugin", &self.requires, &self.optional)
            .map_err(|e| fail(e.rule, e.pointer))
    }

    /// Canonical bytes whose SHA-256 is the package's `backend_sha256` for
    /// `target`. They cover the backend's declaration and every file below
    /// `root`, and nothing else: a release that changes only the page keeps
    /// the digest, so an approval bound to it survives.
    ///
    /// Layout: the tag line, then the tool id, the target and the declaration
    /// as compact JSON, each preceded by its length; then the file count and,
    /// in byte order of path, each path with its length, size and SHA-256.
    /// Every number is a big-endian `u64`.
    pub fn digest_input(
        &self,
        tool_id: &str,
        target: &str,
        files: &mut [BackendFile<'_>],
    ) -> Result<Vec<u8>, ValidationError> {
        let library = &self
            .targets
            .get(target)
            .ok_or_else(|| fail("manifest.target", format!("/targets/{target}")))?
            .library;
        files.sort_unstable_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
        if files.windows(2).any(|pair| pair[0].path == pair[1].path) {
            return Err(fail("manifest.duplicate", "/root"));
        }
        if !files.iter().any(|file| file.path == library) {
            return Err(fail("manifest.path", format!("/targets/{target}/library")));
        }
        let declaration = serde_json::to_vec(&Declaration::new(self, library))
            .expect("strings and booleans are serializable");
        let mut out = b"vosu-tool-backend-1\n".to_vec();
        let number = |out: &mut Vec<u8>, value: u64| out.extend_from_slice(&value.to_be_bytes());
        for bytes in [tool_id.as_bytes(), target.as_bytes(), &declaration] {
            number(&mut out, bytes.len() as u64);
            out.extend_from_slice(bytes);
        }
        number(&mut out, files.len() as u64);
        for file in files {
            number(&mut out, file.path.len() as u64);
            out.extend_from_slice(file.path.as_bytes());
            number(&mut out, file.size);
            out.extend_from_slice(&file.sha256);
        }
        Ok(out)
    }
}

/// One regular file below the backend root, `/`-separated and relative to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendFile<'a> {
    pub path: &'a str,
    pub size: u64,
    pub sha256: [u8; 32],
}

/// The digest's declaration. Field order is part of the format, and other
/// targets' libraries are left out: they are not in this target's package.
#[derive(Serialize)]
struct Declaration<'a> {
    abi_version: u32,
    concurrent_dispatch: bool,
    settings_schema: Option<&'a str>,
    library: &'a str,
    linux_user_namespaces: bool,
    actions: Vec<DeclaredAction<'a>>,
    requires: Vec<(&'a str, &'a str)>,
    optional: Vec<(&'a str, &'a str)>,
}
#[derive(Serialize)]
struct DeclaredAction<'a> {
    name: &'a str,
    title: &'a str,
    args_schema: &'a str,
    result_schema: &'a str,
    session: &'static str,
    cli: bool,
    page: bool,
}
impl<'a> Declaration<'a> {
    fn new(backend: &'a BackendManifest, library: &'a str) -> Self {
        fn grants(list: &[Capability]) -> Vec<(&str, &str)> {
            list.iter()
                .map(|c| (c.id.as_str(), c.version.as_str()))
                .collect()
        }
        Self {
            abi_version: backend.abi_version,
            concurrent_dispatch: backend.concurrent_dispatch,
            settings_schema: backend.settings_schema.as_deref(),
            library,
            linux_user_namespaces: backend.linux_user_namespaces(),
            actions: backend
                .actions
                .iter()
                .map(|action| DeclaredAction {
                    name: &action.name,
                    title: &action.title,
                    args_schema: &action.args_schema,
                    result_schema: &action.result_schema,
                    session: match action.session {
                        ActionSessionMode::Required => "required",
                        ActionSessionMode::Optional => "optional",
                        ActionSessionMode::None => "none",
                    },
                    cli: action.cli,
                    page: action.page,
                })
                .collect(),
            requires: grants(&backend.requires),
            optional: grants(&backend.optional),
        }
    }
}

impl ToolManifest {
    /// The backend as the ABI v1 process host loads it, with every path
    /// relative to the backend root. This is host plumbing, not a package:
    /// it is never validated as one, registered as a provider or shown.
    pub fn backend_host_manifest(&self) -> Option<PluginManifest> {
        let backend = self.backend.as_ref()?;
        let id = backend_id(&self.shared.id);
        // A private action has no version contract; the ABI still wants one.
        let version = &self.shared.version;
        Some(PluginManifest {
            kind: "plugin".to_owned(),
            manifest_version: self.shared.manifest_version,
            name: self.shared.name.clone(),
            version: version.clone(),
            host: self.shared.host.clone(),
            description: self.shared.description.clone(),
            author: self.shared.author.clone(),
            homepage: self.shared.homepage.clone(),
            icon: None,
            banner: None,
            replaces: Vec::new(),
            abi_version: backend.abi_version,
            concurrent_dispatch: backend.concurrent_dispatch,
            settings_schema: backend.settings_schema.clone(),
            root_slots: Vec::new(),
            covers: Vec::new(),
            targets: backend.targets.clone(),
            matcher: None,
            resource_kinds: Vec::new(),
            actions: backend
                .actions
                .iter()
                .map(|action| ActionDeclaration {
                    name: action.name.clone(),
                    version: version.clone(),
                    title: action.title.clone(),
                    args_schema: action.args_schema.clone(),
                    result_schema: action.result_schema.clone(),
                    session: action.session,
                    cli: action.cli,
                })
                .collect(),
            provides: backend
                .actions
                .iter()
                .map(|action| Capability {
                    id: format!("action:{id}.{}", action.name),
                    version: version.clone(),
                    schema: None,
                })
                .collect(),
            requires: backend.requires.clone(),
            optional: backend.optional.clone(),
            runtime: Runtime::Process,
            linux_runtime: backend.linux,
            id,
        })
    }
}

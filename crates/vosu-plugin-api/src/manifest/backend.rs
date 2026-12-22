//! A tool's own native backend: the optional `[backend]` section of a
//! `kind = "tool"` manifest (`docs/v2/tool-backends.md`, ADR 0029).
//!
//! A backend is private to its tool. It has no id of its own, provides no
//! capability and can never be named by another package: the `tool.`
//! namespace core derives for it is reserved in every manifest. The host runs
//! it through the unchanged ABI v1 process host, which is what
//! [`ToolManifest::backend_host`] is for.
use super::{
    ActionDeclaration, ActionSessionMode, Capability, LinuxRuntime, PluginManifest, Runtime,
    Target, ToolManifest, ValidationError, files, relative, shared::unique, valid_native_target,
    valid_segment,
};
use crate::capability::{CapabilityId, parse_capability};
use crate::limits::VOSU_PLUGIN_ABI_MAJOR;
use semver::{Comparator, Op, Version, VersionReq};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::path::Path;

/// First segment of every backend's host identity. No plugin id may start
/// with it and no `requires`/`optional` entry may name anything below it.
pub const BACKEND_NAMESPACE: &str = "tool";

/// The first vosu that runs backends. A package's `host` range must start here
/// or later: only then does an older vosu skip its catalog entry instead of
/// rejecting the whole catalog.
pub const FIRST_BACKEND_HOST: &str = "2.0.0-alpha.3";

/// The version every private action has on the wire. It never changes, so an
/// approval that lists capabilities survives a new tool version.
const PRIVATE_ACTION_VERSION: &str = "1.0.0";

/// Most files and directories one backend may hold.
pub const MAX_BACKEND_ENTRIES: usize = 10_000;

/// The host identity of `tool_id`'s backend: action ids are
/// `tool.<tool id>.<action name>`.
pub fn backend_id(tool_id: &str) -> String {
    format!("{BACKEND_NAMESPACE}.{tool_id}")
}

/// The inverse of [`backend_id`]: what follows the reserved segment, or `None`
/// for a plugin's id. Of an action's full id that is `<tool id>.<action name>`.
pub fn below_backend_namespace(id: &str) -> Option<&str> {
    id.strip_prefix(BACKEND_NAMESPACE)?.strip_prefix('.')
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

/// Whether every version in `host` is at least [`FIRST_BACKEND_HOST`].
fn starts_at_backend_support(host: &str) -> bool {
    let first = Version::parse(FIRST_BACKEND_HOST).expect("valid constant");
    let floor = |c: &Comparator| Version {
        pre: c.pre.clone(),
        ..Version::new(c.major, c.minor.unwrap_or(0), c.patch.unwrap_or(0))
    };
    VersionReq::parse(host).is_ok_and(|range| {
        range
            .comparators
            .iter()
            .any(|c| !matches!(c.op, Op::Less | Op::LessEq) && floor(c) >= first)
    })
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

    /// `host` is the package's range; `page_paths` are the package paths
    /// named outside `[backend]`.
    pub(super) fn validate<'a>(
        &self,
        host: &str,
        page_paths: impl IntoIterator<Item = &'a str>,
    ) -> Result<(), ValidationError> {
        if !starts_at_backend_support(host) {
            return Err(ValidationError::new("manifest.backend-host", "/host"));
        }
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
                // Nothing could ever call it.
                (action.page || action.cli, "page"),
            ] {
                if !valid {
                    return Err(fail("manifest.action", format!("/actions/{i}/{member}")));
                }
            }
        }
        super::requirements::validate_lists("plugin", &self.requires, &self.optional)
            .map_err(|e| fail(e.rule, e.pointer))
    }

    /// Digests this backend as it lies in the package folder `package_root`.
    /// The installer, the check before every start and `vosu-package-check`
    /// all use this one function.
    ///
    /// The digest covers the backend's declaration and every file below
    /// `root`, and nothing else: a release that changes only the page keeps
    /// it, so an approval bound to it survives. A link, a special file or a
    /// name that is not portable anywhere below `root` is an error, never
    /// skipped. Empty directories are not covered.
    ///
    /// The digest is the SHA-256 of: the tag line; the tool id, the target and
    /// the declaration as compact JSON, each preceded by its length; the file
    /// count; then, in byte order of path, each path preceded by its length,
    /// with its size and SHA-256. Every number is a big-endian `u64`.
    pub fn digest(
        &self,
        package_root: &Path,
        tool_id: &str,
        target: &str,
    ) -> Result<BackendDigest, BackendDigestError> {
        let library = &self
            .targets
            .get(target)
            .ok_or_else(|| BackendDigestError::Target(target.to_owned()))?
            .library;
        let files = hash_tree(package_root, &self.root)?;
        let library_sha256 = files
            .get(library)
            .ok_or_else(|| BackendDigestError::Library(library.clone()))?
            .1;
        let declaration = serde_json::to_vec(&Declaration::new(self, library))
            .expect("strings and booleans are serializable");
        let mut hash = Sha256::new_with_prefix(b"vosu-tool-backend-1\n");
        for bytes in [tool_id.as_bytes(), target.as_bytes(), &declaration] {
            hash.update((bytes.len() as u64).to_be_bytes());
            hash.update(bytes);
        }
        hash.update((files.len() as u64).to_be_bytes());
        for (path, (size, sha256)) in &files {
            hash.update((path.len() as u64).to_be_bytes());
            hash.update(path);
            hash.update(size.to_be_bytes());
            hash.update(sha256);
        }
        Ok(BackendDigest {
            backend_sha256: hash.finalize().into(),
            library_sha256,
        })
    }
}

/// What an approval of a backend binds, for one target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendDigest {
    /// The catalog's `backend_sha256`.
    pub backend_sha256: [u8; 32],
    /// The library alone, which the process host checks again as it opens it.
    pub library_sha256: [u8; 32],
}

/// Why a backend folder has no digest. Names package-relative paths only.
#[derive(Debug, thiserror::Error)]
pub enum BackendDigestError {
    #[error("the backend has no library for {0}")]
    Target(String),
    #[error("{0}: the backend library is missing")]
    Library(String),
    #[error("{0}: not a regular file or directory with a portable name")]
    Unsafe(String),
    #[error("the backend holds more than {MAX_BACKEND_ENTRIES} files and directories")]
    TooMany,
    #[error("{0}: {1}")]
    Io(String, #[source] std::io::Error),
}

/// Size and SHA-256 of every file below `relative`, by `/`-separated path.
fn hash_tree(
    package_root: &Path,
    relative: &str,
) -> Result<BTreeMap<String, (u64, [u8; 32])>, BackendDigestError> {
    let root = files::confined_dir(package_root, relative)
        .map_err(|_| BackendDigestError::Unsafe(relative.to_owned()))?;
    let mut hashed = BTreeMap::new();
    let mut entries = 0;
    let mut directories = vec![(root, String::new())];
    while let Some((directory, prefix)) = directories.pop() {
        let failed = |error| BackendDigestError::Io(format!("{relative}/{prefix}"), error);
        for entry in std::fs::read_dir(&directory).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            entries += 1;
            if entries > MAX_BACKEND_ENTRIES {
                return Err(BackendDigestError::TooMany);
            }
            let name = entry.file_name();
            let shown = format!("{relative}/{prefix}{}", name.to_string_lossy());
            let name = name
                .to_str()
                .filter(|name| !name.contains(['\\', ':']) && files::portable_component(name))
                .ok_or_else(|| BackendDigestError::Unsafe(shown.clone()))?;
            let path = entry.path();
            // `symlink_metadata` never follows the entry it is asked about.
            let meta = std::fs::symlink_metadata(&path)
                .map_err(|error| BackendDigestError::Io(shown.clone(), error))?;
            if files::reparse_point(&meta) {
                return Err(BackendDigestError::Unsafe(shown));
            } else if meta.is_dir() {
                directories.push((path, format!("{prefix}{name}/")));
            } else if meta.is_file() {
                let file =
                    hash_file(&path).map_err(|error| BackendDigestError::Io(shown, error))?;
                hashed.insert(format!("{prefix}{name}"), file);
            } else {
                return Err(BackendDigestError::Unsafe(shown));
            }
        }
    }
    Ok(hashed)
}

fn hash_file(path: &Path) -> std::io::Result<(u64, [u8; 32])> {
    let mut file = std::fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut size = 0;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return Ok((size, hash.finalize().into())),
            Ok(read) => {
                size += read as u64;
                hash.update(&buffer[..read]);
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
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

/// A backend in the process host's terms. This is host plumbing, not a
/// package: it is never validated as one, registered as a provider or shown.
#[derive(Debug, Clone, PartialEq)]
pub struct BackendHost {
    /// Every path is relative to the backend root, not to the package.
    pub manifest: PluginManifest,
    /// Full ids of the actions the tool's own page may call. The manifest
    /// above cannot say this, and core must refuse the page any other.
    pub page_actions: BTreeSet<String>,
}

impl ToolManifest {
    /// What the ABI v1 process host needs to load this tool's backend.
    pub fn backend_host(&self) -> Option<BackendHost> {
        let backend = self.backend.as_ref()?;
        let id = backend_id(&self.shared.id);
        let page_actions = backend
            .actions
            .iter()
            .filter(|action| action.page)
            .map(|action| format!("{id}.{}", action.name))
            .collect();
        let manifest = PluginManifest {
            kind: "plugin".to_owned(),
            manifest_version: self.shared.manifest_version,
            name: self.shared.name.clone(),
            version: self.shared.version.clone(),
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
                    version: PRIVATE_ACTION_VERSION.to_owned(),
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
                    version: PRIVATE_ACTION_VERSION.to_owned(),
                    schema: None,
                })
                .collect(),
            requires: backend.requires.clone(),
            optional: backend.optional.clone(),
            runtime: Runtime::Process,
            linux_runtime: backend.linux,
            id,
        };
        Some(BackendHost {
            manifest,
            page_actions,
        })
    }
}

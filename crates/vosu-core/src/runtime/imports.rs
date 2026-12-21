//! Dashboard ZIP uploads are streamed to a private file. Only a validated,
//! complete package tree ever enters a live drop-in directory.
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use serde_json::json;
use tokio::{io::AsyncWriteExt, sync::Mutex as AsyncMutex, task::JoinHandle};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use vosu_net::{NetworkError, ZipLimits, streaming};
use vosu_plugin_api::manifest::{HostSupport, PackageKind, PackageManifest, files};

use super::{
    plugin_management::PluginManagement,
    tool_replacement::{ToolImport, ToolImporter, ToolReplacement},
};
use crate::{
    catalog::{data_owner::DataQuestion, install::MAX_PACKAGE_ENTRIES, runtime::CatalogRuntime},
    config::ConfigStore,
    plugin::{PackageRegistration, PluginHost},
    server::{
        routes::ProviderFuture,
        service::{OverlayComposition, PackageImportRoutes},
    },
    tools::{ToolRegistry, format_manifest_error},
};

const UPLOAD_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Default)]
pub(super) struct ImportTasks(Mutex<TaskTracker>);

impl ImportTasks {
    fn spawn<T: Send + 'static>(
        &self,
        task: impl Future<Output = T> + Send + 'static,
    ) -> Result<JoinHandle<T>, ImportError> {
        let tasks = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if tasks.is_closed() {
            return Err(ImportError::shutting_down());
        }
        Ok(tasks.spawn(task))
    }

    pub(super) async fn close_and_join(&self) {
        let tracker = {
            let tasks = self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            tasks.close();
            tasks.clone()
        };
        tracker.wait().await;
    }
}

pub(super) struct Imports {
    pub overlay: Arc<dyn OverlayComposition>,
    pub tools: Arc<ToolRegistry>,
    pub plugins: Arc<PluginManagement>,
    pub catalog: Option<Arc<CatalogRuntime>>,
    pub config: Arc<ConfigStore>,
    pub version: semver::Version,
    pub host: Arc<PluginHost>,
    pub upload: Arc<AsyncMutex<()>>,
    pub tasks: Arc<ImportTasks>,
    pub shutdown: CancellationToken,
}

/// The upload's query: its file name, `replace=true` to replace an existing
/// local package and, in a build with local official builds, `approve=true`
/// to approve the uploaded native code's exact digests and run it at once.
/// `hand_over=true` also gives a tool's build the data of the version it
/// replaces.
struct ImportOptions {
    name: String,
    replace: bool,
    approve: bool,
    hand_over: bool,
}

fn options(query: Option<&str>, local_official: bool) -> Result<ImportOptions, ImportError> {
    let invalid = || {
        ImportError::invalid(
            "invalid_request",
            if local_official {
                "Specify filename and optional replace=true, approve=true and hand_over=true"
            } else {
                "Specify filename and optional replace=true"
            },
        )
    };
    let mut filename = None;
    let mut replace = None;
    let mut approve = None;
    let mut hand_over = None;
    for (key, value) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        match key.as_ref() {
            "filename" if filename.is_none() => filename = Some(value),
            "replace" if replace.is_none() => {
                replace = Some(value.parse::<bool>().map_err(|_| invalid())?)
            }
            "approve" if approve.is_none() && local_official => {
                approve = Some(value.parse::<bool>().map_err(|_| invalid())?)
            }
            "hand_over" if hand_over.is_none() && local_official => {
                hand_over = Some(value.parse::<bool>().map_err(|_| invalid())?)
            }
            _ => return Err(invalid()),
        }
    }
    let filename = filename.ok_or_else(invalid)?;
    let stem = filename
        .rsplit_once('.')
        .filter(|(stem, extension)| !stem.is_empty() && extension.eq_ignore_ascii_case("zip"))
        .map(|(stem, _)| stem)
        .filter(|stem| !stem.contains(['/', '\\', '\0']) && stem.len() <= 255)
        .ok_or_else(|| {
            ImportError::invalid("invalid_request", "Specify the name of a .zip file")
        })?;
    Ok(ImportOptions {
        name: stem.to_owned(),
        replace: replace.unwrap_or(false),
        approve: approve.unwrap_or(false),
        hand_over: hand_over.unwrap_or(false),
    })
}

#[derive(Debug)]
pub(super) struct ImportError(StatusCode, &'static str, String, Option<Box<DataQuestion>>);

impl ImportError {
    fn invalid(code: &'static str, detail: impl Into<String>) -> Self {
        Self(StatusCode::BAD_REQUEST, code, detail.into(), None)
    }

    pub(super) fn manifest(detail: impl Into<String>) -> Self {
        Self::invalid("invalid_manifest", detail)
    }

    pub(super) fn conflict(code: &'static str, detail: impl Into<String>) -> Self {
        Self(StatusCode::CONFLICT, code, detail.into(), None)
    }

    /// A local build would take over data that belongs to another origin.
    pub(super) fn data_owner(question: DataQuestion) -> Self {
        Self(
            StatusCode::CONFLICT,
            "data_owner",
            "The tool's saved data belongs to another source; confirm handing it over".into(),
            Some(Box::new(question)),
        )
    }

    pub(super) fn io(error: io::Error) -> Self {
        tracing::warn!(%error, "could not import local package");
        Self::unavailable("vosu could not stage or publish the package")
    }

    pub(super) fn unavailable(detail: impl Into<String>) -> Self {
        Self(
            StatusCode::SERVICE_UNAVAILABLE,
            "import_unavailable",
            detail.into(),
            None,
        )
    }

    fn shutting_down() -> Self {
        Self::unavailable("vosu is shutting down")
    }

    pub(super) fn detail(&self) -> &str {
        &self.2
    }

    fn oversize(detail: impl Into<String>) -> Self {
        Self(
            StatusCode::PAYLOAD_TOO_LARGE,
            "package_too_large",
            detail.into(),
            None,
        )
    }
}

struct Imported {
    id: String,
    errors: Vec<String>,
    /// An in-process plugin build was staged and runs from the next start.
    restart_required: bool,
    /// A published tool, until it is known to work.
    tool: Option<ToolReplacement>,
}

impl PackageImportRoutes for Imports {
    fn import(
        self: Arc<Self>,
        kind: PackageKind,
        request: Request<Body>,
    ) -> ProviderFuture<'static, Response> {
        Box::pin(async move {
            let (status, payload) = match self.run(kind, request).await {
                Ok(item) => {
                    let mut payload = json!({"id": item.id, "errors": item.errors});
                    if item.restart_required {
                        payload["restart_required"] = json!(true);
                    }
                    (StatusCode::OK, payload)
                }
                Err(ImportError(status, code, error, question)) => {
                    let mut payload = json!({"code": code, "error": error});
                    if let Some(question) = question {
                        payload["data_owner"] = json!(question);
                    }
                    (status, payload)
                }
            };
            let mut response = (
                status,
                [(header::CACHE_CONTROL, "no-store")],
                axum::Json(payload),
            )
                .into_response();
            // The transport must not reuse an HTTP/1 connection with an
            // unread request tail after an interrupted upload.
            if matches!(
                status,
                StatusCode::PAYLOAD_TOO_LARGE | StatusCode::REQUEST_TIMEOUT
            ) {
                response.headers_mut().insert(
                    header::CONNECTION,
                    axum::http::HeaderValue::from_static("close"),
                );
            }
            response
        })
    }
}

impl Imports {
    async fn run(
        self: Arc<Self>,
        kind: PackageKind,
        request: Request<Body>,
    ) -> Result<Imported, ImportError> {
        let options = options(
            request.uri().query(),
            self.plugins.local_official().enabled(),
        )?;
        let limit =
            self.config.current().max_package_bytes().ok_or_else(|| {
                ImportError::unavailable("The package size limit is not configured")
            })?;
        if request
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            .is_some_and(|size| size > limit)
        {
            return Err(ImportError::oversize(
                "The ZIP exceeds the configured package size limit",
            ));
        }
        // One large upload or extraction at a time, without queuing request bodies.
        let permit = Arc::clone(&self.upload)
            .try_lock_owned()
            .map_err(|_| ImportError::conflict("busy", "Another ZIP import is in progress"))?;
        let root = match kind {
            PackageKind::Overlay => self.overlay.current_root(),
            PackageKind::Tool => self.tools.import_root().to_path_buf(),
            PackageKind::Plugin => self.plugins.import_root()?.to_path_buf(),
        };
        let tasks = Arc::clone(&self.tasks);
        // Finish the rescan even if the client disconnects after uploading.
        tasks.spawn(async move {
            let _permit = permit;
            self.ensure_running()?;
            let file = upload_file(&root).await?;
            let file = tokio::select! {
                biased;
                () = self.shutdown.cancelled() => return Err(ImportError::shutting_down()),
                result = tokio::time::timeout(UPLOAD_TIMEOUT, spool(file, request.into_body(), limit)) => {
                    result.map_err(|_| ImportError(StatusCode::REQUEST_TIMEOUT, "upload_timeout", "The ZIP upload timed out".into(), None))??
                }
            };
            let _actions = tokio::select! {
                biased;
                () = self.shutdown.cancelled() => return Err(ImportError::shutting_down()),
                guard = self.plugins.lock_import() => guard,
            };
            let _operation = self
                .catalog
                .as_ref()
                .map(|catalog| catalog.plans().begin_operation())
                .transpose()
                .map_err(|error| ImportError::conflict("busy", error.to_string()))?;
            let tool_gate = if kind == PackageKind::Tool {
                Some(tokio::select! {
                    biased;
                    () = self.shutdown.cancelled() => return Err(ImportError::shutting_down()),
                    guard = self.tools.lock_import() => guard,
                })
            } else {
                None
            };
            let installer = Arc::clone(&self);
            let mut imported = tokio::task::spawn_blocking(move || {
                let mut imported = installer.install(kind, file, &root, &options, limit)?;
                if kind == PackageKind::Overlay && !installer.shutdown.is_cancelled()
                    && let Err(error) = installer.overlay.discover_import(&imported.id)
                {
                    imported.errors.push(error);
                }
                Ok::<_, ImportError>(imported)
            })
            .await
            .map_err(|error| ImportError::io(io::Error::other(error)))??;
            drop(tool_gate);
            if let Some(replacement) = imported.tool.take() {
                self.tool_importer().finish(replacement).await?;
                if let Err(error) = self.tools.discover_import(&imported.id) {
                    imported.errors.push(error);
                }
            }
            Ok(imported)
        })?
        .await
        .map_err(|error| ImportError::io(io::Error::other(error)))?
    }

    fn tool_importer(&self) -> ToolImporter {
        let catalog = self.catalog.as_ref();
        ToolImporter {
            tools: Arc::clone(&self.tools),
            installed: catalog.and_then(|catalog| catalog.installed().cloned()),
        }
    }

    fn ensure_running(&self) -> Result<(), ImportError> {
        if self.shutdown.is_cancelled() {
            Err(ImportError::shutting_down())
        } else {
            Ok(())
        }
    }

    fn install(
        &self,
        kind: PackageKind,
        file: File,
        root: &Path,
        options: &ImportOptions,
        limit: u64,
    ) -> Result<Imported, ImportError> {
        let (legacy_name, replace) = (options.name.as_str(), options.replace);
        self.ensure_running()?;
        let staged = streaming::extract_zip_staged(
            file,
            root,
            ZipLimits {
                max_entries: MAX_PACKAGE_ENTRIES,
                max_expanded_bytes: limit,
            },
            &self.shutdown,
        )
        .map_err(archive_error)?;
        let source = match sole_directory(staged.path()).map_err(ImportError::io)? {
            Some(inner) => inner,
            None => staged.path().to_path_buf(),
        };
        let manifest = match source.join("manifest.toml").symlink_metadata() {
            Err(error)
                if error.kind() == io::ErrorKind::NotFound && kind == PackageKind::Overlay =>
            {
                None
            }
            _ => Some(read_manifest(&source, kind)?),
        };
        let id = manifest
            .as_ref()
            .map_or(legacy_name, |manifest| manifest.fields().id);
        // The destination component did not pass through ZIP preflight when it
        // came from manifest data or the upload name rather than a ZIP entry.
        if id.starts_with('.')
            || id.contains('/')
            || streaming::validate_zip_entry(id, None).is_err()
            || (kind == PackageKind::Overlay && !self.overlay.valid_folder(id))
        {
            return Err(ImportError::manifest(
                "The package id is not a supported folder name",
            ));
        }
        // A local official build of a tool installed from an official catalog
        // source replaces the catalog copy's files in place; the record stays.
        let local_official_tool =
            kind == PackageKind::Tool && self.tools.local_official_replacement(id);
        if let Some(catalog) = &self.catalog {
            let installed = catalog.installed().ok_or_else(|| {
                ImportError::unavailable("vosu cannot verify catalog ownership while its installed records are unavailable")
            })?;
            // A local official build replaces the catalog copy of its plugin
            // until it is removed; the catalog record stays.
            if installed
                .map_record(kind, &id.to_ascii_lowercase(), |_| ())
                .is_some()
                && !(kind == PackageKind::Plugin && self.plugins.local_official().covers(id))
                && !local_official_tool
            {
                return Err(ImportError::conflict(
                    "catalog_managed",
                    format!("{id} is managed by the catalog; manage it there instead"),
                ));
            }
        }
        let destination = match kind {
            PackageKind::Overlay => {
                if self.overlay.current_root() != root {
                    return Err(ImportError::conflict(
                        "folder_changed",
                        "The overlay folder changed during import; try again",
                    ));
                }
                root.join(id)
            }
            PackageKind::Tool => self
                .tools
                .import_destination(id)
                .map_err(|detail| ImportError::conflict("id_in_use", detail))?,
            PackageKind::Plugin => self.plugins.import_destination(id)?,
        };
        if let Some(installed) = self
            .catalog
            .as_ref()
            .and_then(|catalog| catalog.installed())
        {
            protect_catalog_path(
                installed,
                root,
                &destination,
                local_official_tool.then_some((kind, id)),
            )?;
        }
        let exists = match destination.symlink_metadata() {
            Ok(meta)
                if meta.is_dir()
                    && destination
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| files::confined_dir(root, name).is_ok()) =>
            {
                true
            }
            Ok(_) => {
                return Err(ImportError::conflict(
                    "id_in_use",
                    format!("{id} is not a replaceable local folder"),
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(ImportError::io(error)),
        };
        if exists && !replace {
            return Err(ImportError::conflict(
                "package_exists",
                format!("A local folder already uses {id}"),
            ));
        }
        let plugin = match manifest.as_ref() {
            Some(package @ PackageManifest::Tool(tool)) => {
                if package
                    .host_support(&self.version)
                    .map_err(|error| ImportError::manifest(error.to_string()))?
                    != HostSupport::Supported
                {
                    return Err(ImportError::manifest(
                        "manifest.toml host range does not match this daemon",
                    ));
                }
                ToolRegistry::validate_import(&source, tool).map_err(ImportError::manifest)?;
                None
            }
            Some(PackageManifest::Plugin(manifest)) => {
                Some(self.plugins.validate_import(&source, manifest)?)
            }
            manifest => {
                files::confined_file(&source, "index.html")
                    .map_err(|error| ImportError::manifest(error.to_string()))?;
                if let Some(manifest) = manifest {
                    let mut snapshot = self.host.validation_snapshot();
                    snapshot
                        .packages
                        .push(PackageRegistration::new(manifest, "overlays"));
                    if snapshot
                        .validate(manifest, &self.version, "overlays", false)
                        .map_err(|error| ImportError::manifest(error.to_string()))?
                        != HostSupport::Supported
                    {
                        return Err(ImportError::manifest(
                            "manifest.toml host range does not match this daemon",
                        ));
                    }
                }
                None
            }
        };
        self.ensure_running()?;
        if let Some(candidate) = plugin {
            let replacement = self.plugins.replace_package(
                id,
                &source,
                &destination,
                exists,
                candidate,
                options.approve,
            )?;
            return Ok(Imported {
                id: id.to_owned(),
                errors: replacement.errors,
                restart_required: replacement.restart_required,
                tool: None,
            });
        }
        if let Some(PackageManifest::Tool(tool)) = &manifest {
            let replacement = self.tool_importer().publish(ToolImport {
                tool,
                source: &source,
                destination: &destination,
                exists,
                replaces_catalog: local_official_tool,
                approve: options.approve,
                hand_over: options.hand_over,
            })?;
            return Ok(Imported {
                id: id.to_owned(),
                errors: Vec::new(),
                restart_required: false,
                tool: Some(replacement),
            });
        }
        if options.approve {
            return Err(ImportError::invalid(
                "invalid_request",
                "approve=true does not apply to overlays",
            ));
        }
        self.ensure_running()?;
        if exists {
            streaming::replace_directory(&source, &destination).map_err(ImportError::io)?;
        } else {
            streaming::rename_directory_no_replace(&source, &destination).map_err(|error| {
                if error.kind() == io::ErrorKind::AlreadyExists {
                    ImportError::conflict(
                        "package_exists",
                        format!("A local folder already uses {id}"),
                    )
                } else {
                    ImportError::io(error)
                }
            })?;
        }
        Ok(Imported {
            id: id.to_owned(),
            errors: Vec::new(),
            restart_required: false,
            tool: None,
        })
    }
}

// A configured overlay folder can alias another package root. Check the actual
// path as well as the declared kind/id so replacement cannot bypass ownership.
/// `replacing` names the one catalog package a local official build may
/// replace; every other catalog-owned path stays refused.
fn protect_catalog_path(
    installed: &crate::catalog::install::InstalledStore,
    root: &Path,
    destination: &Path,
    replacing: Option<(PackageKind, &str)>,
) -> Result<(), ImportError> {
    let destination = match destination.canonicalize() {
        Ok(existing) => existing,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let name = destination
                .file_name()
                .expect("package destination has one component");
            root.canonicalize().map_err(ImportError::io)?.join(name)
        }
        Err(error) => return Err(ImportError::io(error)),
    };
    let layout = installed.layout();
    let managed = || {
        ImportError::conflict(
            "catalog_managed",
            "That folder is managed by the catalog; manage it there instead",
        )
    };
    if canonical_if_exists(&layout.state)?
        .is_some_and(|state| state.starts_with(&destination) || destination.starts_with(state))
    {
        return Err(managed());
    }
    for (kind, path) in [
        (PackageKind::Overlay, &layout.overlays),
        (PackageKind::Tool, &layout.tools),
        (PackageKind::Plugin, &layout.plugins),
    ] {
        let Some(catalog_root) = canonical_if_exists(path)? else {
            continue;
        };
        let owns_path = if let Ok(relative) = destination.strip_prefix(&catalog_root) {
            relative.components().next().is_some_and(|component| {
                let name = component.as_os_str().to_string_lossy().to_ascii_lowercase();
                !replacing
                    .is_some_and(|(allowed, id)| allowed == kind && id.eq_ignore_ascii_case(&name))
                    && installed.map_record(kind, &name, |_| ()).is_some()
            })
        } else {
            catalog_root.starts_with(&destination)
        };
        if owns_path {
            return Err(managed());
        }
    }
    Ok(())
}

fn canonical_if_exists(path: &Path) -> Result<Option<PathBuf>, ImportError> {
    match path.canonicalize() {
        Ok(path) => Ok(Some(path)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(ImportError::io(error)),
    }
}

async fn upload_file(root: &Path) -> Result<File, ImportError> {
    let root = root.to_path_buf();
    tokio::task::spawn_blocking(move || {
        fs::create_dir_all(&root)?;
        tempfile::tempfile_in(&root)
    })
    .await
    .map_err(|error| ImportError::io(io::Error::other(error)))?
    .map_err(ImportError::io)
}

async fn spool(file: File, body: Body, limit: u64) -> Result<File, ImportError> {
    let mut file = tokio::fs::File::from_std(file);
    let mut chunks = body.into_data_stream();
    let mut remaining = limit;
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk
            .map_err(|_| ImportError::invalid("invalid_upload", "Could not read the ZIP upload"))?;
        remaining = remaining.checked_sub(chunk.len() as u64).ok_or_else(|| {
            ImportError::oversize("The ZIP exceeds the configured package size limit")
        })?;
        file.write_all(&chunk).await.map_err(ImportError::io)?;
    }
    file.flush().await.map_err(ImportError::io)?;
    Ok(file.into_std().await)
}

fn archive_error(error: NetworkError) -> ImportError {
    match error {
        NetworkError::Cancelled => ImportError::unavailable("vosu is shutting down"),
        NetworkError::UnsafeZip(message) if message == "expanded size limit exceeded" => {
            ImportError::oversize(message)
        }
        NetworkError::UnsafeZip(message) => ImportError::invalid("invalid_zip", message),
        NetworkError::Io(error) => ImportError::io(error),
        _ => ImportError::invalid("invalid_zip", "Malformed or corrupt ZIP archive"),
    }
}

fn sole_directory(root: &Path) -> io::Result<Option<PathBuf>> {
    let mut entries = root.read_dir()?;
    let first = entries.next().transpose()?;
    if let Some(first) = first
        && entries.next().transpose()?.is_none()
        && first.file_type()?.is_dir()
    {
        return Ok(Some(first.path()));
    }
    Ok(None)
}

fn read_manifest(root: &Path, kind: PackageKind) -> Result<PackageManifest, ImportError> {
    let text = files::read_file(root, "manifest.toml", files::MAX_MANIFEST_BYTES)
        .map_err(|error| ImportError::manifest(error.to_string()))?;
    let manifest = crate::catalog::install::parse_package(&text)
        .map_err(|error| ImportError::manifest(format_manifest_error(&text, &error)))?;
    if manifest.kind() != kind {
        return Err(ImportError::manifest(format!(
            "manifest.toml: expected package kind {kind:?}"
        )));
    }
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn import_shutdown_waits_for_detached_work_and_refuses_late_imports() {
        let imports = ImportTasks::default();
        let (release, pending) = tokio::sync::oneshot::channel();
        let (finished, mut completed) = tokio::sync::oneshot::channel();
        let request = imports
            .spawn(async move {
                pending.await.unwrap();
                finished.send(()).unwrap();
            })
            .unwrap();
        drop(request);

        let join = imports.close_and_join();
        tokio::pin!(join);
        assert!(futures_util::poll!(&mut join).is_pending());
        assert!(matches!(
            imports.spawn(async {}),
            Err(ImportError(StatusCode::SERVICE_UNAVAILABLE, _, _, _))
        ));
        release.send(()).unwrap();
        vosu_proptest::bounded!(join);
        completed.try_recv().unwrap();
    }
}

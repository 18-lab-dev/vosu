//! Installing a tool with a native backend: its digest, the approval that
//! outlives page-only updates, and the stop before every replacement
//! (tool-backends "Approval"). Real downloads, archives, plans and commits.
use super::commit::{FaultPoint, Faults};
use super::tests::{OFFICIAL, Plaintext, Server, TARGET, prerequisites, record, sha, zip};
use super::*;
use crate::catalog::{
    installed::InstalledGraph,
    plans::{self, CatalogJob, PinnedPlan, PlanError, PlanRegistry},
    resolver::{BuiltinProviders, Candidate, Installed, Request, Snapshot},
    sources::SourceRecord,
};
use serde_json::json;
use vosu_plugin_api::{catalog::Catalog, manifest::BackendDigest};

const USER: &str = "acme/tools";
const LIBRARY: &str = "backend/lib/libmeter.so";
const SETTINGS: &str = "backend/settings.schema.json";

/// The files of one release of the tool `meter`.
#[derive(Clone)]
struct Release {
    version: &'static str,
    files: Vec<(&'static str, Vec<u8>)>,
    backend: bool,
}
fn release(version: &'static str, page: &str, library: &str) -> Release {
    Release {
        version,
        files: vec![
            ("web/index.html", page.into()),
            (LIBRARY, library.into()),
            (SETTINGS, b"[]".to_vec()),
            ("backend/schemas/any.json", b"true".to_vec()),
        ],
        backend: true,
    }
}
impl Release {
    fn with(mut self, path: &'static str, bytes: &str) -> Self {
        self.files.retain(|(name, _)| *name != path);
        self.files.push((path, bytes.into()));
        self
    }
    fn without(mut self, path: &str) -> Self {
        self.files.retain(|(name, _)| *name != path);
        self
    }
    fn web_only(mut self) -> Self {
        self.files.retain(|(name, _)| !name.starts_with("backend/"));
        self.backend = false;
        self
    }
    fn manifest(&self) -> String {
        let mut text = format!(
            "kind = \"tool\"\nmanifest_version = 1\nid = \"meter\"\nname = \"Meter\"\n\
             version = {:?}\nhost = \"^2\"\n[ui]\nroot = \"web\"\n",
            self.version
        );
        if self.backend {
            text += &format!(
                "[backend]\nroot = \"backend\"\nabi_version = 1\n\
                 settings_schema = \"settings.schema.json\"\n\
                 [backend.targets.{TARGET}]\nlibrary = \"lib/libmeter.so\"\n\
                 [[backend.actions]]\nname = \"run\"\ntitle = \"Run\"\nsession = \"none\"\n\
                 args_schema = \"schemas/any.json\"\nresult_schema = \"schemas/any.json\"\n"
            );
        }
        text
    }
    /// What `vosu-package-check` lists for these files.
    fn digest(&self) -> BackendDigest {
        let root = tempfile::tempdir().unwrap();
        for (path, bytes) in &self.files {
            let path = root.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        let PackageManifest::Tool(tool) =
            PackageManifest::parse_with_backends(&self.manifest()).unwrap()
        else {
            panic!("not a tool");
        };
        let backend = tool.backend.unwrap();
        backend.digest(root.path(), "meter", TARGET).unwrap()
    }
    /// Serves the package and lists it with `listed` as its backend digest.
    fn publish(&self, server: &Server, listed: Option<BackendDigest>) -> Catalog {
        let manifest = self.manifest();
        let mut files = vec![("manifest.toml", manifest.as_bytes())];
        files.extend(self.files.iter().map(|(name, bytes)| (*name, &bytes[..])));
        let archive = zip(&files);
        let path = format!("/meter-{}.zip", self.version);
        let mut package = json!({"url":server.url(&path),"sha256":sha(&archive),
            "size":archive.len()});
        server.serve(&path, archive);
        let mut entry = json!({"id":"meter","name":"Meter","version":self.version,"host":"^2"});
        if let Some(listed) = listed {
            package["backend_sha256"] = json!(installed::hex(&listed.backend_sha256));
            entry["packages"] = json!({TARGET:package});
            entry["backend"] = json!({"actions":[{"name":"run","title":"Run","session":"none",
                "args_schema":"schemas/any.json","result_schema":"schemas/any.json"}]});
        } else {
            entry["packages"] = json!({"any":package});
        }
        Catalog::parse_with_backends(
            &json!({"catalog_version":2,"name":"S3","published":"now","tools":[entry]}).to_string(),
        )
        .unwrap()
    }
}

/// Every backend call, with the version installed at that moment.
#[derive(Default)]
struct Host {
    calls: Mutex<Vec<String>>,
    manifest: std::sync::OnceLock<PathBuf>,
}
impl Host {
    fn note(&self, call: &str, id: &str) {
        let text = std::fs::read_to_string(self.manifest.get().unwrap()).unwrap();
        let version = toml::from_str::<toml::Value>(&text).unwrap()["version"].to_string();
        let call = format!("{call} {id} at {version}");
        self.calls.lock().unwrap().push(call);
    }
}
impl RuntimeHandoff for Host {
    fn load_plugin(self: Arc<Self>, _: LoadRequest) -> HandoffFuture<'static, LoadStatus> {
        panic!("a tool is no plugin")
    }
    fn stop_process(&self, id: &str) -> Result<bool, String> {
        self.note("stop", id);
        Ok(true)
    }
    fn resume_process(&self, id: &str) {
        self.note("resume", id);
    }
    fn forget_process(&self, id: &str) {
        self.note("forget", id);
    }
    fn rescan_web(&self) -> HandoffFuture<'_, ()> {
        Box::pin(async {})
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    server: Server,
    store: Arc<InstalledStore>,
    host: Arc<Host>,
    executor: InstallExecutor,
    source: SourceRecord,
}
impl Fixture {
    async fn new(source: SourceRecord) -> Self {
        let root = tempfile::tempdir().unwrap();
        let base = root.path();
        let layout = InstallLayout::new(
            base.join("state"),
            base.join("plugins"),
            base.join("tools"),
            base.join("overlays"),
            base.join("downloads"),
        )
        .unwrap();
        let server = Server::start().await;
        let host = Arc::new(Host::default());
        let manifest = layout.tools.join("meter/manifest.toml");
        host.manifest.set(manifest).unwrap();
        let store = Arc::new(InstalledStore::open(layout).unwrap());
        let sources = vec![source.clone()];
        let executor = InstallExecutor::new(
            Arc::clone(&store),
            Arc::new(Plaintext(PublicPackageTransport::new(server.client()))),
            host.clone(),
            Arc::new(move || Some((SourceGeneration(1), sources.clone()))),
            tokio::runtime::Handle::current(),
        );
        Self {
            _root: root,
            server,
            store,
            host,
            executor,
            source,
        }
    }
    /// The plan for `catalog`'s tool over what is installed now.
    fn plan(&self, catalog: &Catalog) -> PinnedPlan {
        let graph = InstalledGraph::read(self.store.layout(), &self.store.snapshot()).unwrap();
        let installed: Vec<_> = graph
            .nodes()
            .iter()
            .map(|node| Installed {
                manifest: &node.manifest,
                source: &node.record.source,
                backend: node.record.backend.as_ref(),
            })
            .collect();
        let source = &self.source.identity;
        let plan = plans::build(
            &Snapshot {
                candidates: &[Candidate {
                    kind: PackageKind::Tool,
                    entry: &catalog.tools[0],
                    source,
                    source_order: 0,
                    catalog_order: 0,
                    trusted: self.source.trusted,
                }],
                installed: &installed,
                builtins: &BuiltinProviders::default(),
                application: &semver::Version::new(2, 1, 0),
                target: TARGET,
                max_package_bytes: prerequisites().max_package_bytes,
            },
            &[Request {
                kind: PackageKind::Tool,
                id: "meter",
                source,
            }],
            &CurrentPolicy {
                generation: SourceGeneration(1),
                sources: std::slice::from_ref(&self.source),
            },
            prerequisites(),
        );
        assert_eq!(plan.view().errors, Vec::<String>::new());
        plan
    }
    async fn confirm(&self, plan: PinnedPlan, approve: &[&str]) -> Result<CatalogJob, PlanError> {
        let registry = PlanRegistry::new();
        let view = registry.insert(plan).unwrap();
        let approve: Vec<String> = approve.iter().map(|id| (*id).to_owned()).collect();
        let response = registry.confirm(&view.plan_id, &approve, prerequisites, &self.executor)?;
        self.executor.wait_idle().await;
        Ok(registry.job(&response.job_id).unwrap())
    }
    /// Installs `release` as published by its author. Returns whether the
    /// review asked for approval of the native code.
    async fn install(&self, release: &Release) -> bool {
        let listed = release.backend.then(|| release.digest());
        let plan = self.plan(&release.publish(&self.server, listed));
        let asked = plan.view().adds[0].needs_approval;
        let approve: &[&str] = if asked { &["meter"] } else { &[] };
        let job = self.confirm(plan, approve).await.unwrap();
        assert_eq!((job.status.as_str(), &job.error), ("completed", &None));
        asked
    }
    /// The one record as it is on disk.
    fn record(&self) -> InstalledRecord {
        let mut records = installed::read_records(self.store.layout())
            .unwrap()
            .records;
        assert_eq!(records.len(), 1);
        records.remove(0)
    }
    fn calls(&self) -> Vec<String> {
        std::mem::take(&mut self.host.calls.lock().unwrap())
    }
}

#[tokio::test]
async fn a_page_only_update_keeps_the_approval_and_stops_the_backend_first() {
    let fixture = Fixture::new(record(USER, false)).await;
    let first = release("1.0.0", "one", "native one");
    assert!(fixture.install(&first).await);
    let before = fixture.record();
    let backend = before.backend.clone().unwrap();
    let digest = first.digest();
    assert_eq!(backend.backend_sha256.0, digest.backend_sha256);
    assert_eq!(backend.library_sha256.0, digest.library_sha256);
    assert!(backend.is_approved());
    assert_eq!(before.target, TARGET);
    assert_eq!(fixture.calls(), Vec::<String>::new());

    assert!(
        !fixture
            .install(&release("1.1.0", "two", "native one"))
            .await
    );
    let after = fixture.record();
    assert_eq!(after.version, "1.1.0");
    assert_ne!(after.sha256, before.sha256);
    assert_eq!(after.backend, Some(backend));
    assert_eq!(
        fixture.calls(),
        [
            "stop tool.meter at \"1.0.0\"",
            "forget tool.meter at \"1.1.0\""
        ]
    );
}

#[tokio::test]
async fn any_change_below_the_backend_drops_the_approval_and_so_does_going_back() {
    let fixture = Fixture::new(record(USER, false)).await;
    let first = release("1.0.0", "page", "native one");
    assert!(fixture.install(&first).await);
    // Not only the library: any file of the backend.
    let second = Release {
        version: "1.1.0",
        ..first.clone()
    }
    .with("backend/data/table.bin", "new");
    let plan = fixture.plan(&second.publish(&fixture.server, Some(second.digest())));
    assert_eq!(
        fixture.confirm(plan, &[]).await.unwrap_err(),
        PlanError::InvalidApprovals
    );
    assert_eq!(fixture.record().version, "1.0.0");
    assert!(fixture.install(&second).await);
    let backend = fixture.record().backend.unwrap();
    assert_eq!(backend.backend_sha256.0, second.digest().backend_sha256);
    assert!(backend.is_approved());
    // The tool had approval for this backend once, but keeps only one.
    let back = Release {
        version: "1.2.0",
        ..first
    };
    assert!(fixture.install(&back).await);
}

#[tokio::test]
async fn a_trusted_source_installs_without_an_approval_to_carry_over() {
    let fixture = Fixture::new(record(OFFICIAL, true)).await;
    assert!(!fixture.install(&release("1.0.0", "page", "native")).await);
    let backend = fixture.record().backend.unwrap();
    assert_eq!(backend.approval, None);
    // The verified digest is kept all the same: every start compares it.
    assert_eq!(
        backend.backend_sha256.0,
        release("1.0.0", "page", "native").digest().backend_sha256
    );
}

#[tokio::test]
async fn an_update_without_a_backend_stops_the_old_one_and_forgets_its_approval() {
    let fixture = Fixture::new(record(USER, false)).await;
    let first = release("1.0.0", "page", "native");
    fixture.install(&first).await;
    let web = Release {
        version: "2.0.0",
        ..first.clone()
    }
    .web_only();
    assert!(!fixture.install(&web).await);
    let record = fixture.record();
    assert_eq!((record.backend, record.target.as_str()), (None, "any"));
    assert_eq!(fixture.calls()[0], "stop tool.meter at \"1.0.0\"");
    // Bringing the same backend back is a new decision.
    let again = Release {
        version: "2.1.0",
        ..first
    };
    assert!(fixture.install(&again).await);
}

#[tokio::test]
async fn a_failed_update_resumes_the_old_backend_with_its_approval() {
    let fixture = Fixture::new(record(USER, false)).await;
    fixture.install(&release("1.0.0", "page", "one")).await;
    let before = fixture.record();
    let update = release("1.1.0", "page", "two");
    let plan = fixture.plan(&update.publish(&fixture.server, Some(update.digest())));
    fixture.executor.inject(Faults {
        crash: None,
        fail: Some(FaultPoint::DirectoryMoved(0)),
    });
    let job = fixture.confirm(plan, &["meter"]).await.unwrap();
    assert_eq!(job.status, "failed");
    assert_eq!(fixture.record(), before);
    assert_eq!(
        fixture.calls(),
        [
            "stop tool.meter at \"1.0.0\"",
            "resume tool.meter at \"1.0.0\""
        ]
    );
}

#[tokio::test]
async fn a_package_whose_backend_is_not_the_listed_and_reviewed_one_is_refused() {
    const MISMATCH: &str = "package differs from its catalog entry: \
         catalog.mirror at /packages/x86_64-unknown-linux-gnu/backend_sha256";
    let good = release("1.0.0", "page", "native");
    let listed = good.digest();
    for (what, shipped, listed, expected) in [
        (
            "other library",
            good.clone().with(LIBRARY, "other"),
            listed,
            MISMATCH,
        ),
        (
            "added file",
            good.clone().with("backend/extra.so", "x"),
            listed,
            MISMATCH,
        ),
        (
            "no library",
            good.clone().without(LIBRARY),
            listed,
            "invalid tool backend: lib/libmeter.so: the backend library is missing",
        ),
        (
            "invalid settings schema",
            good.clone().with(SETTINGS, "{}"),
            good.clone().with(SETTINGS, "{}").digest(),
            "invalid package asset: backend/settings.schema.json",
        ),
        (
            "invalid action schema",
            good.clone()
                .with("backend/schemas/any.json", r#"{"oneOf":[true]}"#),
            good.clone()
                .with("backend/schemas/any.json", r#"{"oneOf":[true]}"#)
                .digest(),
            "invalid package asset: backend/schemas/any.json",
        ),
    ] {
        let fixture = Fixture::new(record(USER, false)).await;
        let plan = fixture.plan(&shipped.publish(&fixture.server, Some(listed)));
        let job = fixture.confirm(plan, &["meter"]).await.unwrap();
        assert_eq!(job.error.as_deref(), Some(expected), "{what}");
        assert!(fixture.store.snapshot().records.is_empty(), "{what}");
        let tools = std::fs::read_dir(&fixture.store.layout().tools);
        assert_eq!(tools.map_or(0, Iterator::count), 0, "{what}");
    }
}

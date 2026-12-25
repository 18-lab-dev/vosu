//! Installing a tool with a native backend: its digest, the approval that
//! outlives page-only updates, and the stop before every replacement
//! (tool-backends "Approval"). Real downloads, archives, plans and commits.
use super::commit::{FaultPoint, Faults};
use super::tests::{OFFICIAL, Plaintext, Server, TARGET, prerequisites, record, sha, zip};
use super::*;
use crate::catalog::{
    approvals::BackendArtifact,
    data_owner::{BackendOwner, DataChoice},
    installed::InstalledGraph,
    plans::{self, CatalogJob, Confirmation, PinnedPlan, PlanError, PlanRegistry},
    resolver::{BuiltinProviders, Candidate, Installed, Request, Snapshot},
    sources::SourceRecord,
};
use crate::plugin::approval::Sha256Digest;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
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
        let PackageManifest::Tool(tool) = PackageManifest::parse(&self.manifest()).unwrap() else {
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
        Catalog::parse(
            &json!({"catalog_version":2,"name":"S3","published":"now","tools":[entry]}).to_string(),
        )
        .unwrap()
    }
}

/// Every backend call, with the version installed at that moment.
#[derive(Default)]
struct Host {
    calls: Mutex<Vec<String>>,
    /// Note no version: nothing is installed when the first call comes.
    absent: AtomicBool,
    manifest: std::sync::OnceLock<PathBuf>,
}
impl Host {
    fn note(&self, call: &str, id: &str) {
        if self.absent.load(Ordering::Relaxed) {
            return self.calls.lock().unwrap().push(format!("{call} {id}"));
        }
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
    fn answer_data_question(&self, answer: &DataAnswer) -> Result<bool, String> {
        self.note(&format!("{:?}", answer.choice), &answer.tool);
        Ok(true)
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
        self.confirm_with(plan, approve, None).await
    }
    async fn confirm_with(
        &self,
        plan: PinnedPlan,
        approve: &[&str],
        data: Option<&BTreeMap<String, DataChoice>>,
    ) -> Result<CatalogJob, PlanError> {
        let registry = PlanRegistry::new();
        let view = registry.insert(plan).unwrap();
        let approve: Vec<String> = approve.iter().map(|id| (*id).to_owned()).collect();
        let confirmation = Confirmation {
            approve: &approve,
            data,
        };
        let response =
            registry.confirm(&view.plan_id, confirmation, prerequisites, &self.executor)?;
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
    /// The digests the start gate computes from the committed folder.
    fn loaded(&self) -> crate::plugin::backend::BackendDigests {
        use crate::plugin::{BackendSource, Execution, ValidationSnapshot, load_backend};
        let loaded = load_backend(
            &semver::Version::new(2, 1, 0),
            &ValidationSnapshot::default(),
            &self.store.layout().tools.join("meter"),
            &crate::identity::ToolPackageIdentity::new("meter"),
            BackendSource::Installed {
                source: self.source.identity.as_str(),
                fixture: false,
                official: false,
            },
        )
        .unwrap();
        let Execution::Process(process) = loaded.execution() else {
            panic!("a backend always runs in its own process");
        };
        process.backend().unwrap().digests()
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
    assert_eq!(fixture.loaded(), backend.digests());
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
    assert_eq!(fixture.loaded(), backend.digests());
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

/// The plan binds an approval to the reviewed digest. The commit does not rely
/// on that: it records an approval only for the backend it installs.
#[tokio::test]
async fn the_commit_itself_ignores_an_approval_of_another_backend() {
    let approved = |tool: &str, source: &str, digest| {
        Approval::Backend(BackendArtifact {
            tool: tool.into(),
            source: record(source, false).identity,
            backend_sha256: Sha256Digest(digest),
        })
    };
    let right = release("1.0.0", "one", "native one");
    let digest = right.digest().backend_sha256;
    for (approval, expected) in [
        (approved("meter", USER, digest), true),
        (approved("meter", USER, [7; 32]), false),
        (approved("other", USER, digest), false),
        (approved("meter", "acme/other", digest), false),
    ] {
        let fixture = Fixture::new(record(USER, false)).await;
        let plan = fixture.plan(&right.publish(&fixture.server, Some(right.digest())));
        let schemas = crate::state::schema::SchemaRegistry::with_core().unwrap();
        let context = prepare::PrepareContext {
            layout: fixture.store.layout(),
            transport: &Plaintext(PublicPackageTransport::new(fixture.server.client())),
            common_defs: &Arc::new(schemas.common_defs().clone()),
            cancel: &CancellationToken::new(),
        };
        let prepared = prepare::prepare(&context, &plan.adds()[0]).await.unwrap();
        let Ok(committed) = commit::commit(
            fixture.store.layout(),
            &fixture.store.snapshot(),
            vec![prepared],
            std::slice::from_ref(&approval),
            Faults::default(),
            |_, _| false,
            |_| Ok(()),
        ) else {
            panic!("the package itself is fine");
        };
        let backend = committed.records[0].backend.as_ref().unwrap();
        assert_eq!(backend.is_approved(), expected, "{approval:?}");
    }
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
    let mismatch = format!(
        "package differs from its catalog entry: \
         catalog.mirror at /packages/{TARGET}/backend_sha256"
    );
    let mismatch = mismatch.as_str();
    let good = release("1.0.0", "page", "native");
    let listed = good.digest();
    for (what, shipped, listed, expected) in [
        (
            "other library",
            good.clone().with(LIBRARY, "other"),
            listed,
            mismatch,
        ),
        (
            "added file",
            good.clone().with("backend/extra.so", "x"),
            listed,
            mismatch,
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

#[tokio::test]
async fn another_origins_data_needs_an_answer_which_only_a_committed_install_applies() {
    let fixture = Fixture::new(record(USER, false)).await;
    let first = release("1.0.0", "page", "library");
    fixture.install(&first).await;
    fixture.calls();
    let next = release("1.1.0", "page two", "library");
    let plan = || {
        let catalog = next.publish(&fixture.server, Some(next.digest()));
        fixture.plan(&catalog).with_data_questions(|tool, source| {
            assert_eq!((tool, source.as_str()), ("meter", USER));
            Ok(Some(DataQuestion {
                from: Some(BackendOwner::Local {}),
                to: BackendOwner::Catalog {
                    source: source.clone(),
                },
                paths: Vec::new(),
                settings: 2,
                secrets: true,
            }))
        })
    };
    let review = serde_json::to_value(plan().view()).unwrap();
    assert_eq!(
        review["adds"][0]["backend"]["data_owner"],
        json!({"from":{"kind":"local"},"to":{"kind":"catalog","source":USER},
            "paths":[],"settings":2,"secrets":true})
    );
    let answers = |ids: &[&str]| -> BTreeMap<String, DataChoice> {
        let answer = |id: &&str| ((*id).to_owned(), DataChoice::HandOver);
        ids.iter().map(answer).collect()
    };
    for wrong in [
        answers(&[]),
        answers(&["other"]),
        answers(&["meter", "other"]),
    ] {
        let refused = fixture.confirm_with(plan(), &[], Some(&wrong)).await;
        assert_eq!(refused, Err(PlanError::InvalidDataChoice), "{wrong:?}");
    }
    let unasked = fixture.plan(&next.publish(&fixture.server, Some(next.digest())));
    let refused = fixture
        .confirm_with(unasked, &[], Some(&answers(&["meter"])))
        .await;
    assert_eq!(refused, Err(PlanError::InvalidDataChoice));

    fixture.executor.inject(Faults {
        fail: Some(FaultPoint::DirectoryMoved(0)),
        ..Faults::default()
    });
    let answer = answers(&["meter"]);
    let job = fixture
        .confirm_with(plan(), &[], Some(&answer))
        .await
        .unwrap();
    assert_eq!(job.status, "failed");
    fixture.executor.inject(Faults::default());
    let job = fixture
        .confirm_with(plan(), &[], Some(&answer))
        .await
        .unwrap();
    assert_eq!(job.status, "completed", "{:?}", job.error);
    assert_eq!(
        fixture.calls(),
        [
            "stop tool.meter at \"1.0.0\"",
            "resume tool.meter at \"1.0.0\"",
            "stop tool.meter at \"1.0.0\"",
            "HandOver meter at \"1.1.0\"",
            "forget tool.meter at \"1.1.0\"",
        ]
    );
}

#[tokio::test]
async fn a_local_build_leaves_the_catalog_usable_and_the_catalog_version_can_return() {
    let fixture = Fixture::new(record(USER, false)).await;
    let release = release("1.0.0", "page", "library");
    fixture.install(&release).await;
    // The local build has its own version and other native code.
    fixture.store.set_local_build("meter", true).unwrap();
    let folder = fixture.store.layout().tools.join("meter");
    let manifest = release.manifest().replace("1.0.0", "9.0.0-local");
    std::fs::write(folder.join("manifest.toml"), manifest).unwrap();
    std::fs::write(folder.join(LIBRARY), "local").unwrap();
    assert!(fixture.record().local_build);
    // Its native code was approved before, and is again exactly that.
    assert!(!fixture.install(&release).await);
    let record = fixture.record();
    assert!(!record.local_build && record.backend.as_ref().unwrap().is_approved());
    assert_eq!(fixture.loaded(), record.backend.unwrap().digests());
}

/// A local build may have a backend that its web-only record does not.
#[tokio::test]
async fn a_local_builds_backend_stops_before_the_catalog_version_returns() {
    let fixture = Fixture::new(record(OFFICIAL, true)).await;
    let web = release("1.0.0", "one", "unused").web_only();
    assert!(!fixture.install(&web).await);
    fixture.store.set_local_build("meter", true).unwrap();
    let folder = fixture.store.layout().tools.join("meter");
    let local = release("9.0.0", "local", "local native");
    std::fs::write(folder.join("manifest.toml"), local.manifest()).unwrap();
    for (path, bytes) in &local.files {
        let path = folder.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    fixture.install(&release("1.1.0", "two", "native")).await;
    assert_eq!(
        fixture.calls(),
        [
            "stop tool.meter at \"9.0.0\"",
            "forget tool.meter at \"1.1.0\""
        ]
    );
}

/// No record knows the backend of a `--tool` folder, but the answer is about
/// the data it uses.
#[tokio::test]
async fn an_answer_about_data_stops_the_backend_that_no_record_knows() {
    let fixture = Fixture::new(record(OFFICIAL, true)).await;
    let release = release("1.0.0", "page", "library");
    let catalog = release.publish(&fixture.server, Some(release.digest()));
    let plan = fixture.plan(&catalog).with_data_questions(|_, source| {
        Ok(Some(DataQuestion {
            from: Some(BackendOwner::Local {}),
            to: BackendOwner::Catalog {
                source: source.clone(),
            },
            paths: Vec::new(),
            settings: 1,
            secrets: false,
        }))
    });
    // There is no installed version whose number could be noted.
    let folder = fixture.store.layout().tools.join("meter");
    fixture.host.absent.store(true, Ordering::Relaxed);
    let answer = BTreeMap::from([("meter".to_owned(), DataChoice::Delete)]);
    let job = fixture
        .confirm_with(plan, &[], Some(&answer))
        .await
        .unwrap();
    assert_eq!(job.status, "completed", "{:?}", job.error);
    assert!(folder.is_dir());
    assert_eq!(
        fixture.calls(),
        ["stop tool.meter", "Delete meter", "forget tool.meter",]
    );
}

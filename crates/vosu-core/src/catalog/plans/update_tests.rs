//! One reviewed plan carries every update a change needs (catalog-v2
//! "Install plan"): a tool and its provider plugin never deadlock on each
//! other's installed version.
use super::*;
use crate::catalog::{
    install::InstalledBackend,
    resolver::{BuiltinProviders, Candidate, Installed, Request, Snapshot},
    sources::{SourceGeneration, SourceIdentity},
    trust::CurrentPolicy,
};
use crate::plugin::{
    approval::Sha256Digest,
    backend::{BackendDigests, BackendOrigin},
};
use PackageKind::{Plugin, Tool};
use semver::Version;
use serde_json::{Value, json};
use vosu_plugin_api::{
    catalog::{Catalog, CatalogEntry},
    manifest::{PackageKind, PackageManifest},
};

const TARGET: &str = "x86_64-unknown-linux-gnu";

type Requires = &'static [(&'static str, &'static str)];

/// One release: a plugin provides `field:<id>` at its own version.
#[derive(Clone, Copy)]
pub(super) struct Package {
    pub(super) kind: PackageKind,
    pub(super) id: &'static str,
    pub(super) version: &'static str,
    pub(super) requires: Requires,
    pub(super) optional: Requires,
    pub(super) source: &'static str,
    pub(super) host: &'static str,
    pub(super) size: u64,
    pub(super) backend: Option<Backend>,
}
/// A tool's native backend. `digest` fills its digest, and `approved` is about
/// the installed one.
#[derive(Clone, Copy)]
pub(super) struct Backend {
    pub(super) digest: u8,
    pub(super) requires: Requires,
    pub(super) optional: Requires,
    pub(super) user_namespaces: bool,
    pub(super) approved: bool,
}
pub(super) const fn package(
    kind: PackageKind,
    id: &'static str,
    version: &'static str,
    requires: Requires,
) -> Package {
    Package {
        kind,
        id,
        version,
        requires,
        optional: &[],
        source: "acme/catalog",
        host: "^2",
        size: 9,
        backend: None,
    }
}
impl Package {
    fn entry(self) -> CatalogEntry {
        let list = |requires: Requires| -> Vec<Value> {
            requires
                .iter()
                .map(|(id, version)| json!({"id": id, "version": version}))
                .collect()
        };
        let mut entry = json!({"id": self.id, "name": self.id, "version": self.version,
            "host": self.host, "requires": list(self.requires), "optional": list(self.optional)});
        let mut zip = json!({"url": "https://example.org/p.zip", "sha256": "ab".repeat(32),
            "size": self.size});
        let array = if self.kind == Plugin {
            entry["runtime"] = json!("process");
            entry["provides"] = json!([{"id": format!("field:{}", self.id),
                "version": self.version, "schema_version": self.version, "lanes": []}]);
            entry["packages"] = json!({TARGET: zip});
            "plugins"
        } else if let Some(backend) = self.backend {
            entry["backend"] = json!({"linux_user_namespaces": backend.user_namespaces,
                "requires": list(backend.requires), "optional": list(backend.optional),
                "actions": [
                    {"name": "queue.add", "title": "Queue", "args_schema": "a.json",
                        "result_schema": "r.json", "session": "none"},
                    {"name": "queue.repair", "title": "Repair", "args_schema": "a.json",
                        "result_schema": "r.json", "session": "none", "cli": true, "page": false}]});
            zip["backend_sha256"] = json!(format!("{:02x}", backend.digest).repeat(32));
            entry["packages"] = json!({TARGET: zip});
            "tools"
        } else {
            entry["packages"] = json!({"any": zip});
            "tools"
        };
        let catalog = Catalog::parse_with_backends(
            &json!({"catalog_version": 2, "name": "Fixture",
                "published": "2026-11-24T00:00:00Z", array: [entry]})
            .to_string(),
        )
        .unwrap();
        catalog.entries().next().unwrap().1.clone()
    }
    fn manifest(self) -> PackageManifest {
        let mut text = format!(
            "manifest_version = 1\nid = {:?}\nname = {:?}\nversion = {:?}\nhost = \"^2\"\n",
            self.id, self.id, self.version
        );
        text += if self.kind == Plugin {
            "kind = \"plugin\"\nabi_version = 1\nruntime = \"process\"\n"
        } else {
            "kind = \"tool\"\n"
        };
        if self.kind == Plugin {
            text += &format!(
                "[[provides]]\nid = \"field:{}\"\nversion = {:?}\nschema = \"s.json\"\n",
                self.id, self.version
            );
        }
        let mut list = |table: &str, capabilities: Requires| {
            for (id, version) in capabilities {
                text += &format!("[[{table}]]\nid = {id:?}\nversion = {version:?}\n");
            }
        };
        list("requires", self.requires);
        list("optional", self.optional);
        if let Some(backend) = self.backend {
            list("backend.requires", backend.requires);
            list("backend.optional", backend.optional);
            text += "[backend]\nroot = \"backend\"\nabi_version = 1\n";
            text += &format!("[backend.targets.{TARGET}]\nlibrary = \"lib.so\"\n");
        }
        if self.kind == Tool {
            text += "[ui]\nroot = \"ui\"\n";
        }
        PackageManifest::parse_with_backends(&text).unwrap()
    }
    fn installed_backend(self) -> Option<InstalledBackend> {
        let backend = self.backend?;
        let digests = BackendDigests {
            backend_sha256: Sha256Digest([backend.digest; 32]),
            library_sha256: Sha256Digest([1; 32]),
        };
        let origin = BackendOrigin::Installed {
            source: self.source.into(),
            fixture: false,
        };
        Some(InstalledBackend {
            backend_sha256: digests.backend_sha256,
            library_sha256: digests.library_sha256,
            linux_user_namespaces: backend.user_namespaces,
            approval: backend.approved.then(|| digests.approval(self.id, origin)),
        })
    }
}

pub(super) fn identity(source: &str) -> SourceIdentity {
    SourceIdentity::parse(source).unwrap().identity
}

/// The plan for requesting `request` with `installed` present and `offered`
/// in the catalogs.
fn plan(installed: &[Package], offered: &[Package], request: Package) -> PlanView {
    plan_with(installed, offered, request, &[])
}

pub(super) fn plan_with(
    installed: &[Package],
    offered: &[Package],
    request: Package,
    chosen: &[Package],
) -> PlanView {
    pinned(installed, offered, request, chosen).view().clone()
}

/// What [`pinned`] is built with, for a confirmation.
pub(super) fn prerequisites() -> Prerequisites {
    Prerequisites {
        source_generation: 1,
        trust_generation: 1,
        private_generation: 1,
        credential_generation: 1,
        installed_generation: 1,
        limit_generation: 1,
        snapshot_fingerprint: [0; 32],
        application: "2.1.0".into(),
        target: TARGET.into(),
        max_package_bytes: 100,
    }
}

pub(super) fn pinned(
    installed: &[Package],
    offered: &[Package],
    request: Package,
    chosen: &[Package],
) -> PinnedPlan {
    let entries: Vec<_> = offered
        .iter()
        .map(|p| (p.kind, p.entry(), identity(p.source)))
        .collect();
    let candidates: Vec<_> = entries
        .iter()
        .enumerate()
        .map(|(order, (kind, entry, source))| Candidate {
            kind: *kind,
            entry,
            source,
            source_order: 0,
            catalog_order: order,
            trusted: false,
        })
        .collect();
    let manifests: Vec<_> = installed
        .iter()
        .map(|p| (p.manifest(), identity(p.source), p.installed_backend()))
        .collect();
    let installed: Vec<_> = manifests
        .iter()
        .map(|(manifest, source, backend)| Installed {
            manifest,
            source,
            backend: backend.as_ref(),
        })
        .collect();
    let chosen: Vec<_> = chosen.iter().map(|p| (p, identity(p.source))).collect();
    let chosen: Vec<_> = chosen
        .iter()
        .map(|(package, source)| Request {
            kind: package.kind,
            id: package.id,
            source,
        })
        .collect();
    build_with_optional(
        &Snapshot {
            candidates: &candidates,
            installed: &installed,
            builtins: &BuiltinProviders::default(),
            application: &Version::new(2, 1, 0),
            target: TARGET,
            max_package_bytes: 100,
        },
        &[Request {
            kind: request.kind,
            id: request.id,
            source: &identity(request.source),
        }],
        &chosen,
        &CurrentPolicy {
            generation: SourceGeneration(1),
            sources: &[],
        },
        prerequisites(),
    )
}

/// `(id, installed version, new version, reason)` in install order.
pub(super) type Row<'a> = (&'a str, Option<&'a str>, &'a str, Reason);
pub(super) fn rows(view: &PlanView) -> Vec<Row<'_>> {
    assert_eq!(view.errors, Vec::<String>::new());
    view.adds
        .iter()
        .map(|add| {
            (
                add.id.as_str(),
                add.installed_version.as_deref(),
                add.version.as_str(),
                add.reason,
            )
        })
        .collect()
}

const PROVIDER_1: Package = package(Plugin, "acme.maps", "1.0.0", &[]);
const TOOL_1: Package = package(Tool, "maps", "1.0.0", &[("field:acme.maps", "^1")]);
const PROVIDER_2: Package = package(Plugin, "acme.maps", "2.0.0", &[]);
const TOOL_2: Package = package(Tool, "maps", "2.0.0", &[("field:acme.maps", "^2")]);

#[test]
fn a_breaking_pair_updates_together_from_either_side() {
    let installed = [PROVIDER_1, TOOL_1];
    let offered = [PROVIDER_2, TOOL_2];
    assert_eq!(
        rows(&plan(&installed, &offered, TOOL_2)),
        [
            ("acme.maps", Some("1.0.0"), "2.0.0", Reason::Update),
            ("maps", Some("1.0.0"), "2.0.0", Reason::Requested),
        ]
    );
    let view = plan(&installed, &offered, PROVIDER_2);
    assert_eq!(
        rows(&view),
        [
            ("acme.maps", Some("1.0.0"), "2.0.0", Reason::Requested),
            ("maps", Some("1.0.0"), "2.0.0", Reason::Update),
        ]
    );
    // The review still asks for the native code's own approval.
    assert!(view.adds[0].needs_approval);
}

#[test]
fn a_new_tool_updates_its_installed_provider_and_that_providers_other_users() {
    // The new tool also brings a new dependency, which itself needs the
    // provider's new contract.
    let bridge = package(Plugin, "acme.bridge", "1.0.0", &[("field:acme.maps", "^2")]);
    let fresh = package(Tool, "fresh", "1.0.0", &[("field:acme.bridge", "^1")]);
    assert_eq!(
        rows(&plan(
            &[PROVIDER_1, TOOL_1],
            &[PROVIDER_2, TOOL_2, bridge, fresh],
            fresh
        )),
        [
            ("acme.maps", Some("1.0.0"), "2.0.0", Reason::Update),
            ("acme.bridge", None, "1.0.0", Reason::Dependency),
            ("fresh", None, "1.0.0", Reason::Requested),
            ("maps", Some("1.0.0"), "2.0.0", Reason::Update),
        ]
    );
}

#[test]
fn an_update_that_needs_nothing_else_stays_alone() {
    let compatible = package(Plugin, "acme.maps", "1.1.0", &[]);
    let tool = package(Tool, "maps", "1.0.1", &[("field:acme.maps", "^1")]);
    assert_eq!(
        rows(&plan(&[PROVIDER_1, TOOL_1], &[compatible, tool], tool)),
        [("maps", Some("1.0.0"), "1.0.1", Reason::Requested)]
    );
}

#[test]
fn only_a_newer_supported_version_from_the_same_source_is_added() {
    let installed = [PROVIDER_1, TOOL_1];
    let refused = |offered: &[Package], request| {
        let view = plan(&installed, offered, request);
        assert!(view.adds.is_empty(), "{view:?}");
        assert_eq!(view.errors.len(), 1, "{view:?}");
        view.errors[0].clone()
    };
    let foreign = Package {
        source: "other/catalog",
        ..PROVIDER_2
    };
    let error = refused(&[foreign, TOOL_2], TOOL_2);
    // The failure is about what the user asked for.
    assert!(error.contains("^2"), "{error}");
    let too_new = Package {
        host: "^3",
        ..PROVIDER_2
    };
    refused(&[too_new, TOOL_2], TOOL_2);
    // No published tool works with the new provider.
    refused(&[PROVIDER_2, TOOL_1], PROVIDER_2);
    // An older release that would satisfy the request is never a downgrade.
    let old_tool = package(Tool, "legacy", "1.0.0", &[("field:acme.maps", "^0.9")]);
    let old_provider = package(Plugin, "acme.maps", "0.9.0", &[]);
    refused(&[old_provider, old_tool], old_tool);
}

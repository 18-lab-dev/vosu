//! One review covers a tool's page and its native backend, and the approval of
//! the backend outlives every page-only update (tool-backends "Approval").
use super::update_tests::{Backend, Package, package, pinned, plan_with, prerequisites, rows};
use super::*;
use crate::catalog::{
    approvals::{Approval, BackendArtifact},
    trust::TrustTier,
};
use crate::plugin::approval::Sha256Digest;
use serde_json::{Value, json};
use std::sync::Mutex;
use vosu_plugin_api::manifest::PackageKind::{Plugin, Tool};

const OFFICIAL: &str = "18-lab-dev/vosu-tools";
const LIBRARY: Package = package(Plugin, "acme.lazer-library", "1.0.0", &[]);
const BACKEND: Backend = Backend {
    digest: 0xa1,
    requires: &[],
    optional: &[("field:acme.lazer-library", "^1")],
    user_namespaces: false,
    approved: true,
};
const STUDIO: Package = Package {
    optional: &[("field:acme.play", "^1"), ("field:acme.skin", "^1")],
    backend: Some(BACKEND),
    ..package(Tool, "studio", "1.0.0", &[])
};
/// Only the page differs: version, permissions, and so the package's hash.
const PAGE_UPDATE: Package = Package {
    version: "1.1.0",
    optional: &[("field:acme.skin", "^2"), ("field:acme.pp", "^1")],
    ..STUDIO
};
const NATIVE_UPDATE: Package = Package {
    version: "1.2.0",
    backend: Some(Backend {
        digest: 0xb2,
        ..BACKEND
    }),
    ..STUDIO
};

#[derive(Default)]
struct Executor(Mutex<Vec<Approval>>);
impl CatalogExecutor for Executor {
    fn start(&self, operation: CatalogOperation) -> Result<(), String> {
        self.0
            .lock()
            .unwrap()
            .extend(operation.confirmed().unwrap().approvals.iter().cloned());
        operation.finish(Ok(()));
        Ok(())
    }
}
/// The exact approvals one confirmation hands to the installer.
fn confirm(plan: PinnedPlan, approve: &[&str]) -> Result<Vec<Approval>, PlanError> {
    let registry = PlanRegistry::new();
    let view = registry.insert(plan).unwrap();
    let approve: Vec<String> = approve.iter().map(|id| (*id).to_owned()).collect();
    let executor = Executor::default();
    registry.confirm(&view.plan_id, &approve, prerequisites, &executor)?;
    Ok(executor.0.into_inner().unwrap())
}

#[test]
fn one_review_shows_the_page_the_backend_and_the_page_actions() {
    let view = plan_with(&[], &[STUDIO], STUDIO, &[]);
    assert_eq!(view.errors, Vec::<String>::new());
    assert_eq!(
        json!(view.adds),
        json!([{"id":"studio","kind":"tool","source":"acme/catalog","version":"1.0.0",
            "reason":"requested","native":true,"trust":"user","runtime":"process",
            "needs_approval":true,"requires_internal_paths":false,
            "page_permissions":[
                {"id":"field:acme.play","version":"^1","optional":true},
                {"id":"field:acme.skin","version":"^1","optional":true}],
            "backend":{"changed":true,
                "permissions":[
                    {"id":"field:acme.lazer-library","version":"^1","optional":true}],
                "page_actions":[{"name":"queue.add","title":"Queue"}]}}])
    );
}

#[test]
fn the_one_approval_names_the_exact_backend_and_not_the_package() {
    let plan = pinned(&[], &[STUDIO], STUDIO, &[]);
    let other = pinned(&[], &[NATIVE_UPDATE], NATIVE_UPDATE, &[]);
    assert_ne!(plan.fingerprint(), other.fingerprint());
    assert_eq!(
        confirm(pinned(&[], &[STUDIO], STUDIO, &[]), &[]),
        Err(PlanError::InvalidApprovals)
    );
    assert_eq!(
        confirm(plan, &["studio"]),
        Ok(vec![Approval::Backend(BackendArtifact {
            tool: "studio".into(),
            source: super::update_tests::identity("acme/catalog"),
            backend_sha256: Sha256Digest([0xa1; 32]),
        })])
    );
}

#[test]
fn a_page_only_update_needs_no_approval_and_lists_what_its_page_gains_and_loses() {
    let plan = pinned(&[STUDIO], &[PAGE_UPDATE], PAGE_UPDATE, &[]);
    let add = &plan.view().adds[0];
    assert_eq!(add.installed_version.as_deref(), Some("1.0.0"));
    assert!(add.native && !add.needs_approval);
    assert!(!add.backend.as_ref().unwrap().changed);
    let permission = |id: &str, version: &str| json!({"id":id,"version":version,"optional":true});
    assert_eq!(
        json!(add.page_permission_changes),
        json!([
            {"before":permission("field:acme.skin", "^1"),"after":permission("field:acme.skin", "^2")},
            {"before":Value::Null,"after":permission("field:acme.pp", "^1")},
            {"before":permission("field:acme.play", "^1"),"after":Value::Null},
        ])
    );
    // Confirming is enough, and there is nothing to approve.
    assert_eq!(confirm(plan, &[]), Ok(Vec::new()));
    let plan = pinned(&[STUDIO], &[PAGE_UPDATE], PAGE_UPDATE, &[]);
    assert_eq!(confirm(plan, &["studio"]), Err(PlanError::InvalidApprovals));
}

#[test]
fn a_web_only_tool_shows_page_changes_without_any_native_review() {
    let old = Package {
        backend: None,
        ..STUDIO
    };
    let new = Package {
        backend: None,
        ..PAGE_UPDATE
    };
    let add = &plan_with(&[old], &[new], new, &[]).adds[0];
    assert_eq!(add.page_permission_changes.len(), 3);
    assert!(!add.native && add.backend.is_none() && add.page_permissions.is_empty());
    // A first install and an update that keeps every permission show none.
    for installed in [&[][..], &[old][..]] {
        let same = Package {
            version: "1.0.1",
            ..old
        };
        let add = &plan_with(installed, &[same], same, &[]).adds[0];
        assert!(add.page_permission_changes.is_empty());
    }
}

#[test]
fn other_native_code_asks_again_and_so_does_an_older_one() {
    let unapproved = Package {
        backend: Some(Backend {
            approved: false,
            ..BACKEND
        }),
        ..STUDIO
    };
    for (what, installed, offered, changed) in [
        ("changed backend", STUDIO, NATIVE_UPDATE, true),
        // One approval per tool: the newer backend's replaced the older's.
        ("older backend", NATIVE_UPDATE, PAGE_UPDATE, true),
        ("never approved", unapproved, PAGE_UPDATE, false),
    ] {
        let add = &plan_with(&[installed], &[offered], offered, &[]).adds[0];
        assert!(add.needs_approval, "{what}");
        assert_eq!(add.backend.as_ref().unwrap().changed, changed, "{what}");
    }
}

#[test]
fn only_user_namespaces_need_approval_from_an_official_source() {
    let official = Package {
        source: OFFICIAL,
        ..STUDIO
    };
    let add = &plan_with(&[], &[official], official, &[]).adds[0];
    assert_eq!(add.trust, Some(TrustTier::Official));
    assert!(add.native && !add.needs_approval);
    let namespaces = Package {
        backend: Some(Backend {
            user_namespaces: true,
            ..BACKEND
        }),
        ..official
    };
    let add = &plan_with(&[], &[namespaces], namespaces, &[]).adds[0];
    assert!(add.linux_user_namespaces);
    assert_eq!(add.needs_approval, cfg!(target_os = "linux"));
    // That approval is bound to the same digest, so it is kept the same way.
    let update = Package {
        version: "1.1.0",
        ..namespaces
    };
    assert!(!plan_with(&[namespaces], &[update], update, &[]).adds[0].needs_approval);
}

#[test]
fn an_optional_provider_of_the_backend_is_offered_and_can_be_chosen() {
    let view = plan_with(&[], &[STUDIO, LIBRARY], STUDIO, &[]);
    assert_eq!(
        json!(view.optional),
        json!([{"id":"acme.lazer-library","name":"acme.lazer-library","description":null,
            "source":"acme/catalog","version":"1.0.0","used_by":["studio"],
            "capabilities":["field:acme.lazer-library"]}])
    );
    let view = plan_with(&[], &[STUDIO, LIBRARY], STUDIO, &[LIBRARY]);
    assert_eq!(
        rows(&view),
        [
            ("acme.lazer-library", None, "1.0.0", Reason::Optional),
            ("studio", None, "1.0.0", Reason::Requested),
        ]
    );
    assert!(view.adds.iter().all(|add| add.needs_approval));
}

#[test]
fn only_the_backend_discloses_internal_paths() {
    let backend = Package {
        backend: Some(Backend {
            requires: &[("field:vosu.osu.internal.paths", "^1")],
            ..BACKEND
        }),
        ..STUDIO
    };
    let osu = package(Plugin, "vosu.osu", "1.0.0", &[]);
    let view = plan_with(&[], &[backend, osu], backend, &[]);
    assert_eq!(view.errors, Vec::<String>::new());
    let disclosed: Vec<_> = view
        .adds
        .iter()
        .map(|add| (add.id.as_str(), add.requires_internal_paths))
        .collect();
    assert_eq!(disclosed, [("vosu.osu", false), ("studio", true)]);
}

#[test]
fn a_provider_and_the_backend_that_needs_it_update_together() {
    let needs = |version, range| Package {
        version,
        backend: Some(Backend {
            requires: range,
            optional: &[],
            ..BACKEND
        }),
        ..STUDIO
    };
    let old = needs("1.0.0", &[("field:acme.lazer-library", "^1")]);
    let new = needs("2.0.0", &[("field:acme.lazer-library", "^2")]);
    let library = Package {
        version: "2.0.0",
        ..LIBRARY
    };
    for (request, reasons) in [
        (new, [Reason::Update, Reason::Requested]),
        (library, [Reason::Requested, Reason::Update]),
    ] {
        assert_eq!(
            rows(&plan_with(&[LIBRARY, old], &[library, new], request, &[])),
            [
                ("acme.lazer-library", Some("1.0.0"), "2.0.0", reasons[0]),
                ("studio", Some("1.0.0"), "2.0.0", reasons[1]),
            ]
        );
    }
}

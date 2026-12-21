//! Optional providers are offered in a plan, off by default, and only ever
//! installed by an explicit choice (catalog-v2 "Install plan").
use super::update_tests::{Package, identity, package, plan_with, rows};
use super::*;
use vosu_plugin_api::manifest::PackageKind::{Plugin, Tool};

const LIBRARY: Package = package(Plugin, "acme.library", "1.0.0", &[]);
const STUDIO_PLUGIN: Package = Package {
    optional: &[("field:acme.library", "^1"), ("field:acme.absent", "^1")],
    ..package(Plugin, "acme.studio", "1.0.0", &[])
};
const STUDIO: Package = package(Tool, "studio", "1.0.0", &[("field:acme.studio", "^1")]);
const OFFERED: [Package; 3] = [LIBRARY, STUDIO_PLUGIN, STUDIO];

fn offers(view: &PlanView) -> Vec<(&str, &str, Vec<&str>, Vec<&str>)> {
    view.optional
        .iter()
        .map(|offer| {
            (
                offer.id.as_str(),
                offer.source.as_str(),
                offer.used_by.iter().map(String::as_str).collect(),
                offer.capabilities.iter().map(String::as_str).collect(),
            )
        })
        .collect()
}

#[test]
fn an_optional_provider_is_offered_but_not_added() {
    let view = plan_with(&[], &OFFERED, STUDIO, &[]);
    assert_eq!(
        rows(&view),
        [
            ("acme.studio", None, "1.0.0", Reason::Dependency),
            ("studio", None, "1.0.0", Reason::Requested),
        ]
    );
    // The dependency's option counts too; what no source has is not offered.
    assert_eq!(
        offers(&view),
        [(
            "acme.library",
            "acme/catalog",
            vec!["acme.studio"],
            vec!["field:acme.library"]
        )]
    );
}

#[test]
fn a_chosen_option_joins_the_same_reviewed_plan_with_what_it_needs() {
    let base = package(Plugin, "acme.base", "1.0.0", &[]);
    let library = Package {
        requires: &[("field:acme.base", "^1")],
        ..LIBRARY
    };
    let view = plan_with(
        &[],
        &[library, STUDIO_PLUGIN, STUDIO, base],
        STUDIO,
        &[library],
    );
    assert_eq!(
        rows(&view),
        [
            ("acme.base", None, "1.0.0", Reason::Dependency),
            ("acme.library", None, "1.0.0", Reason::Optional),
            ("acme.studio", None, "1.0.0", Reason::Dependency),
            ("studio", None, "1.0.0", Reason::Requested),
        ]
    );
    assert!(view.adds.iter().all(|add| add.needs_approval == add.native));
    assert!(view.optional.is_empty());
}

#[test]
fn only_installable_missing_providers_are_offered_official_first() {
    // Already installed: used as it is, nothing to offer.
    assert!(
        plan_with(&[LIBRARY], &OFFERED, STUDIO, &[])
            .optional
            .is_empty()
    );
    // An incompatible installed version is not replaced by an option.
    let old = package(Plugin, "acme.library", "0.9.0", &[]);
    assert!(plan_with(&[old], &OFFERED, STUDIO, &[]).optional.is_empty());
    let too_big = Package {
        size: 101,
        ..LIBRARY
    };
    assert!(
        plan_with(&[], &[too_big, STUDIO_PLUGIN, STUDIO], STUDIO, &[])
            .optional
            .is_empty()
    );
    let official = Package {
        source: "18-lab-dev/vosu-tools",
        ..LIBRARY
    };
    let view = plan_with(
        &[],
        &[LIBRARY, STUDIO_PLUGIN, STUDIO, official],
        STUDIO,
        &[],
    );
    assert_eq!(view.optional.len(), 1);
    assert_eq!(view.optional[0].source, identity("18-lab-dev/vosu-tools"));
}

#[test]
fn the_option_list_cannot_smuggle_in_an_unrelated_package() {
    let other = package(Plugin, "acme.other", "1.0.0", &[]);
    let offered = [LIBRARY, STUDIO_PLUGIN, STUDIO, other];
    for (installed, chosen) in [(&[][..], other), (&[LIBRARY][..], LIBRARY)] {
        let view = plan_with(installed, &offered, STUDIO, &[chosen]);
        assert_eq!(
            view.errors,
            [format!(
                "{} is not an optional extra of this plan",
                chosen.id
            )]
        );
        assert!(view.adds.is_empty() && view.optional.is_empty());
    }
}

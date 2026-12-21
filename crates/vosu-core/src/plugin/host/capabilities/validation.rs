//! Owned snapshot of live provider identities, cached by topology generation.
use std::sync::{Arc, atomic::Ordering};

use vosu_plugin_api::manifest::{
    Capability, HostSupport, NamespaceIndex, NamespaceRevision, PackageKind, PackageManifest,
    Registration, SchemaProvenance, ValidationContext, ValidationError,
};

#[derive(Clone, Debug)]
pub struct ProviderRegistration {
    pub id: String,
    pub official: bool,
    pub builtin: bool,
    pub replaces: Vec<String>,
    pub revision: Option<semver::Version>,
}

/// A validated package identity copied from the current host/source inventory.
#[derive(Clone, Debug)]
pub struct PackageRegistration {
    pub kind: PackageKind,
    pub id: String,
    pub source: String,
    pub replaces: Vec<String>,
}

impl PackageRegistration {
    pub fn new(package: &PackageManifest, source: &str) -> Self {
        Self {
            kind: package.kind(),
            id: package.fields().id.to_owned(),
            source: source.to_owned(),
            replaces: package.fields().replaces.to_vec(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ValidationSnapshot {
    pub providers: Vec<ProviderRegistration>,
    pub core_revisions: Vec<(String, semver::Version)>,
    pub packages: Vec<PackageRegistration>,
}

/// Whether `registration` can own its namespace on its own: a plugin id that
/// is valid, not reserved, outside every core namespace and, for a `vosu.`
/// id, from an official source. Collisions with other registrations are not
/// considered.
pub fn owns_valid_namespace(registration: &Registration<'_>) -> bool {
    registration.kind != PackageKind::Plugin
        || core_namespace_index()
            .insert(registration.id, registration.official)
            .is_ok()
}

/// Keeps, in order, every registration that can own its namespace beside the
/// ones kept before it. A plugin registration that fails
/// [`owns_valid_namespace`] or overlaps an earlier kept one is left out, so one
/// bad local, development or installed package never fails validation for
/// every other package that shares the context. The left-out package still
/// fails its own validation (its id is checked with its own officialness), so
/// it is refused alone, and it never reserves a namespace for anyone else.
/// Callers order trusted registrations (live, bundled) first.
pub fn admitted_registrations<'a>(
    registrations: impl IntoIterator<Item = Registration<'a>>,
) -> Vec<Registration<'a>> {
    let mut index = core_namespace_index();
    registrations
        .into_iter()
        .filter(|registration| {
            registration.kind != PackageKind::Plugin
                || index.insert(registration.id, registration.official).is_ok()
        })
        .collect()
}

fn core_namespace_index<'a>() -> NamespaceIndex<'a> {
    NamespaceIndex::new(&[]).expect("an index of only the core namespaces is always valid")
}

impl ValidationSnapshot {
    pub fn validate(
        &self,
        package: &PackageManifest,
        application_version: &semver::Version,
        source: &str,
        official: bool,
    ) -> Result<HostSupport, ValidationError> {
        let registrations = admitted_registrations(
            self.providers
                .iter()
                .map(|provider| Registration {
                    kind: PackageKind::Plugin,
                    id: &provider.id,
                    source: if provider.builtin {
                        "bundled"
                    } else {
                        "development"
                    },
                    official: provider.official,
                    builtin: provider.builtin,
                    replaces: &provider.replaces,
                })
                .chain(self.packages.iter().map(|package| Registration {
                    kind: package.kind,
                    id: &package.id,
                    source: &package.source,
                    official: false,
                    builtin: false,
                    replaces: &package.replaces,
                })),
        );
        let revisions: Vec<_> = self
            .core_revisions
            .iter()
            .map(|(namespace, version)| NamespaceRevision {
                namespace,
                version: version.clone(),
                provenance: SchemaProvenance::TrustedBundled,
            })
            .chain(self.providers.iter().filter_map(|provider| {
                provider.revision.as_ref().map(|version| NamespaceRevision {
                    namespace: &provider.id,
                    version: version.clone(),
                    provenance: if provider.builtin {
                        SchemaProvenance::TrustedBundled
                    } else {
                        SchemaProvenance::ThirdParty
                    },
                })
            }))
            .collect();
        package.validate()?;
        let mut index = NamespaceIndex::new(&registrations)?;
        if package.kind() == PackageKind::Plugin {
            index.insert(package.fields().id, official)?;
        }
        let context = ValidationContext {
            application_version,
            source,
            official,
            registrations: &registrations,
            namespace_revisions: &revisions,
        };
        let mut kept_optional_indices = Vec::new();
        let mut has_absent_optional = false;
        for (i, cap) in package.fields().optional.iter().enumerate() {
            if is_absent_non_core_optional(cap, &index) {
                has_absent_optional = true;
            } else {
                kept_optional_indices.push(i);
            }
        }
        if !has_absent_optional {
            return package.validate_context(&context);
        }
        let mut filtered = package.clone();
        filter_optional_entries(&mut filtered, &kept_optional_indices);
        filtered
            .validate_context(&context)
            .map_err(|error| remap_optional_pointer(error, &kept_optional_indices))
    }
}

fn is_absent_non_core_optional(cap: &Capability, index: &NamespaceIndex<'_>) -> bool {
    let Some((prefix, suffix)) = cap.id.split_once(':') else {
        return false;
    };
    let suffix = match (prefix, suffix) {
        ("game", _) => return false,
        ("resource", "chart.file" | "chart.audio" | "chart.background" | "chart.set" | "skin") => {
            return false;
        }
        ("field" | "resource" | "action", s) => s,
        _ => return false,
    };
    // `NamespaceIndex` includes all `CORE_NAMESPACES` plus every registered
    // provider (and the plugin's own id). Only an optional capability whose
    // non-core provider is not currently registered resolves to `None`.
    index.resolve(suffix).is_none()
}

fn filter_optional_entries(package: &mut PackageManifest, kept_indices: &[usize]) {
    let optional = match package {
        PackageManifest::Plugin(plugin) => &mut plugin.optional,
        PackageManifest::Tool(tool) => &mut tool.shared.optional,
        PackageManifest::Overlay(overlay) => &mut overlay.shared.optional,
    };
    let retained: Vec<Capability> = kept_indices
        .iter()
        .map(|&index| optional[index].clone())
        .collect();
    *optional = retained;
}

fn remap_optional_pointer(mut error: ValidationError, kept_indices: &[usize]) -> ValidationError {
    if let Some(rest) = error.pointer.strip_prefix("/optional/")
        && let Some((idx_str, tail)) = rest.split_once('/')
        && let Ok(filtered_idx) = idx_str.parse::<usize>()
        && let Some(&original_idx) = kept_indices.get(filtered_idx)
    {
        error.pointer = format!("/optional/{original_idx}/{tail}");
    }
    error
}

impl super::PluginHost {
    /// Monotonic generation bumped on every live instance transition and every
    /// schema-registry write.
    pub fn validation_generation(&self) -> u64 {
        self.topology_generation.load(Ordering::Acquire)
    }

    /// Returns a cached live validation snapshot for the current topology.
    /// Lock order: `validation_cache` is a leaf lock, never held across
    /// `instances` or `state.registry`.
    pub fn validation_snapshot_shared(&self) -> Arc<ValidationSnapshot> {
        let before = self.validation_generation();
        {
            let cache = self
                .validation_cache
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if let Some((generation, snapshot)) = cache.as_ref()
                && *generation == before
            {
                return Arc::clone(snapshot);
            }
        }
        let snapshot = Arc::new(self.build_validation_snapshot());
        let after = self.validation_generation();
        if after == before {
            let mut cache = self
                .validation_cache
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if cache
                .as_ref()
                .is_none_or(|(generation, _)| *generation < after)
            {
                *cache = Some((after, Arc::clone(&snapshot)));
            }
        }
        snapshot
    }

    pub fn validation_snapshot(&self) -> ValidationSnapshot {
        (*self.validation_snapshot_shared()).clone()
    }

    fn build_validation_snapshot(&self) -> ValidationSnapshot {
        let providers = self
            .instances
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter_map(|slot| match slot {
                super::InstanceSlot::Live(entry) => Some(ProviderRegistration {
                    id: entry.plugin_id.clone(),
                    official: entry.publisher.official,
                    builtin: entry.publisher.bundled,
                    replaces: entry.replaces.clone(),
                    revision: entry
                        .capabilities
                        .iter()
                        .find(|cap| cap.id.strip_prefix("field:") == Some(entry.plugin_id.as_str()))
                        .map(|cap| cap.version.clone()),
                }),
                _ => None,
            })
            .collect();
        let registry = self
            .state
            .registry
            .read()
            .unwrap_or_else(|p| p.into_inner());
        let core_revisions = crate::state::schema::CORE_NAMESPACES
            .iter()
            .filter_map(|namespace| {
                registry
                    .get(namespace)
                    .map(|schema| ((*namespace).to_owned(), schema.version.clone()))
            })
            .collect();
        ValidationSnapshot {
            providers,
            core_revisions,
            packages: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::PluginInstanceId;
    use crate::plugin::{BundledPlugin, load_bundled};
    use vosu_plugin_testkit::publisher;

    const MANIFEST: &str = r#"
kind = 'plugin'
manifest_version = 1
id = 'test.validation.cache'
name = 'Validation cache test'
version = '1.0.0'
host = '>=2.0.0-alpha.1, <3.0.0'
abi_version = 1
runtime = 'in-process'
"#;

    #[test]
    fn snapshot_cache_reuses_arc_until_live_instance_changes() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _enter = rt.enter();
        let (dir, host) = super::super::super::tests::test_host(rt.handle().clone());

        let gen0 = host.validation_generation();
        let snap0 = host.validation_snapshot_shared();
        let snap0_again = host.validation_snapshot_shared();
        assert!(Arc::ptr_eq(&snap0, &snap0_again));
        assert!(snap0.providers.is_empty());

        let _events = publisher::register("test.validation.cache");
        let loaded = load_bundled(
            &semver::Version::parse("2.0.0-alpha.1").unwrap(),
            &snap0,
            &[BundledPlugin {
                manifest: MANIFEST,
                settings_schema: None,
                namespace_schemas: &[],
                action_schemas: &[],
                vtable: publisher::vosu_plugin_vtable,
            }],
        )
        .unwrap();
        let id = PluginInstanceId::new(98_701);
        host.create_instance(id, &loaded[0], dir.path().to_path_buf(), None)
            .unwrap();

        let gen1 = host.validation_generation();
        assert!(gen1 > gen0);
        let snap1 = host.validation_snapshot_shared();
        let snap1_again = host.validation_snapshot_shared();
        assert!(Arc::ptr_eq(&snap1, &snap1_again));
        assert!(!Arc::ptr_eq(&snap0, &snap1));
        assert_eq!(snap1.providers.len(), 1);
        assert_eq!(snap1.providers[0].id, "test.validation.cache");

        host.teardown_instance(id).unwrap();
        let gen2 = host.validation_generation();
        assert!(gen2 > gen1);
        let snap2 = host.validation_snapshot_shared();
        assert!(snap2.providers.is_empty());
        host.destroy_all(std::time::Duration::from_secs(5));
    }

    #[test]
    fn absent_non_core_optional_capability_validates_for_plugins_and_tools() {
        let app_version = semver::Version::parse("2.0.0-alpha.2").unwrap();
        let snapshot = ValidationSnapshot::default();

        let plugin = PackageManifest::parse(
            r#"
kind = 'plugin'
manifest_version = 1
id = 'test.optional.consumer'
name = 'Optional consumer'
version = '1.0.0'
host = '>=2.0.0-alpha.1, <3.0.0'
abi_version = 1
runtime = 'in-process'

[[optional]]
id = 'action:test.absent.provider.import'
version = '^1.0.0'
"#,
        )
        .unwrap();
        assert_eq!(
            snapshot
                .validate(&plugin, &app_version, "development", false)
                .unwrap(),
            HostSupport::Supported
        );

        let tool = PackageManifest::parse(
            r#"
kind = 'tool'
manifest_version = 1
id = 'optional-tool'
name = 'Optional tool'
version = '1.0.0'
host = '>=2.0.0-alpha.1, <3.0.0'

[ui]
root = 'ui'

[[optional]]
id = 'field:test.absent.provider'
version = '^1.0.0'
"#,
        )
        .unwrap();
        assert_eq!(
            snapshot
                .validate(&tool, &app_version, "tools", false)
                .unwrap(),
            HostSupport::Supported
        );
    }

    #[test]
    fn core_namespace_violation_and_missing_requires_still_fail_validation() {
        let app_version = semver::Version::parse("2.0.0-alpha.2").unwrap();
        let snapshot = ValidationSnapshot::default();

        // Core namespace action in [[optional]] (even after an absent non-core optional) must fail
        // with the original pointer preserved.
        let core_violation = PackageManifest::parse(
            r#"
kind = 'plugin'
manifest_version = 1
id = 'test.optional.badcore'
name = 'Bad core optional'
version = '1.0.0'
host = '>=2.0.0-alpha.1, <3.0.0'
abi_version = 1
runtime = 'in-process'

[[optional]]
id = 'action:test.absent.provider.run'
version = '^1.0.0'

[[optional]]
id = 'action:vosu.play.illegal'
version = '^1.0.0'
"#,
        )
        .unwrap();
        let err = snapshot
            .validate(&core_violation, &app_version, "development", false)
            .unwrap_err();
        assert_eq!(err.rule, "manifest.capability-owner");
        assert_eq!(err.pointer, "/optional/1/id");

        // Missing non-core [[requires]] still fails with manifest.unknown-namespace.
        let missing_req = PackageManifest::parse(
            r#"
kind = 'plugin'
manifest_version = 1
id = 'test.requires.missing'
name = 'Missing requires'
version = '1.0.0'
host = '>=2.0.0-alpha.1, <3.0.0'
abi_version = 1
runtime = 'in-process'

[[requires]]
id = 'action:test.absent.provider.run'
version = '^1.0.0'
"#,
        )
        .unwrap();
        let err = snapshot
            .validate(&missing_req, &app_version, "development", false)
            .unwrap_err();
        assert_eq!(err.rule, "manifest.unknown-namespace");
        assert_eq!(err.pointer, "/requires/0/id");
    }

    #[test]
    fn one_inadmissible_provider_fails_only_its_own_validation() {
        let app_version = semver::Version::parse("2.0.0-alpha.2").unwrap();
        let provider = |id: &str, official: bool| ProviderRegistration {
            id: id.to_owned(),
            official,
            builtin: official,
            replaces: Vec::new(),
            revision: None,
        };
        let snapshot = ValidationSnapshot {
            providers: vec![
                provider("vosu.osu", true),
                provider("vosu.tools.x", false),
                provider("acme.game", false),
                provider("acme.game.child", false),
            ],
            ..ValidationSnapshot::default()
        };
        let package = |id: &str| {
            PackageManifest::parse(&format!(
                "kind = 'plugin'\nmanifest_version = 1\nid = '{id}'\nname = 'P'\nversion = '1.0.0'\nhost = '>=2.0.0-alpha.1, <3.0.0'\nabi_version = 1\nruntime = 'in-process'\n"
            ))
            .unwrap()
        };
        for (id, official) in [
            ("vosu.osu", true),
            ("acme.game", false),
            ("other.plugin", false),
            ("vosu.tools.x", true),
        ] {
            assert_eq!(
                snapshot
                    .validate(&package(id), &app_version, "development", official)
                    .unwrap(),
                HostSupport::Supported,
                "{id}"
            );
        }
        for id in ["vosu.tools.x", "acme.game.child"] {
            let error = snapshot
                .validate(&package(id), &app_version, "development", false)
                .unwrap_err();
            assert_eq!(error.rule, "manifest.namespace", "{id}");
            assert_eq!(error.pointer, "/id", "{id}");
        }
    }
}

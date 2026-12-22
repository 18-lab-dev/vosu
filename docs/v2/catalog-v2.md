---
type: Contract
title: "Catalog v2"
description: "Manifest capability fields, catalog-v2.json format, the install resolver, and catalog sources for vosu 2.0."
---

# Catalog v2

This spec covers the 2.0 ecosystem contract: the capability fields every plugin,
tool, and overlay manifest declares; `catalog-v2.json`; the install resolver;
catalog sources and credentials; and the 1.x-to-2.0 transition. It extends
[ADR 0022](../decisions/0022-install-resolver-and-2-0-transition.md) and
[ADR 0023](../decisions/0023-authenticated-catalog-sources.md); their context
and alternatives are not repeated here. The 1.x tool protocol
([docs/tools/protocol.md](../tools/protocol.md)) and `src/tools/manifest.rs`,
`src/tools/catalog.rs`, `src/tools/catalog_sources.rs` are the baseline this
spec changes; differences from 1.x are called out explicitly.

Plugin ABI runtime fields (`abi_version`, `runtime`, `concurrent_dispatch`,
`settings_schema`, `[targets.*]`, `[match]`, `root_slots`, and
`[[resource_kinds]]`), the process matcher's matching semantics, and
everything else a plugin implements against the C ABI are defined in
`docs/v2/plugin-abi.md`; this spec references them by name without
redefining them, and owns the unified `manifest.toml` format every package
kind uses (below), including its shared fields and `manifest_version`. Field
semantics are defined in `docs/v2/state-schema.md`; action invocation (the
HTTP route, session header, and authorization) is defined in
`docs/v2/api-v1.md`. The shared [naming contract](naming.md) (plugin ids, capability ids,
namespaces, sessions) is normative for every identifier in this document.

## Capability fields (plugin, tool, and overlay manifests)

Every plugin, tool, and overlay manifest carries three optional array-of-tables
fields, using capability ids from the [naming contract](naming.md) (`field:…`, `resource:…`,
`action:…`, `game:…`):

```toml
[[provides]]
id = "field:vosu.osu"              # a bare namespace id covers the whole namespace
version = "1.3.0"                  # the owning namespace's schema version, not the plugin's own release
schema = "schemas/vosu.osu.schema.json"  # required for a whole-namespace `field:` entry naming the plugin's own namespace (D7); path inside this package

[[requires]]
id = "field:vosu.play.combo"
version = "^1.0.0"                 # semver requirement the provider's `provides` version must satisfy

[[optional]]
id = "resource:chart.background"
version = "^1.0.0"
```

- **`provides`**: only a plugin manifest may declare it. A tool or overlay
  manifest with a non-empty `provides` is invalid. A plugin may provide
  several capabilities, each independently versioned:
  - For a `field:` id, `version` must equal the owning namespace's current
    schema version (`docs/v2/state-schema.md`; every namespace schema starts
    at `1.0.0`, additive amendments bump it from there — `vosu.osu` is
    `1.3.0` in `2.0.0-alpha.1`) — a field's shape, not the plugin release that
    happens to implement it, is what a requirer actually depends on. A
    plugin cannot publish a namespace at a version its own build doesn't
    match the corresponding schema revision for. A whole-namespace entry
    for a plugin's **own** namespace (never a core namespace, which is
    always a built-in provider, below) additionally carries
    `schema = "<path>"` (D7), a path inside the plugin package to that
    namespace's own `*.schema.json`. Core consumes only a bounded profile
    of it: at most 256 KiB of file size, at most 32 levels of JSON
    structural nesting, `$ref` resolved only within the schema itself or to
    core's `common-defs` by a fixed id, and `x-sampling-lane` as the only
    annotation keyword core reads from it — core never validates a publish
    against a third-party schema at runtime, and an `x-visibility`
    annotation in a third-party schema is rejected at schema load (D2
    reserves it to `vosu.osu`'s own `/internal` key only, nowhere else, in
    any schema). The schema's own namespace is its top-level `title`
    (matched verbatim against this `provides` id's full namespace, not
    `$id`, which stays a stable documentation URL independent of which
    plugin ships the schema); a mismatch is a manifest validation error.
    `catalog-v2.json` mirrors the schema's `version` and its extracted lane
    table (below) for an **installed or catalogued** namespace schema, so
    the resolver and core's demand compiler — a hand-written lane walker
    over that mirrored table, not a general JSON Schema evaluator — can
    plan without downloading the package; a **bundled** namespace schema
    (core's own, or a bundled game plugin's) is compiled in and read
    directly, never through the catalog mirror, since there is no catalog
    entry for a bundled plugin (below). A `field:` entry naming a leaf path
    rather than a whole namespace carries no `schema` field.
  - For an `action:` id, `version` is the plugin's own chosen version for
    that action and must equal the matching `[[actions]]` entry's `version`
    (below).
  - For a `resource:` id naming a plugin's own kind
    (`resource:<plugin-id>.<kind>`), `version` is the plugin's own chosen
    version for that resource kind. For a `resource:` id naming a core kind
    (`resource:chart.file`, `chart.audio`, `chart.background`, `chart.set`,
    or `skin`), `version` is pinned to the owning namespace's schema version
    (`vosu.chart` or `vosu.skin`), exactly as for `field:` ids; a plugin must
    not list a core kind in its own `provides` at all (see "Built-in
    providers" below).
  - For a `game:` id, `version` must be the literal string `"*"` (see
    "Game capabilities" below); game support is a presence check, not a
    version negotiation.
- **`requires`** and **`optional`**: any manifest kind may declare them. An id
  must not appear in both lists of the same manifest. A plugin must not
  require or optionally depend on a capability id that falls under its own
  `provides` namespace (no self-dependency); depending on a different
  plugin's namespace, or on a core-owned namespace such as `field:vosu.play`,
  is ordinary and common. Core-owned namespaces and bundled plugins' own
  capabilities are always resolvable without installing anything (see
  "Built-in providers" below); a game plugin needs no `requires` entry at all
  to have most of its session's `vosu.client` fields filled: core fills
  `session`, `pid`, `focused`, and `plugin` itself from session discovery,
  and the game plugin fills `game`, `variant`, `name`, and `version` through
  its own `SESSION_IDENTIFY` message (`docs/v2/plugin-abi.md`), neither of
  which is a `provides`/`requires` declaration. A **tool's or overlay's**
  `requires`/`optional` must not name `field:vosu.osu.internal` or a
  descendant of it — that grant exists only for a plugin's own ABI reads
  (`docs/v2/state-schema.md`'s `internal` carve-out, D2); declaring it in a
  tool or overlay manifest is a manifest validation error, since a
  dashboard-granted tool session can never reach it anyway (API v1 always
  strips it).
- `version` in `requires`/`optional` is a semver requirement string
  (`semver::VersionReq` syntax, matching 1.x's `Requirement.version`), except
  for a `game:` id, whose requirement must be the literal string `"*"`.
- An id with an unrecognized capability prefix, or a malformed semver/semver
  requirement, is a manifest validation error (same rejection style as 1.x
  `Manifest::parse`/`Catalog::validate`).
- A tool's `requires`/`optional` list is also its permission surface: it may
  invoke only `action:` ids present there, after they resolve to an installed
  provider, through the action routes `docs/v2/api-v1.md` defines
  (session-scoped and session-less, authorized
  by the dashboard-minted tool session that spec names). There is no separate
  "actions it invokes" list; declaring the capability *is* declaring the
  intent to call it. Overlays never invoke actions
  ([ADR 0019](../decisions/0019-plugin-runtime-and-trust.md)): an overlay
  manifest with any `action:` id in `requires`/`optional` is invalid, and may
  depend only on `field:`/`resource:` ids.

**A4 adapter grants (2026-11-24).** The three bundled adapter manifests declare
the common namespace fields they actually consume as well as osu! fields:
`vosu.client`, `vosu.status`, `vosu.chart`, `vosu.play`, and `vosu.skin`
are not implied by `field:vosu.osu`. Path echoes require the explicit
`field:vosu.osu.internal.paths` subtree grant (or narrower descendants).
Chart-byte consumers require `field:vosu.chart.resources.file` and
`resource:chart.file`; a reference field grant alone is not byte authority.
Use the owning schema's version for each requirement. Approved source additions
ship with their producers in osu! schema 1.3.0, not ahead of them in manifests.
No corresponding overlay/tool private grant is added. See the
[adapter surface contract](adapter-surfaces.md#identity-and-authorization).

### Capability coverage

A provided id satisfies a required id when they are equal, or when the
required id is the provided id plus one or more further dotted segments (the
provided id is an ancestor path of the required one, in the same namespace):
`field:vosu.osu` (a bare namespace) satisfies `field:vosu.osu.play.pp.current`,
and `field:acme.game` satisfies `field:acme.game.combo`. The reverse never
holds: a `provides` entry for a leaf path does not satisfy a `requires`/
`optional` entry naming an ancestor of it, since the resolver cannot assume a
plugin publishes everything beneath a path it only partially declared. The
same rule applies to `resource:` and `action:` ids, though in practice those
are published one capability per concrete kind/action rather than as a
covering namespace.

### Unknown providers

A capability may name a plugin that vosu knows from nowhere: not bundled, not
installed and in no enabled catalog. That never invalidates a catalog, and it
concerns only the entry that names it:

- **`optional`:** the capability is unavailable. The package installs and runs
  without it, and its dependencies list the capability as missing. When a
  plugin that provides it appears later, the ordinary rules apply.
- **`requires`:** only that entry can't be installed. Its plan has no `adds` and
  names the missing capability in `errors`, for example `my-tool needs
  action:vosu.example.run ^1, and no enabled catalog source provides it`. A
  local package like that is `blocked` until the plugin is there.

The same holds for the two lists of a tool's `[backend]`. Everything else stays
an error for the whole catalog: a `provides` entry in an unknown namespace, a
wrong path in a known one, and a `vosu.` plugin id from a source that isn't
official. Naming an unknown `vosu.` plugin therefore gives nobody a claim to
its id.

The package checker follows the same rule for `optional`. For `requires` it
still needs the provider in its registry context, so a publisher notices a
missing or misspelled one.

### Namespace and kind parsing

Plugin ids are 2–4 dotted segments, so a `field:`/`action:`/`resource:` id's
namespace boundary is ambiguous from the string alone. The resolver parses it
by the **longest registered namespace** — a core-owned namespace
(`vosu.client`, `vosu.status`, `vosu.chart`, `vosu.play`, `vosu.skin`, the
reserved `vosu.sessions`, below) or a bundled/installed/catalogued plugin id,
across every enabled source — that is a prefix of the capability id's path;
everything after that prefix is the field path, action name, or resource
kind. A plugin id that extends another already-registered plugin id (for
example `a.b.c` when `a.b` is already bundled, installed, or catalogued) is
rejected at install time and at catalog validation time, since it would make
this parse ambiguous. A plugin id that equals or extends any core-owned
namespace (`vosu.client`, `vosu.status`, `vosu.chart`, `vosu.play`,
`vosu.skin`, `vosu.sessions`) is always rejected, from any source. Beyond
that, a plugin id starting with the segment `vosu` is rejected only from a
non-official source — the [naming contract](naming.md) reserves the `vosu.` prefix to
core and official plugins — and is accepted from an official source.

Resource kinds are one segment, `[a-z0-9][a-z0-9-]{0,31}`. The names `file`,
`audio`, `background`, `set`, and `skin` are reserved for the core kinds
(`chart.file`, `chart.audio`, `chart.background`, `chart.set`, `skin`). A
plugin's `[[resource_kinds]]` entry (`docs/v2/plugin-abi.md`) may use one of
these reserved names: doing so declares that this plugin fills the matching
*core* kind for its matched sessions and bounds that core kind's MIME
families for this plugin, exactly as `covers` declares common-field coverage
(below) — it does not create a new capability and never appears in
`provides`. A `[[resource_kinds]]` entry using any other name declares the
plugin's *own* kind, published as `resource:<plugin-id>.<kind>` in `provides`;
the reserved names are forbidden only there, as the name of a plugin's own
kind, since that would collide with the matching core kind's meaning. A
plugin id must not start with the segment `chart` or `skin` either, so a
`resource:` id stays unambiguous: `resource:chart.background` is always the
core kind,
`resource:<plugin-id>.<kind>` is always that plugin's own kind. A bare kind
name (as written in `[[resource_kinds]]`) carries no plugin-id prefix; the
`resource:` capability id is the only place that prefix (or its absence, for
a core kind) appears.

The pseudo-namespace `vosu.sessions` is reserved for session lifecycle
events delivered to a subscribing plugin (`docs/v2/plugin-abi.md`'s
`VOSU_OP_STATE_SUBSCRIBE` session-events use); it is never a plugin id, a
published data namespace, or a `field:`/`resource:`/`action:` capability —
no manifest, schema, or catalog entry may use it as such.

### Game capabilities

`game:<game-id>` ids use the grammar `^[a-z][a-z0-9-]{0,31}$` (matching the
`game` field of `vosu.client`, `docs/v2/schemas/vosu.client.schema.json`).
Every `provides`/`requires`/`optional` entry for a `game:` id uses the
literal version `"*"`; a `game:` entry with any other version string is a
validation error.

## Package manifest v2 (`manifest.toml`)

Every plugin, tool, and overlay package is `manifest.toml` at its package
root (an overlay package also has `index.html` at the root); it replaces
1.x's `tool.toml` with one format shared by every package kind. `metadata.txt`
remains read-only legacy input: still read for an overlay with no
`manifest.toml` (an existing 1.x install, or an overlay from the upstream
community catalog), never extended with new fields; when both are present,
`manifest.toml` wins and `metadata.txt` is ignored. `settings.json` stays
its own separate file, unchanged from 1.x.

### Shared fields

```toml
manifest_version = 1              # required; this host accepts only 1
kind = "plugin"                   # required; "plugin" | "tool" | "overlay"
id = "vosu.osu"                   # grammar depends on `kind`, below
name = "osu!"                     # required, display name
version = "2.0.0"                 # required, semver: this package's own release version
description = "…"                 # optional
author = "18-LAB"                 # optional
homepage = "https://…"            # optional
icon = "icon.svg"                 # optional, path inside the package root
banner = "banner.webp"            # optional, path inside the package root
host = ">=2.0.0, <3.0.0"          # required; semver requirement on the running vosu version
replaces = []                     # optional, default []; grammar matches `id`'s grammar for this kind

# [[provides]] (kind = "plugin" only) / [[requires]] / [[optional]]: "Capability fields" above.
```

- `manifest_version` is the `manifest.toml` *format*'s own version, shared
  by every kind; it is unrelated to a plugin's ABI major version
  (`abi_version`, below) or to any package's own `version`.
- `host` is matched against the daemon application version, not the independent
  SDK or ABI version. Alpha packages must explicitly include the prerelease,
  for example `host = ">=2.0.0-alpha.1, <3.0.0"` for this alpha. A stable-only
  range such as `>=2.0.0` does not match `2.0.0-alpha.1`. **A8.5 (adopted
  2026-11-24):** for stable `2.0.0` releases, bundled and official manifests
  and catalogs default to `host = ">=2.0.0, <3.0.0"`, retaining
  alpha-compatible ranges only where the owner explicitly requests them;
  validate every range with the shared M6a `semver::VersionReq` predicates,
  not blanket string replacement. SDK `vosu-plugin-api` `1.0.0` is versioned
  and gated independently (major = ABI major 1) and does not bump with the
  application version; `manifest_version`, `catalog_version`, schema versions,
  and action/provides versions change only when their own contracts change.
- `kind` selects which of the per-kind sections below apply; a field from a
  section that does not apply to the declared `kind` is a manifest
  validation error (for example `[ui]` on `kind = "plugin"`, or `runtime` on
  `kind = "tool"`).
- `id` uses the naming-contract plugin id grammar (dotted, 2–4 segments) for
  `kind = "plugin"`, and the unchanged 1.x tool/overlay id grammar
  (`^[a-z0-9][a-z0-9-]{0,31}$`) for `kind = "tool"` or `kind = "overlay"`.
  `name`, `version`, `description`, `author`, `homepage`, `icon`, `banner`
  have the same meaning and validation for every kind, matching the 1.x tool
  manifest's identically-named fields (`docs/tools/protocol.md`). A plugin
  `id` must not extend, or be extended by, another registered plugin id or
  core-owned namespace (see "Namespace and kind parsing" above); tool and
  overlay ids have no such cross-registration rule, as in 1.x.
- `host` is the same `semver::VersionReq` field `catalog-v2.json` mirrors
  per entry (below); a package's own manifest and its catalog entry must
  agree.
- `replaces` is a list of former ids this package's current `id` supersedes:
  for `kind = "plugin"`, validated with the plugin-id grammar; for
  `kind = "tool"`/`kind = "overlay"`, validated with the 1.x tool-id
  grammar. In every case: not the package's own id, no duplicate or
  ambiguous claim, and never naming another current id of the same kind
  from the same source. A package cannot replace one of a different kind.
- `provides` is valid only for `kind = "plugin"`; a non-empty `provides` on
  `kind = "tool"` or `kind = "overlay"` is invalid (see "Capability fields"
  above).

#### M6a validation contract (approved 2026-11-24)

The M6a Q1–Q7 clarifications are adopted, not pending recommendations:

- Declaration lists reject duplicate capability ids within `provides`,
  `requires` and `optional`, and duplicate action names, resource-kind names,
  root slots and `covers` strings. Unknown fields and cross-kind fields are
  errors; a future extension requires an explicit format-contract change.
- V2 overlay resolution is exactly two integers, each in `1..=16384`.
  This restriction does not change legacy metadata parsing.
- A plugin is a game plugin iff its `provides` contains a `game:` capability.
  `[match]` is required iff it is a game plugin.
- Own-namespace leaf provides require an own whole-namespace declaration
  with its schema asset; all own field versions equal that declaration.
  Foreign leaf provides require the authoritative namespace revision in
  supplied built-in/official context and must equal it. Missing authoritative
  revision is an error. Foreign whole-namespace provides remain forbidden.
- Context supplies exact official identities and every enabled-source,
  bundled and installed registration. Prefix collisions are symmetric and
  segment-delimited; seeing the same identity installed and catalogued is
  not a collision. Source-local replaces checks remain per kind.

Validation separates intrinsic document validity, contextual validity, host
support and asset-backed mirror verification. A well-formed host mismatch
is unsupported, not malformed. The application version is injected, never
the SDK package version. M6b reuses SDK capability coverage and semver
candidate-conjunction predicates; graph traversal, source selection, trust,
network acquisition and installation remain M6b/M7-owned.

The SDK cutover interface is `manifest::PackageManifest` with typed
`PluginManifest`, `ToolManifest` and `OverlayManifest` views.
`parse`/`validate` check intrinsic rules; `validate_context` consumes an
explicit `ValidationContext` and returns host support separately.
`ValidationError` carries a stable rule id and document pointer.
Ordered declaration vectors remain ordered for mirror comparison.

**2026-11-26 ([ADR 0025](../decisions/0025-linux-plugin-user-namespaces.md)).**
Only a process plugin can declare `[runtime.linux] user_namespaces = true`;
it uses `[runtime] mode = "process"` instead of the scalar runtime key.
See [plugin ABI §8](plugin-abi.md#8-manifesttoml-runtime-fields-for-kind--plugin)
for the exact TOML and validation rules. This option does not change the
manifest or catalog format version.

The SDK namespace compiler accepts caller-supplied bytes, expected namespace
and provide version, trusted common-definition bytes and explicit schema
provenance. Its output contains namespace/version, canonical
`(pointer,lane,activity)` contributions, required top-level fields and
visibility metadata. The catalog comparison accepts a validated package, catalog
entry and loaded schema metadata, and fails if schema bytes/metadata are
absent; catalog-only checks never attest package equivalence. It compares
all genuinely mirrored metadata, including requirement order, but not
package-local art paths against remote URLs or an invented catalog UI.

### Offline packaging schemas

The committed Draft 2020-12 schemas are
[`manifest.schema.json`](schemas/manifest.schema.json) and
[`catalog-v2.schema.json`](schemas/catalog-v2.schema.json).
They are self-contained: every `$ref` is a document-local fragment, and
their fixed HTTPS `$id` values are identifiers, not retrieval instructions.
Use an offline Draft 2020-12 validator; no network access is necessary.
For manifests, first parse `manifest.toml` and project its data model to JSON,
then validate that JSON against the manifest schema. Do not validate raw TOML
text as JSON. Omitted arrays default to empty; tool UI entry defaults to
`index.html`. Schema `default` annotations document defaults, not mutations.
Manifest optional fields are omitted, not JSON null. Catalog metadata and
art fields may be null; cross-kind fields remain forbidden even when null.

These schemas check packaging structure, required fields, kind discrimination,
integer bounds, enums and lexical identifier/path/URL/hash shapes. They are
not complete semantic validators. The SDK remains authoritative for semver
requirements and prerelease rules, registered namespace boundaries, official
source identity, cross-entry uniqueness/replacement claims, capability ownership,
action/provide and namespace-version correspondence, Rust regex syntax, UTF-8
byte lengths (JSON Schema lengths count Unicode characters), canonical lane
tables and asset-backed manifest/catalog equality. A schema pass grants no
permissions, host support, download safety or installation approval.
In particular, catalog `published` is an informational string, not a required
date-time format assertion.

The workspace's `tests/sdk/packaging_schema.rs` corpus (root-owned since S0,
because the schemas are not part of the published SDK package) projects TOML to
JSON and separates
shape-invalid rows (both validators reject) from SDK-only semantic rejections
(structural acceptance is expected). Run offline parity with:

```sh
cargo test --locked --test sdk manifest_schema
cargo test --locked --test sdk catalog_schema
```

Ecosystem packaging scripts may consume these committed files without running
vosu; full publisher/install validation must still use the SDK and actual
schema assets. No external ecosystem repository is changed by these schemas.

The integrated M6a corpus records 266 paired rejection controls and 38 literal
semver truth rows. See [outcome and evidence](../testing/verification.md#m6a-outcome-and-evidence)
for observed Linux commands, the consumer migration ledger and native Windows
commands explicitly marked **pending**. Structural parity does not establish
native filesystem behavior, complete package equality or an installation gate.

#### Package checker (AF.10)

Approved 2026-11-24. Publishers without a vosu checkout run the SDK's own
validation through `vosu-package-check`, an example binary of the published
`vosu-plugin-api` crate built only on the SDK's existing manifest, namespace
and catalog APIs; it is not a second validator, a daemon dependency or a
user demo. S0 delivers it; it is installed from the registry at the pinned
SDK version. To validate a plugin declaring `[runtime.linux]`, pin
`1.0.0-alpha.3` or later: older checkers reject the table form. This is
independent of the host application version used for `--host-version`.

```sh
cargo install --locked --version "$SDK_VERSION" vosu-plugin-api --example vosu-package-check --root "$RUN_ROOT/sdk-tools"
vosu-package-check --catalog "$DIST/catalog-v2.json" --packages-root "$DIST/extracted" \
  --host-version "$HOST_VERSION" --source "$OFFICIAL_SOURCE" --registry-context "$REGISTRY_CONTEXT"
```

A tool with a [backend](tool-backends.md) needs `1.0.0-alpha.4` or later,
which is not published yet. For each of its targets the checker computes the
backend digest from the extracted package and compares it with the entry's
`backend_sha256`. A link, a special file or a name that is not portable
anywhere in the backend folder fails. To get the value for the catalog, a
publisher's script runs:

```sh
vosu-package-check --backend-digest "$DIST/extracted/tools/<id>/<T>" --target <T>
```

It prints the digest and nothing else. It does not validate the rest of the
package.

It reads already-extracted package roots (each repository's scripts keep
download, archive-safety and extraction), the explicit application version,
the exact source identity and a registration-context file whose format S0
defines from `ValidationContext`. It runs intrinsic, contextual, host-support
and asset-backed mirror validation for every entry, fails on any error or on
missing schema bytes, and prints nonzero package, action and schema-asset
counts plus every target artifact it checked. A pass grants no trust: a
`vosu.` plugin id validates only with an exact official `--source`.

S0 fixed the layout and context format. The package for catalog entry `id`
and target `T` (a native triple or `any`) is read from
`<packages-root>/<plugins|tools|overlays>/<id>/<T>/`; every package-relative
path must be a portable relative path of real directories and a real final
file (no `..`, symlink or reparse point). The registry context is format 1
JSON with exactly these keys:

```json
{
  "format": 1,
  "official_sources": ["18-lab-dev/vosu-tools"],
  "registrations": [{"kind": "plugin", "id": "vosu.osu", "source": "bundled",
                     "official": true, "builtin": true, "replaces": []}],
  "namespace_revisions": [{"namespace": "vosu.osu", "version": "1.3.0",
                           "provenance": "trusted-bundled"}],
  "common_defs_schema": {"$defs": {}}
}
```

`--source` is official only when it equals one `official_sources` entry
exactly; then every catalog id is checked as official and namespace schemas
compile with official provenance. `registrations` and `namespace_revisions`
map field for field onto `Registration`/`NamespaceRevision`
(`provenance`: `third-party`, `official` or `trusted-bundled`), and
`common_defs_schema` is the host release's `common-defs.schema.json`. The
library, settings schema and action schemas of each plugin or tool backend
target must exist in the package. Action schemas compile through the SDK's
bounded-profile compiler (`manifest::action_schema`), the settings schema
parses through
`manifest::settings::SettingsSchema::parse`, and every package path, byte
bound and portable-name rule comes from `manifest::files`; vosu's installer
and plugin loader call the same functions, so the checker cannot pass a
package the host refuses for those reasons. Archive-level checks (published
size/SHA-256, ZIP entry count, expanded size and case-fold collisions) need
the archive and stay with the publisher's packaging. The exit status is 0 on a pass, 1 on a validation failure and 2 on
a usage error.

### `kind = "plugin"`

Runtime fields — `abi_version`, `runtime`, `concurrent_dispatch`,
`settings_schema`, `[targets.*]`, `[match]`, `root_slots`, and
`[[resource_kinds]]` — are defined in `docs/v2/plugin-abi.md` and not
repeated here. This spec additionally defines, for `kind = "plugin"` only,
`covers` and `[[actions]]`:

```toml
kind = "plugin"
# … shared fields above …

covers = ["field:vosu.play.combo", "field:vosu.chart.title"]  # optional, default []; common-namespace field: ids this plugin fills

[[actions]]
name = "beatmap.import"           # dot-segments, each [a-z0-9][a-z0-9-]{0,31}; full id is action:<plugin-id>.<name>
version = "1.0.0"                 # must equal the matching `provides` entry for action:<plugin-id>.<name>
title = "Import beatmap"          # display name shown in install plans and tool permission prompts
args_schema = "schemas/beatmap-import-args.schema.json"     # path inside the plugin package
result_schema = "schemas/beatmap-import-result.schema.json" # path inside the plugin package
session = "required"              # "required" | "optional" | "none": which action routes accept it
cli = true                        # also exposed as `vosux <plugin-id> beatmap.import [json-args]`
```

- `covers` lists the common-namespace `field:` ids (core namespaces only —
  `vosu.client`, `vosu.status`, `vosu.chart`, `vosu.play`, `vosu.skin`) that
  this plugin actually fills for its matched sessions. A plugin's own
  namespace needs no `covers` entry: it is already covered by `provides`.
  `docs/v2/plugin-abi.md` references this declaration to refuse publishing an
  undeclared field, and `docs/v2/state-schema.md` references it for
  namespace/field omission; neither redefines it. A `covers` id outside a
  core namespace, or one under a namespace this plugin's own `provides`
  already lists, is a manifest validation error.
- Coverage matching: a `covers` entry covers that field and every field
  below it (the ancestor rule of "Capability coverage"), except
  `field:vosu.chart.resources` and `field:vosu.skin.tree` and everything
  below them, which only reserved-name `[[resource_kinds]]` entries cover: an
  entry named `file`, `audio`, `background`, or `set` covers
  `field:vosu.chart.resources.<kind>`, and a `skin` entry covers
  `field:vosu.skin.tree`. A `covers` id that names one of those fields or a
  descendant is a manifest validation error. Both kinds of declaration count
  toward a common namespace's presence (`docs/v2/state-schema.md`). The
  dashboard's "works with" list for an overlay or tool is the set of game
  plugins (bundled, installed, or catalogued) whose coverage includes every
  common-namespace `field:` and core `resource:` id it requires, and that
  themselves provide every `game:` id and every `field:`/`resource:` id in
  their own namespace that it requires.
- Every `action:<plugin-id>.<name>` entry in `provides` has exactly one
  `[[actions]]` entry with that `name`, and vice versa; their `version`
  fields are equal. A `provides` action entry with no matching `[[actions]]`
  entry, or an `[[actions]]` entry with no matching `provides` entry, is a
  manifest validation error.
- `session` controls which action routes `docs/v2/api-v1.md` accepts for it:
  `"required"` means `{id|active}` must resolve to an attached session,
  `"optional"` means the call is valid with or without one, `"none"` means
  the action takes no session at all (a utility action a tool or another
  plugin calls independent of any attached client).
- `cli: true` (default `false`) additionally exposes the action as
  `vosux <plugin-id> <name> [json-args]` through the native loopback broker
  credential (`docs/v2/api-v1.md`'s broker-credential authorization applies
  unchanged); this is how [ADR 0019](../decisions/0019-plugin-runtime-and-trust.md)'s
  "tool command lines become commands that plugins provide" is implemented.
  `cli: false` exposes the action only to tools and other plugins.

#### Bounded action-schema profile (A3)

Argument and result assets are confined relative package paths, loaded and
compiled once at plugin load. A schema is a JSON boolean or object. The complete
runtime keyword set is:

- `type`: one JSON type (`null`, `boolean`, `object`, `array`, `number`,
  `integer`, `string`) or a nonempty duplicate-free array of those types;
- `properties`, `required`, `additionalProperties` (boolean or schema);
  absent `additionalProperties` means true, absent `required` means none;
- `items` (one schema, not tuple syntax), `minItems`, `maxItems`;
- `enum` (nonempty, JSON-deep-distinct values), `const`;
- `minimum`, `maximum`, `exclusiveMinimum`, `exclusiveMaximum` (finite numbers);
- `minLength`, `maxLength` (Unicode scalar counts, not UTF-8 bytes);
- `$defs` and `$ref`, with references restricted to RFC 6901 fragments into
  this same document's `$defs` (no network, files, anchors or dynamic refs).

Nonnegative integer bounds are required for lengths/counts; invalid types,
duplicate `required` names, empty type/enum sets, unresolved references and
cycles fail plugin load. Standard JSON Schema type applicability applies:
e.g. `properties` alone does not require an object; integer includes a number
with no fractional part. Enum/const use JSON value equality (numeric 1 and 1.0
are equal). Bounds may describe an empty set without being a malformed schema.
`$ref` is compiled with its supported sibling constraints, not silently used
instead of them. All constraints present must hold.

Only `$schema` (2020-12), `$id`, `title`, `description`, `default`, `examples`,
`deprecated`, `readOnly`, `writeOnly` and `$comment` are permitted annotations;
they never change validation, base URI resolution or input values. Every other
keyword is rejected at load, including `format`, `pattern`, `allOf`, `anyOf`,
`oneOf`, `not`, conditionals, tuple/contains/uniqueItems, patternProperties and
unevaluated keywords. Never silently ignore unsupported validation.

Per schema asset: at most 256 KiB UTF-8, nesting depth 32, 4,096 schema nodes
and 65,536 compiled nodes after local-reference expansion; at most 32 nested
reference traversals. Per value: nesting depth 32, at most 65,536 visited value
nodes and 1,048,576 validation work units. A unit is one schema-node evaluation,
one enum/const deep-comparison node, one visited property/item, or one scanned
Unicode scalar; meter all these, including failed candidates. Exhaustion is a
validation error, never unchecked acceptance. These are centralized constants;
compile rejects expansion overflow. ABI/HTTP byte caps still apply independently.
Errors include schema/instance pointers, not raw sensitive values.

Core uses no runtime `jsonschema`; dev-only offline `jsonschema` is the
differential oracle for this profile. Invalid arguments fail before job creation
with 400 `invalid_arguments`; invalid successful output becomes terminal
`failed/invalid_result` (also for plugin calls). Core invocation policy defaults
to 30 seconds; there is no manifest timeout field.

#### Beatmap import action (A3)

`vosu.osu.beatmap.import` is version `1.0.0`, `session="required"`, `cli=true`.
Its argument is exactly `{"sourcePath": "<absolute host-native .osz path>"}`;
no additional properties. This is an existing regular local source archive,
not a destination, URL, upload or resource id.

Its result is exactly one of
`{"client":"stable","disposition":"queued","refreshRequired":true}` or
`{"client":"lazer","disposition":"submitted","refreshRequired":false}`.
These are application invariants as well as schema constraints; the bounded
profile need not implement union combinators to express them.

Open and validate the source once, retaining that validated representation to
handoff. Bound compressed/expanded bytes and entry count; reject malformed ZIPs,
CRC failures, traversal, absolute/prefixed names and archives without valid chart
entries. Stable stages into the selected client's Songs directory, syncs and
commits without overwrite; F5/restart remains game-owned. Lazer hands off to
the selected attached client's executable/IPC context, never a globally guessed
installation. No direct database/file-store writes, shell commands, automatic
downloads or arbitrary writable destinations. Cancel before commit/handoff
leaves no destination artifact; after that boundary success may win. Success
means queued/submitted, not completed game installation. Error/result text
avoids unnecessary source/destination path disclosure. Workers are owned,
cancelled and joined/reaped, never abandoned or self-joined.

#### Overlay query action

Added 2026-11-26. `vosu.overlayhost.overlays.query` is version `1.0.0`,
`session = "none"`, `cli = false`, declared by the `vosu.overlayhost`
manifest with `schemas/overlays-query.args.json` and
`schemas/overlays-query.result.json`. It replaces, for plugins only, the 1.x
`/tools/_host/v1/overlays` listing that A7.2 deleted, so a plugin no longer
needs its own overlay-folder setting.

- **Callers.** Core routes it only to a plugin whose manifest names
  `action:vosu.overlayhost.overlays.query` in `requires` or `optional`
  ([plugin ABI §6.12](plugin-abi.md#612-cross-plugin-state-reads-and-calls)
  `ACTION_CALL`); any other plugin gets `permission_denied` from core
  and never reaches the host. The host itself answers only
  `caller.kind = "plugin"`: a tool or `vosux` invocation fails with
  `permission_denied`, so no browser tool or command line can list overlays.
- **Arguments.** `{"after"?: string, "limit"?: integer}`, no other
  properties. `limit` is 1–50, default 20; `after` (1–4,096 characters) is
  the previous page's `next`.
- **Result.** `{"origin": string|null, "overlays": [entry…], "next":
  string|null}`, at most 50 entries ordered by folder id, starting after
  `after` (exclusive). `next` names the last entry when more follow and is
  `null` on the last page. A page also stops once its entries reach 256 KiB
  of JSON, so it always fits the ABI frame.
- **`origin`** (added 2026-11-26) is the base URL core actually serves
  overlays on, `scheme://host:port` with no trailing slash
  (`http://127.0.0.1:24050`): the overlay listener's effective bound
  address, the same value dashboard pages receive as `overlayOrigin`
  without a request `Host` (a wildcard bind such as `0.0.0.0` or `::`
  reports loopback). A plugin resolves each entry's `entry` against it and
  never takes the overlay URL from a browser. It is read on every call, so
  after a network Apply rebinds the listener the next answer reports the
  new origin; a rebind that fails keeps reporting the address still being
  served. It is `null` whenever the overlay listener has no bound address
  (before it first binds, and after it stops); core never substitutes the
  configured address then.
- Each entry is exactly `{"id", "name", "entry", "version", "settings"}`:
  - `id`: the overlay folder relative to the overlay root, `/`-separated
    for a nested folder;
  - `name`: the dashboard nickname if set, else the package's own name;
  - `entry`: the origin-relative page URL on the overlay listener with each
    folder segment percent-encoded (`/my%20hud/`);
  - `version`: the `manifest.toml` or `metadata.txt` version, `null` for a
    folder that only has `index.html`;
  - `settings`: the values the overlay receives for the active profile
    (saved, else the schema default, number and checkbox coerced) for
    exactly the keys its current settings schema declares, minus every
    `password` and `header` key; a key any `password` setting declares is
    omitted even when another setting reuses it. `{}` for a nested folder
    (no settings store); `null` when the settings cannot be read or encode
    to more than 32 KiB of JSON.
- **Never included:** an absolute or root-relative filesystem path, a
  `password` value, a broken overlay (one the dashboard shows as an error
  card), an alias, or anything from the community catalog.
- **Freshness.** Every call rescans the overlay root, so installs,
  downloads and deletes show in the next call. Nothing is cached and no
  event is published.
- **Errors.** `unavailable` while overlay storage is not composed yet,
  `busy` past 16 queued queries, `query_failed` when the overlay root
  cannot be walked (fixed message, no path), `invalid_arguments` and
  `unknown_action`. The host answers from one worker thread; dispatch only
  enqueues. A query runs to completion: `ACTION_CANCEL` is accepted and
  ignored ([plugin ABI §6.8](plugin-abi.md#68-actions)).

#### Bundled host manifests (A7)

Frozen 2026-11-24 for M7 (D0, O0, T0; I0 embeds them). The three hosts are
bundled `kind = "plugin"` packages registered in `BUNDLED` (D13). Each
manifest has `manifest_version = 1`, `version` equal to the vosu package
version, `host = ">=<that version>, <3.0.0"`, `abi_version = 1` and
`runtime = "in-process"`, exactly like the bundled adapters:

| `id` | `name` (D10: describes what it serves) | `provides` / `requires` / `optional` / `[[actions]]` / `[[resource_kinds]]` | `settings_schema` |
| --- | --- | --- | --- |
| `vosu.dashboard` | `Dashboard pages` | none | none |
| `vosu.overlayhost` | `Overlay hosting and commands` | `provides` and `[[actions]]` for `action:vosu.overlayhost.overlays.query` only ([Overlay query action](#overlay-query-action), 2026-11-26) | `settings.schema.json` with exactly one `text` setting, `static_folder_path` (A7.1-OR) |
| `vosu.toolhost` | `Web tool hosting` | none | none |

None of them declares a field, resource or game capability, and only
`vosu.overlayhost` declares an action, the read-only overlay query above. So
the resolver offers a host only as that action's provider, and no host gains
state, resource or write authority through its manifest. Their HTTP
authority is only their exact `vosu-surface` registrations. A bundled host
manifest that requests `process` stays invalid (A5). When the dashboard is
off, `vosu.dashboard` is still validated and registered, but no instance is
created (A7.3).

### `kind = "tool"`

**2026-12-21 ([ADR 0029](../decisions/0029-tool-backends.md)).** A tool may
also carry a private native `[backend]`. [Tool backends](tool-backends.md) is
the contract for that section, its catalog mirror and `backend_sha256`. The
rest of this section is about the web part, which every tool has.

A tool without a backend is web code only
([ADR 0019](../decisions/0019-plugin-runtime-and-trust.md)): its only additional
section is `[ui]`. There is no `[service]`, `[cli]`, `[api]`, or `[permissions]`
in a v2 tool manifest. A3/MM/R9 permits the existing legacy `tool.toml` loader
only during M3 through M7's replacement: prefer `manifest.toml` when present,
and never fall back if it is invalid. Parse v2 identity/UI and
`requires`/`optional`, resolving only currently loaded installed providers and
versions (no installer/network resolver). Legacy tools receive no plugin-action
grants from legacy permissions. Each action/job request rechecks its exact live
launch session, enabled/trusted status and resolved capability. Revocation never
transfers job ownership to another launch/tab. M7 removes this exception; see
[First-start migration](#first-start-migration-from-1x).

**M7 (A7.2).** Core's tool registry loads only `manifest.toml` with `kind = "tool"`.
A directory with only `tool.toml` is never parsed for execution, never run,
and never served. It is listed with `status: "disabled"` and
`status_detail: "needs-2.0-update"`, and enabling it is refused. Its files,
settings, trust record and data stay untouched for M8's one-time migration;
M7 writes no migration marker. Core owns the per-tool enabled, trust and
settings state and the launch authority
([API v1 "Tool launch sessions"](api-v1.md#tool-launch-sessions-a72)); the tool
host only serves the UI, art, `_settings` and the bridge.

```toml
kind = "tool"
# … shared fields above …

[ui]                              # required; a tool with no UI is an overlay or a plugin
root = "web"
entry = "index.html"              # default "index.html"

[[requires]]
id = "field:acme.game"
version = "^1.0.0"

[[optional]]
id = "field:vosu.osu.play.pp.current"
version = "^1.0.0"
```

`settings.json`, `icon`/`banner` serving, and the overlay-origin static rules
are unchanged from 1.x (`docs/tools/protocol.md`). `[[requires]]`/`[[optional]]`
replace `[api].read`/`[api].write`/`[[requires]]` (1.x plugin-identified) and
`[permissions].host`: a tool's dashboard-granted session now scopes strictly
to the capability ids it declared, resolved to the providers the resolver
chose, rather than to a fixed host-permission vocabulary (`docs/v2/api-v1.md`
defines the session header and route). The install plan (below) shows these
as the permissions a tool is requesting. The example above requires a
catalog-installed plugin's capability (triggering a dependency install, see
"Install plan" below) and optionally reads a built-in capability that needs
no install at all (see "Built-in providers" below).

### `kind = "overlay"`

The only additional field is `resolution` (optional `[width, height]`).
`requires`/`optional` may contain only `field:`/`resource:` ids (above);
`provides` is always empty (shared rule above). Overlays never invoke
actions (above), so no `action:` id may appear in `requires`/`optional`.

```toml
kind = "overlay"
# … shared fields above …
resolution = [400, 150]           # optional [width, height]

[[requires]]
id = "field:acme.game.combo"
version = "^1.0.0"

[[optional]]
id = "field:vosu.play.combo"
version = "^1.0.0"
```

The example above requires one leaf field of a catalog plugin's namespace,
satisfied by that plugin's whole-namespace `provides` entry per "Capability
coverage" above.

## `catalog-v2.json`

```json
{
  "catalog_version": 2,
  "name": "Example catalog",
  "published": "2026-11-21T00:00:00Z",
  "plugins": [{
    "id": "acme.game",
    "name": "Acme game plugin",
    "version": "1.0.0",
    "description": "…",
    "author": "Acme",
    "homepage": "https://…",
    "icon_url": "https://…",
    "banner_url": "https://…",
    "host": ">=2.0.0, <3.0.0",
    "runtime": "process",
    "provides": [
      { "id": "field:acme.game", "version": "1.0.0", "schema_version": "1.0.0", "lanes": [{ "pointer": "/combo", "lane": "regular", "activity": "gameplay" }] },
      { "id": "game:acme-game", "version": "*" },
      { "id": "action:acme.game.song.import", "version": "1.0.0" }
    ],
    "requires": [],
    "optional": [],
    "actions": [{
      "name": "song.import",
      "version": "1.0.0",
      "title": "Import song",
      "args_schema": "schemas/song-import-args.schema.json",
      "result_schema": "schemas/song-import-result.schema.json",
      "session": "required",
      "cli": true
    }],
    "resource_kinds": [{
      "kind": "replay",
      "tree": false,
      "families": ["chart-text"]
    }],
    "covers": ["field:vosu.play.combo"],
    "replaces": [],
    "matcher": {
      "process_names": ["AcmeGame.exe", "acme-game"],
      "process_path_patterns": [],
      "command_line_patterns": [],
      "comm_hints": [],
      "linux_name_contains": []
    },
    "packages": {
      "x86_64-unknown-linux-gnu": {
        "url": "https://example.org/releases/v1.0.0/vosu-plugin-acme-game-1.0.0-x86_64-unknown-linux-gnu.zip",
        "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "size": 12345
      },
      "x86_64-pc-windows-msvc": {
        "url": "https://example.org/releases/v1.0.0/vosu-plugin-acme-game-1.0.0-x86_64-pc-windows-msvc.zip",
        "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "size": 12345
      }
    }
  }],
  "tools": [{
    "id": "skill-tracker",
    "name": "Skill Tracker",
    "version": "0.1.0",
    "description": "…",
    "author": "…",
    "homepage": null,
    "icon_url": null,
    "banner_url": null,
    "host": ">=2.0.0, <3.0.0",
    "requires": [{ "id": "field:acme.game", "version": "^1.0.0" }],
    "optional": [{ "id": "field:vosu.osu.play.pp.current", "version": "^1.0.0" }],
    "replaces": [],
    "packages": {
      "any": {
        "url": "https://example.org/releases/v0.1.0/vosu-tool-skill-tracker-0.1.0-any.zip",
        "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "size": 12345
      }
    }
  }],
  "overlays": [{
    "id": "pp-counter",
    "name": "PP Counter",
    "version": "1.0.0",
    "description": "…",
    "author": "…",
    "homepage": null,
    "icon_url": null,
    "banner_url": null,
    "resolution": [400, 150],
    "preview": "https://…",
    "host": ">=2.0.0, <3.0.0",
    "requires": [{ "id": "field:acme.game.combo", "version": "^1.0.0" }],
    "optional": [{ "id": "field:vosu.play.combo", "version": "^1.0.0" }],
    "replaces": [],
    "packages": {
      "any": {
        "url": "https://example.org/releases/v1.0.0/vosu-overlay-pp-counter-1.0.0-any.zip",
        "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "size": 12345
      }
    }
  }]
}
```

`acme.game` above is a fictional illustrative plugin for a generic rhythm
game, not any real supported or planned integration.

- `catalog_version` is `2` (catalogs with any other value are rejected by the
  2.0 fetcher, same rejection style as 1.x).
- Three entry arrays: `plugins`, `tools`, `overlays`; each defaults to `[]`.
  An id is unique within its own array; the same id may appear in different
  arrays (a plugin and a tool do not collide).
- `host` is a `semver::VersionReq` string checked against the running vosu
  version; an entry whose `host` the running version does not satisfy is
  listed as unsupported (installable-never, same surfacing as 1.x `supported`)
  rather than hidden. An entry that needs a *newer* vosu is read only in part:
  see "Entries for a newer host" below.
- Plugin entries keep the string `runtime`. The optional boolean
  `linux_user_namespaces` mirrors `runtime.linux.user_namespaces` (default
  false); only a `process` plugin entry can carry it. The SDK rejects a
  disagreement before a package is installed.
- `provides` is accepted only on `plugins` entries (empty/absent elsewhere) and
  must equal the `provides` declared by the package's own `manifest.toml`; the
  resolver uses the catalog copy to plan an install without downloading every
  candidate package, so catalog and package must agree — a published mismatch
  is a publisher defect, not something the resolver reconciles.
- A `provides` entry for a whole namespace (carrying `schema` in the
  manifest, D7) mirrors two further fields the manifest itself does not
  carry, both derived from that namespace's own schema file at publish
  time: `"schema_version"` (the schema's top-level `version`, equal to the
  `provides` entry's own `version`) and `"lanes"`, the schema's extracted
  `x-sampling-lane` table as `[{"pointer","lane","activity"}, ...]`, one
  entry per annotated property, `pointer` an RFC 6901 pointer relative to
  the namespace root. A `provides` entry for a leaf path carries neither
  field.
- `requires`/`optional` mirror the manifest fields above, `{"id","version"}`,
  in the same order, for the same reason 1.x mirrors `requires`
  (`docs/tools/protocol.md`): resolving without downloading every package.
- `actions` appears only on `plugins` entries and mirrors the manifest's
  `[[actions]]` verbatim (`{"name","version","title","args_schema",
  "result_schema","session","cli"}`), empty when the plugin declares none.
  Tool and overlay entries carry no `actions` key: they only invoke actions,
  never declare them.
- `resource_kinds` appears only on `plugins` entries and mirrors the
  manifest's `[[resource_kinds]]` verbatim (`{"kind","tree","families"}`,
  `docs/v2/plugin-abi.md`), empty when the plugin declares none. A reserved
  core name (`file`/`audio`/`background`/`set`/`skin`) here declares core-kind
  coverage (see "Namespace and kind parsing" above), not a new `resource:`
  capability; any other name is the plugin's own kind, published in
  `provides` as `resource:<plugin-id>.<kind>`.
- `covers` appears only on `plugins` entries and mirrors the manifest's
  `covers` verbatim: the common-namespace `field:` ids this plugin fills,
  empty by default. It is not a `provides` entry and takes no part in
  resolver satisfaction (core namespaces are always built-in providers,
  below), though it uses "Capability coverage"'s ancestor matching; it only
  tells core and the dashboard which parts of a common namespace a particular
  game plugin actually fills.
- `runtime` appears only on `plugins` entries and mirrors the manifest's
  runtime request (`"in-process"` or `"process"`, `docs/v2/plugin-abi.md`)
  verbatim; the install plan (below) uses it.
- `matcher` appears only on `plugins` entries that are game plugins and
  mirrors the manifest's `[match]` table verbatim as
  `{"process_names", "process_path_patterns", "command_line_patterns", "comm_hints", "linux_name_contains"}`
  (`docs/v2/plugin-abi.md` owns the matching semantics: regex dialect,
  anchoring, case rules, the `comm_hints` pre-filter, and the
  `linux_name_contains` Linux userspace substring matcher, D18/A1b-DB). A non-game plugin omits it.
- `packages` is a map from target to `{"url","sha256","size"}`, with the same
  field rules as 1.x `Package` except the size limit (below): absolute HTTPS URL without embedded
  credentials, 64-character hex SHA-256 of the compressed ZIP, exact positive
  byte size. The size is checked against the local package limit (below)
  when installing, not when validating the catalog. Plugin
  entries use real target triples (`x86_64-unknown-linux-gnu`,
  `x86_64-pc-windows-msvc`; a matching native package takes precedence, no
  matching package means unsupported on that host). Tool and overlay entries,
  being web-only, use exactly the key `"any"`. This replaces 1.x's single
  `package` object on overlay entries with the same `packages: {"any": …}`
  shape tools already use, so every web-only entry kind shares one schema.

  The package limit is the `MAX_PACKAGE_MIB` setting in `vosu.toml`, also on
  the dashboard's Settings page under Advanced: default 512, integer range 1–4096.
  It bounds both a package's compressed `size` and its expanded size, as
  1.x's fixed `MAX_PACKAGE` did; the 10,000-entry archive limit stays fixed.
  Like every setting, it changes only through a dashboard-origin save. The
  limit protects the disk against oversized or archive-bomb packages, so the
  ceiling is not removable. A catalog entry whose `size` exceeds the current
  limit is shown as "too large to install; raise the package limit in
  Settings" instead of failing after the download starts; exceeding the
  local limit is never a catalog validation error.
- `icon_url`, `banner_url`, and `preview` follow 1.x's art rules unchanged:
  absolute HTTPS, no embedded credentials, validated like package URLs,
  fetched through the dashboard's `/api/catalog/art?url=` proxy for the same
  reason 1.x proxies them (redirect targets rarely set a renderable
  `Content-Type`).
- `replaces: ["old-id", …]` (default `[]`) is accepted on every entry kind. A
  plugin entry's `replaces` is validated with the **plugin-id grammar**
  (dotted); tool and overlay entries keep the 1.x tool-id grammar, exactly as
  their manifests do (above). Within one array, in one source: not the
  entry's own id, no duplicate or ambiguous claim, and never naming another
  current id in that array. A plugin cannot replace a tool; replacement never
  crosses kind.
- ZIP layout, extraction limits, and conventional (non-authoritative) asset
  file names carry over from 1.x: `vosu-tool-<id>-<version>-<target>.zip` for
  tools, `vosu-overlay-<id>-<version>-any.zip` for overlays, and
  `vosu-plugin-<id>-<version>-<target>.zip` for plugins. Every package ZIP
  has `manifest.toml` (`kind`-specific sections split between this spec and
  `docs/v2/plugin-abi.md`) at the archive root; an overlay ZIP also has
  `index.html` there. On install, the archive's `manifest.toml` `kind`, `id`,
  and `version` must equal the catalog array's kind and the entry's `id` and
  `version`; any mismatch fails the install before anything is extracted
  into place.

### Entries for a newer host

A later vosu may add entry fields that this one does not know, and unknown
fields are errors. So a host reads only `id`, `name`, `version` and `host` of
an entry that needs a newer vosu, and lists it with a note instead of
rejecting the catalog.

- An entry needs a newer host when its `host` range excludes the running
  version **and** has a lower bound above it, in semver precedence. On
  `2.0.0-alpha.2`, both `>=2.0.0-alpha.3` and `>=2.0.0` need a newer host;
  `<2.0.0` does not.
- Such an entry is never a candidate, a registered namespace, a `replaces`
  claim or a game offer. The dashboard cannot install it.
- Every other entry, and the document itself, is validated as strictly as
  before. An entry that is malformed, or that this version is too new for, is
  still checked in full, and one error still rejects the catalog. That
  includes digest, URL, target and namespace errors.
- The four fields must be present and valid. The id must be unique in its
  array, must not be named by another entry's `replaces`, and must be one its
  source may own: a `vosu.` plugin id needs an official source.
- Publishers get no exception. `vosu-package-check` and `Catalog::parse`
  validate every entry in full.

To add a field that older hosts do not know, set the entry's `host` lower
bound to the first vosu version that knows it. An older host then offers no
version of that package, because an id can appear only once per array.
`GET /api/catalog/sources` returns these entries as each source's
`newer_host`.

## API placement

Every `/api/catalog/*` route this spec defines — install, plan confirmation,
sources list/replace, credential, trust, and private-network — and every
`/api/plugins` process-plugin approval and management route (A5.5 below) is
dashboard-listener only, like other 1.x management mutations
(`docs/tools/protocol.md`), and requires dashboard-origin provenance plus
`X-Vosu-CSRF` on every `POST`/`DELETE` ([ADR 0016](../decisions/0016-separate-dashboard-origin.md)).
`<source>`, `<plan_id>`, and `<id>` path segments are percent-encoded, since a
source string routinely contains `/` (`owner/repo`, or a full URL).

Decode each path segment exactly once; malformed encoding and near-miss paths
do not broaden a route. API keys, broker/tool tokens and overlay provenance
never substitute for dashboard provenance and CSRF. The frozen
[M6b service and route inventory](implementation-plan.md#m6b-frozen-service-interfaces)
defines the core-owned handlers; M7 moves presentation, not this authority.

**M7 additions (A7.1, A7.5).** These rules also cover the core-owned
dashboard-listener routes M7 adds or keeps: `GET`/`POST /api/plugins/<id>/settings`,
`GET /api/settings`, and the `/api/tools/*` management routes
([A7 inventory](implementation-plan.md#route-method-listener-and-provider-inventory)).
The dashboard host only presents them. The D20 notice for the removed
`/api/ingame` route (A7.5) has an install button that calls
`POST /api/catalog/install` with
`{"kind":"tool","id":"vosulay-editor","source":"18-lab-dev/vosulay"}`
(AF.2; [ecosystem release matrix](ecosystem-release-matrix.md#vosulay)) and
then follows the ordinary plan review, the D8 disclosure, the approvals the
plan lists and `confirm`. It has no shortcut route and no implicit approval.
When that entry is already installed, the notice offers launch and manage
instead. When the source is disabled or offline, or the entry is missing,
the notice states that and offers a retry, without inventing a plan.

**H0 route inventory (`src/server/catalog_api`).** Exact paths and methods;
a near miss (trailing slash, extra or empty segment, wrong case, malformed
`%XX`, a raw `/` inside a segment) is `404`, a known path with another
method `405`, and every route is `404` on the overlay listener. Bodies
refuse unknown fields with a fixed `400` that never echoes the input. Every
response carries `Cache-Control: no-store` (art: `private, no-cache`) and
errors are fixed redacted diagnostics `{"error"}`.

| Method and path | Result |
| --- | --- |
| `GET /api/catalog/status` | Disabled stores, `pending_restart`, `restart_required`, the last operation's `load_reports` |
| `GET /api/catalog/sources` | Exact sources with `enabled`, `order`, `official`, `trusted`, `private_network`, `has_credential`, `form`, fetch `status`/`message`, and `newer_host` entries |
| `POST /api/catalog/sources` `{"sources":[{"source","enabled"}]}` | Replace the ordered list (A6b.4); plus the T0 revocation report |
| `GET`/`POST`/`DELETE /api/catalog/sources/<source>/credential` | `{"has_credential","available"}` / `204` / `204` |
| `POST /api/catalog/sources/<source>/trust` `{"trusted"}` | Dedicated trust flag; revocation report |
| `POST /api/catalog/sources/<source>/private-network` `{"allowed"}` | Dedicated exact-host private flag |
| `POST /api/catalog/refresh` | One explicit S0/F0 fetch and SDK-validated publication; resolves normal-root migration intents |
| `GET /api/catalog/entries` | Every validated candidate (alternatives included) with support, size and installed state |
| `POST /api/catalog/install` `{"kind","id","source"}` or `{"migration_intent"}`, each with an optional `"optional":[{"id","source"}]` | A registered, reviewable plan (`409` when sources changed, were never fetched, or the named intent is no longer actionable) |
| `POST /api/catalog/plans/<plan_id>/confirm` `{"approve":[…],"data":{…}}` | `{"job_id"}`; P0 status codes. `data` answers a [tool's data question](tool-backends.md#installing) |
| `GET /api/catalog/jobs/<job_id>` | The catalog `{id,status,phase,tool,error}` envelope |
| `GET /api/catalog/installed` | Installed records (kind, id, version, exact source, `installed_for`, runtime, approval presence) |
| `POST /api/catalog/uninstall/preview` `{"kind","id","source"}` | The U0 removal closure and the stored `data` and saved settings of each package in it, or `409` with `detail.dependents` |
| `POST /api/catalog/uninstall` `{"kind","id","source","remove_data":[{"kind","id"}],"remove_settings":[{"kind","id"}]}` | `{"job_id"}`; `409` when either list names a package this uninstall keeps. Leaving out `remove_settings` keeps all settings |
| `GET /api/catalog/leftover-data` | `{"data":[…]}`: stored data and saved settings of plugins and overlays that are no longer present |
| `POST /api/catalog/leftover-data/remove` `{"kind","id","data","settings"}` | `{"job_id"}`; `data` and `settings` are booleans, at least one `true`; `404` when that package left nothing behind |
| `POST /api/catalog/promote` `{"kind","id","source"}` | `{"promoted"}` |
| `GET /api/catalog/offers`, `POST /api/catalog/offers/<offer_id>/accept` | G0 offers; a requested-reason plan |
| `GET /api/catalog/art?url=` | Listed art only, inert sandboxed document |

Plan prerequisites pin S0's single source generation (it advances on every
source, order, enabled, trust, private and credential change) for each of
those generations, the installed-record generation, the checked package cap
(whose value is its revision), and a SHA-256 fingerprint over the source
records, the installed document and the candidate-snapshot epoch; a new
publication at an unchanged generation is a new epoch. Confirmation
recomputes them from memory only.

**Removal of running in-process plugins (H0, accepted under A6b.7).** The
plugin host has no safe per-plugin teardown, so U0's runtime seam cannot
stop a loaded in-process plugin's instances before its directory moves.
Tool processes are stopped; a loaded plugin keeps running, its package
directory is removed (on Windows a library the OS holds open makes the move
fail and the whole removal roll back), and it is reported in
`restart_required` until the daemon restarts. Data removal is refused for a
plugin that is still loaded; the preview marks its data and settings `in_use`,
and both can be deleted as leftovers after the restart. Plugin settings stored
in `<config>/plugins/settings.json` are removed only by their own choice (core's
`PluginSettingsStore` owns per-plugin settings since M7, and M8-L2 migrated
the legacy plugin keys out of `vosu.toml`).

## Resolver algorithm

### Built-in providers

Before consulting catalogs, the resolver has a fixed **built-in provider
set** that is never installed, never uninstalled, and never counted in any
reference count:

- core's own namespaces (`vosu.client`, `vosu.status`, `vosu.chart`,
  `vosu.play`, `vosu.skin`), each at its schema's current version
  (`docs/v2/state-schema.md`);
- the core resource kinds `resource:chart.file`, `resource:chart.audio`,
  `resource:chart.background`, and `resource:chart.set` (version = the
  `vosu.chart` schema version), and `resource:skin` (version = the
  `vosu.skin` schema version). No plugin may list any of these in its own
  `provides`; whether a given game plugin actually fills a given core kind
  or common `field:` for its matched sessions is declared, not negotiated as
  a capability, via that plugin's own `[[resource_kinds]]` reserved-name
  entries and `covers` list respectively (above);
- every bundled plugin's `provides` ([ADR 0019](../decisions/0019-plugin-runtime-and-trust.md)'s
  bundled set: the dashboard, overlay hosting, tool hosting, the osu!
  plugin, and the upstream adapters). Their exact `provides` lists live in
  their own manifests, compiled into `vosu`, never in any catalog.

A requirement satisfied by a built-in provider needs no catalog lookup, no
download, and contributes no entry to the install plan's `adds`; it simply
resolves for free, with no `source`. Built-in providers are never a
`replaces` target, an uninstall target, or an autoremove candidate: they
exist whenever `vosu` itself does.

### Provider selection

For a requirement the built-in set does not satisfy, the resolver builds one
map from capability id to candidate plugin providers across every enabled,
successfully-fetched source's `plugins` entries (own source and
source-fetch-order are part of each candidate). A candidate is eligible for a
requirement when its `provides` version satisfies the requirement's
`VersionReq`, its `host` is satisfied by the running vosu version, and its
host-target package `size` is within the local package limit.

Selection order among eligible catalog candidates for one capability id is
strict and needs no user choice:

1. **Official first.** A candidate is official when the exact source string
   it came from equals one of the fixed official catalog source identities
   (the same exact-string allowlist mechanism 1.x uses for trust, generalized
   to every source form ADR 0023 adds: a GitHub URL spelling of an official
   repository is not itself the official identity, matching 1.x's existing
   "tagged, differently cased, HTTPS … spellings are not aliases" rule).
2. **Then source order.** Among remaining candidates, try sources in the
   user's ordered, enabled source list.
3. **Then catalog order.** Within one source, try matching entries in
   that catalog's `plugins` array in order.

This is deterministic ranked search, not a greedy irrevocable choice or a
newest-version sort: choose the first complete satisfying assignment.

### Version solving

A capability requirement resolves to a *plugin*, and a plugin is installed at
one version, so solving works per plugin, not per capability id:

1. Start the frontier at the requested items plus **all kept installed
   consumers**, including tools and overlays, not only plugins.
2. For each requirement (`requires`, and `optional` only when a satisfying
   provider is already built-in, already selected, or already installed — an
   unmet `optional` is dropped silently, never an error, and never triggers a
   new install) of a frontier item, resolve its capability id to the built-in
   set first, then to a catalog plugin via provider selection above.
3. If two different requirers need the same capability id with ranges that no
   single candidate version satisfies, resolution fails with a conflict naming
   both requirers, the capability id, and both ranges — fixing the version
   solving to "one installed version per plugin satisfies every requirer of
   its capabilities, or resolution fails" rather than silently installing two
   versions of one plugin side by side.
4. The newly selected plugin's own `requires` entries join the frontier
   (`optional` entries too, but failing to resolve one is not an error).
5. A requirement that resolves back to a plugin still on the open frontier
   stack is a cycle; resolution fails naming the capability id chain, not
   installing anything in the cycle (1.x's `Catalog::order` cycle detection,
   generalized from tool ids to capability ids).
6. The output is a dependency-first install order (dependencies before
   dependents), like 1.x `Catalog::order`.

**A6b.5 (approved 2026-11-24):** use bounded deterministic backtracking in
the ranking above, with one assignment per plugin across all requirements
on all its capabilities. Backtrack on a dead end rather than fail merely
because the first ranked candidate fails later. Retain installed plugin
versions unless explicitly updated or visibly replaced by the approved plan.
Compute satisfied optional edges to a deterministic fixed point using only
built-in, installed and required-selected providers; optional edges never
initiate selection/download. Central candidate/search-work bounds must be
documented and enforced by the solver; exhausting them is a
`resolution-limit` error, with empty `adds`, not a partial solution.

Core's pure solver caps each invocation at 4096 catalog candidates, 256 graph
nodes, 256 required edges and 100000 search-work units (requirement visits,
candidate probes and dependency-graph traversal). Work is shared across all
backtracking branches, not reset on a failed branch. These bounds are centralized
in `catalog::resolver`; crossing any bound returns `resolution-limit` with no
adds or resolved edges.

### Install plan

Installing any catalog item is one user-facing confirmation, not one per
dependency (ADR 0022). `POST /api/catalog/install {"id","kind","source"}`
resolves and returns a plan rather than installing immediately:

```json
{
  "plan_id": "…",
  "adds": [
    {"id": "skill-tracker", "kind": "tool", "source": "…", "version": "0.1.0", "reason": "requested", "native": false, "trust": null, "runtime": null, "needs_approval": false, "requires_internal_paths": false},
    {"id": "acme.game", "kind": "plugin", "source": "https://gitlab.example.com/acme/game-plugin", "version": "1.0.0", "reason": "dependency", "native": true, "trust": "user", "runtime": "process", "needs_approval": true, "requires_internal_paths": false}
  ],
  "errors": []
}
```

(The tool's `optional` requirement on `field:vosu.osu.play.pp.current` from
its manifest example above resolves to the built-in osu! plugin and adds
nothing to the plan.)

`reason` is `"requested"` for the item the user asked for, `"dependency"` for
everything the resolver added, `"update"` for an installed package that has to
change with it, and `"optional"` for an optional provider the user chose (both
below); a requirement satisfied by a built-in provider
never produces an add at all. An add that replaces an installed version also
carries `"installed_version"`. `native` is `true` for `kind: "plugin"`
entries and for a tool with a native backend (below). `trust` mirrors
ADR 0019's eligibility (`"official"`, `"trusted"` for a user-trusted source,
or `"user"` otherwise; `null` for entries without native code, which carry no
runtime trust decision). `runtime` mirrors the plugin's manifest request
(`null` without native code). `needs_approval` is `true` for any
`"user"`-trust plugin add, matching 1.x's existing user-tool approval
requirement, regardless of its requested `runtime`; confirming the plan when any add still needs
approval is rejected until the caller also lists that add's id in
`POST /api/catalog/plans/<plan_id>/confirm {"approve": ["acme.game", …]}`.
`requires_internal_paths` (D8) is `true` only for a plugin or a tool's backend
whose resolved `requires`/`optional` names `field:vosu.osu.internal` or a
**descendant** of it (such as `field:vosu.osu.internal.paths`) — never for
one naming only the whole-namespace `field:vosu.osu`, which grants no
access to the carve-out (`docs/v2/state-schema.md`'s `internal` section
owns this predicate). It is a disclosure flag the install UI surfaces (the
grant exposes the attached client's install paths to that code), never a
sandbox decision — it does not gate `needs_approval` or `trust` and carries
no approval step of its own. `false` for every entry without native code.

**Tools with a native backend ([tool backends](tool-backends.md)).** One add
reviews the page and the backend together. The resolver reads both permission
lists: whatever the backend `requires` is installed with the tool, and its
`optional` providers are offered like the page's. The add has
`"native": true`, `"runtime": "process"`, the source's `trust`, and:

```json
{
  "page_permissions": [{"id": "field:vosu.osu.beatmap", "version": "^1.0.0", "optional": true}],
  "page_permission_changes": [
    {"before": null, "after": {"id": "field:vosu.osu.beatmap", "version": "^1.0.0", "optional": true}}
  ],
  "backend": {
    "changed": false,
    "permissions": [{"id": "action:vosu.osu.beatmap.import", "version": "^1.0.0", "optional": false}],
    "page_actions": [{"name": "queue.add", "title": "Queue downloads"}]
  }
}
```

`page_permission_changes` compares an update with the installed version:
`before` is `null` for a new permission and `after` is `null` for a removed
one. It is present for every tool whose page permissions change, with or
without a backend; the other two members belong to backends only. Empty lists
are omitted, except inside `backend`. `backend.changed` is `false` only when
the installed tool already has exactly this native code.

`needs_approval` follows the rule for process plugins, but the approval names
the tool, its exact source and the backend's digest. It is therefore `false`
when the user already approved this digest, whatever else the update changes.
The confirmation approves the tool by its id, as for a plugin.

**2026-11-26 ([ADR 0025](../decisions/0025-linux-plugin-user-namespaces.md)).**
An add with the Linux opt-in includes `"linux_user_namespaces": true` and
the install review says: “On Linux, this plugin can create user namespaces,
which Chromium-style sandboxes need.” The flag is omitted for all other
adds. On Linux, `needs_approval` is true for an opted-in add even from an
official or trusted source. The plan pins the opt-in with the exact package
hash and runtime; an approval does not authorize a different declaration.
Windows keeps its existing approval rules and job object.

**Updates that belong together.** Installed versions stay pinned, so a
breaking provider release would leave neither the provider nor its consumers
updatable alone. When a plan does not resolve because of an installed version,
the planner adds the update that satisfies the failed requirement: the
installed provider's, otherwise the requiring package's own. It repeats until
the plan resolves. An added update must be a newer version that this host can
install, from the exact source that package was installed from. It is reviewed
and approved like every other add, and it keeps its requested or dependency
origin. If no such set of updates resolves, the plan has the original error
and no adds. A compatible provider update is never added, because nothing
needs it.

**Optional providers.** An optional requirement never installs anything, so
the plan names what the user could add. `optional` lists each uninstalled
plugin that would satisfy an unmet optional requirement of the plan's adds:
`{"id","name","description","source","version","used_by","capabilities"}`,
chosen by the normal provider order among installable plugins. The field is
absent when there is nothing to offer. Every offer is off by default. Choosing
one repeats the install request (or `migration_intent` request) with
`"optional": [{"id","source"}]`, which creates a new plan: the plugin and
whatever it requires are then ordinary adds with their own review and
approval, and its `reason` is `"optional"`. Naming a package that is installed
or that no add can use is a plan error. The plugin is recorded as
`"dependency"`, so it is removed again with the last package that uses it.

A plugin add whose `runtime` is `"in-process"` while its `trust` would be
`"user"` is never silently downgraded to `"process"` or merely
approval-gated: it is a plan **error** instead (`"errors"` gains an entry
such as `"acme.game requests in-process but <source> is not trusted"`), the
item never reaches `adds`, and the plan cannot be confirmed — matching the
host's own load-time refusal for an ineligible `in-process` request
(`docs/v2/plugin-abi.md`). An add whose host-target package `size` exceeds
`MAX_PACKAGE_MIB` is likewise a plan error (`"acme.game is too large to
install; raise the package limit in Settings"`) and never reaches `adds`.
Any other non-empty `errors` means resolution
failed (conflict or cycle messages, see above); `adds` is then empty and the
plan cannot be confirmed. Confirming returns `{"job_id"}`, polled exactly as
1.x catalog jobs are.

**A6b.6/.8 (approved 2026-11-24):** the registry holds at most 64 pending
plans, each with a 10-minute TTL; expire on ingress/access, not a sweep timer.
Only one catalog operation may run. Plans pin immutable catalog entries,
hashes/sizes, app version, target, checked package byte limit, installed
fingerprint and source/order/trust/private/credential generations.
Confirmation rechecks all of these under the operation gate and consumes
the plan once; it never recomputes an unseen replacement plan.
Approvals bind exact plugin id/source/version/hash/runtime, or a tool's exact
id, source and backend digest, not a future artifact with the same id.
Missing/extraneous approval IDs or a plan with errors return 400; stale/already-consumed/busy return 409; unknown/expired
IDs return 404. Capacity refusal is busy (409), not silent eviction of a
live plan. A successful confirmation returns the existing `{"job_id"}`.

`MAX_PACKAGE_MIB` defaults to 512; it is an integer in `1..=4096`, converted
with checked multiplication by 1,048,576. Solver and streaming use the same
pinned cap. A larger positive catalog size remains document-valid but
unsupported for installation at that cap.

The core `catalog::plans` handoff is `CatalogExecutor::start(CatalogOperation)`.
Its immutable `ConfirmedPlan` pins complete validated entries, selected target,
byte cap and exact T0 approval records. The executor owns its bounded workers,
cancellation and shutdown joins, and holds the operation guard until commit or
rollback is finished. Dropping unfinished work fails the catalog job and releases
the gate. Source/config/installed mutations share that operation gate. Polling
retains the catalog `{id,status,phase,tool,error}` envelope (terminal status
`completed`/`failed`, phase `finished`), not an API-v1 action job. Completed jobs
and consumed plan tombstones are lazily retained for ten minutes and bounded at
64; capacity pressure returns 409 rather than silently evicting live records.

Prepare **every** package before publication: public-only unauthenticated
streaming, exact compressed size/hash, ZIP preflight, confined assets and
SDK asset-backed manifest/schema/catalog equality. Journal same-filesystem
directory and installed-record replacements; failure rolls back the
unpublished batch, and crash recovery runs before discovery/load.
Expose/load only a completely committed dependency graph. No partial
dependency install may become visible because a later root failed.

**I0 implementation contract (`vosu-core::catalog::install`).** ZIP preflight
also refuses a repeated entry name and any two names that one supported OS
would merge or alter: case-insensitive collisions, Windows device names
(`CON`, `NUL`, `COM1`… with any extension) and a trailing dot or space. The
downloaded archive is hashed and extracted from one retained handle; package
assets are read only from the staged tree, refusing links/reparse points,
missing files and traversal. A plugin package must contain the
`[targets.<host target>]` library, a tool its `ui.root/ui.entry`, an overlay
its root `index.html`. Installation never overwrites a package directory the
catalog did not install, nor one installed from another source. An ordinary
add whose `replaces` names an installed package or a legacy package directory
fails with no change. The only migration exception is a confirmed plan
created from a resolved, same-kind, exact official-source 1.x intent
([A8.2](#first-start-migration-from-1x)): only that intent's legacy directory
may coexist with a new add. The install still cannot replace an installed
2.0 record with a different id. After the intent completes, ordinary updates
and reinstalls of that exact successor may coexist with the retained legacy
directory without repeating migration. The installed-records generation is the
single package-directory commit point:
recovery rolls forward when it matches the journal's next generation, rolls
back when it matches the previous one, and otherwise refuses rather than guessing.

**2026-11-26 — M5 runtime handoff.** Expose each native package only after
commit. A `process` package starts in the same supervised `vosu plugin-host`
as a development package, never inside core. The gate rechecks current
source policy and the installed manifest and library digests on every start,
including backoff restarts and daemon startup. `/api/catalog/status` reports
`loaded` after `READY`, `approval_required` for missing or changed approval,
and `failed` for other startup failures; `/api/plugins` has the current
supervisor state. Update and uninstall stop the old host and cancel its
pending restart before moving its package tree. An update does not carry
approval across a change to any bound value.

**K0 composition contract (`vosu-core::catalog::runtime`, root
`crates/vosu-core/src/runtime/catalog.rs`).** One daemon-lifetime `CatalogRuntime` owns the
composed services. Startup order: `CatalogFetchService::open` (S0 recovery
reconciles C0 credential membership first), `InstalledStore::open` (I0 crash
recovery), one executor and the G0 offer service registered as the plugin
host's discovery observer, then the committed graph loads under current
policy; discovery starts only afterwards and routes after that. Shutdown
removes the observer, then cancels and joins the executor before plugins are
destroyed. A corrupt or unrecoverable source or installed store is never
rewritten: that feature is disabled and reported, and the daemon keeps
running. Schema registration provenance comes from the loader: the bundled
array and a package installed from an exact official identity register
`TrustedOfficial` (so the official `x-visibility` rule works), every other
installed source and the debug `--plugin` override register as third-party.
Source removal and untrust run under the shared operation gate: T0's cleared
approvals are durably published (a new installed generation) **before** the
source change. Process plugins that lose approval or source trust stop and
stay unloaded under the new user-trust policy. Running in-process plugins
whose authority was removed get the daemon-lifetime "revocation pending
restart" marker; re-trust never clears it, only a daemon restart does. While
installed records are unreadable, a trust-lowering change is refused rather
than risking a resurrected approval.
G0 refreshes after every source
publication or mutation and every installed change with the installed
generation P0 pins. Install roots, until M7 replaces the legacy web hosts:
records and journal in `<data>/catalog`; plugin package trees in
`<data>/catalog/plugins/<id>` with durable data kept outside them in
`<data>/plugins/<id>` (the bundled convention); tools in the legacy tool
host's user root `<data>/tools`, served by that host after a rescan; overlays
in the static folder resolved at startup, served by the existing overlay
host. The overlay root is pinned for the daemon lifetime: after a runtime
static-folder change, catalog overlays keep installing into the startup folder
until restart. I0 never overwrites a directory it did not install, and its
`.stage-*`/`.vosu-backup-*` transaction names differ from the legacy
installers'; the tool host ignores hidden directories.

### Dependency-only autoremove

Each installed plugin's origin is recorded as `installed_for: "requested"` (the
user chose to install it directly, including when accepted from game
detection below) or `"dependency"` (the resolver added it). Built-in
providers carry no such record at all: they are never installed, so they are
never counted or removed. Persist origin/provenance and approval records
alongside this flag, but **never persist reference counts**: reconstruct
the selected-provider graph from current validated installed manifests.

Uninstalling a tool, overlay, or `installed_for: "requested"` plugin removes
it, then recomputes every remaining plugin's reference count; any
`installed_for: "dependency"` plugin whose count is now zero is uninstalled
too, recursively (its own now-unreferenced dependency-only plugins are
removed next). A `"requested"` plugin is never auto-removed regardless of its
reference count; only an explicit uninstall of it removes it.

Only the first install decides the origin. Updating or reinstalling a package,
alone or together with others, keeps it, whichever package the user asked to
update. `POST /api/catalog/promote`, the dashboard's **Keep**, is the one way
to turn an installed dependency into a `"requested"` package.
Refuse explicit removal of a provider still required by a kept consumer,
naming the dependents; optional edges may be dropped. Count only actually
resolved optional edges, not every matching provider. Recursive
dependency-only removal preserves durable settings/data and is one serialized,
recoverable operation (A6b.7).

**U0 implementation contract (`vosu-core::catalog::installed`).** A
reference is a resolved edge of the installed graph. The graph is rebuilt for
every uninstall from each committed package's current manifest, which must
still match its record's kind, id and version; otherwise the uninstall is
refused rather than guessed. Edges follow the resolver's rule for kept
installed consumers: built-in first, then the first installed provider in
record order, and optional edges only when such a provider exists. A required
edge to the explicit target does not block removal if another kept installed
package satisfies the same requirement, because the consumer then selects that
package. Every dependency-only plugin with no incoming edge is removed in
recomputed rounds, including one that was already unreferenced. Tools,
overlays and requested plugins never are. The resolver's 256-node and
256-required-edge bounds also apply here. Exceeding them refuses the uninstall
with `resolution-limit`.

`UninstallService` takes the shared catalog operation gate and runs install
recovery first. Refusals return synchronously with no job and no change: not
installed from that exact source (404), still required with named dependents
(409), or a graph that cannot be resolved (409). Otherwise a catalog polling
job stops the closure's runtime activity, consumers first, and ends the dropped
optional grants. It then moves each package directory to a same-root backup
through the install journal and publishes the records without those packages
as the single commit point. A failure or crash before that point restores
every directory; after it, recovery removes the backups. Only package
directories are journaled.

**Data and settings removal.** Uninstalling never deletes data or saved
settings by itself, and they are two separate choices, because settings can
hold passwords and API keys. The preview lists `data` for every package in the
closure that has either:
`{"kind","id","paths":[{"path","bytes"}],"settings":[{"file","values"}],"in_use"}`.
`paths` names every data file or folder that would go and its size (`null` when
it could not be measured). `settings` has one entry per file with saved
settings and is empty when there is none. `values` counts this package's
settings when the file also holds other packages' settings, which stay (plugins
and tool backends), or is `null` when the file goes whole (tool pages, and
overlays in every settings profile).
Setting names and values are never returned.

The request then names exactly the packages whose data (`remove_data`) and
whose settings (`remove_settings`) the user chose; everything else stays. The
dashboard shows an unchecked choice for each and says that settings include any
passwords and API keys. A failed deletion is reported after the others have
run.

What was kept can be deleted later, with the same two choices:

- **Plugins page:** a `<data>/plugins/<id>` folder or saved settings whose id
  belongs to no bundled, installed, local or development plugin in any state.
- **Overlays page:** saved settings of an overlay that has no installed record
  and no folder, neither in the current static folder nor in the one vosu
  started with. Overlays store no other data. While one of those folders cannot
  be read, nothing is listed. An official 1.x overlay whose replacement is not
  finished is never listed, because the migration still has to move its
  settings; nothing is listed either while the migration journal cannot be read.

- **Tools page:** a `<data>/tool-data/<id>` folder, the page's saved settings or
  the backend's saved settings of a tool that has no installed record and no
  folder. A 1.x tool whose replacement or data transfer is not finished is never
  listed, and no tool is while the migration journal cannot be read.

A file the operating system still holds open, such as a loaded DLL on Windows,
can make a move fail; the whole removal then rolls back. Promoting an installed
dependency publishes only its `installed_for` record, with a new generation.

### Game detection

Game plugins carry a process matcher (`docs/v2/plugin-abi.md` owns its
matching semantics; the catalog mirrors its JSON shape, above). Core scans
running processes against the `matcher` field of every *installed* game
plugin, plus the `matcher` field of every *catalog* game plugin from enabled
sources that is not installed (surfaced in `catalog-v2.json` exactly for
this, see above, so core never has to download a package to test a
matcher). When a running process matches an uninstalled catalog game plugin,
the dashboard offers "Add support for `<name>`"; accepting it runs the
normal install plan flow above with `reason: "requested"`.

Catalog matchers add discovery interest only as bounded hint names: on Linux
the short `process_names`, `comm_hints` and `linux_name_contains` entries, on
Windows the `process_names` entries, at most 64 names in total (a budget
separate from installed plugins) and, on Linux, only into the kernel/CN_PROC
table capacity installed plugins leave free. Catalog content never widens the
enumeration-cost pre-filter to unfiltered and never displaces installed
interest; only installed plugins keep `plugin-abi.md` §6.1's widening rule. Detection is
degraded for a catalog entry with only `process_path_patterns`/
`command_line_patterns`, or whose hints exceed the budget: it is matched only
against processes discovery already observes for another reason (admitted by
another hint, or while an installed matcher has widened the filter). A
process an installed, enabled game plugin already matched still produces the
offer; the management view flags it as `installed_match`.

## Sources and credentials

### Source forms

A source string is one of:

- `owner/repo` or `owner/repo@tag` — GitHub shorthand (unchanged from 1.x).
- A repository URL on any host: GitHub, GitLab (including nested groups),
  Codeberg, or a self-hosted GitLab, Gitea, or Forgejo instance.
- An HTTPS URL ending in `/catalog-v2.json` on any web server.

**A6b.2 (approved 2026-11-24):** URL forms require HTTPS and reject userinfo,
query and fragment. Static classification uses the parsed path ending
exactly `/catalog-v2.json` (no extra trailing slash). Repository URLs select
latest; only GitHub shorthand supports tag pinning. One trailing slash and
an optional `.git` suffix are repository-fetch conveniences, never identity
aliases. Encode tags as URL path components and the entire nested GitLab
project path as one project-ID component.

Keep the verbatim configured string as the settings/credential/officialness
key; parsing, URL case/default-port normalization, tags and HTTPS aliases
never transfer authority. At most 32 sources, no duplicate exact identities.
Replacement accepts source/enabled/order only, not trust/private flags.
Dedicated routes change those flags. Disabling retains saved settings but
fetches nothing and contributes no candidates. Removal purges associated
trust/private/credentials, invalidates fetches/plans, and re-add starts
untrusted with private permission false (fixed officials remain trusted and
never receive private permission). Cross-store mutations require durable
rollback/recovery, not hidden partial success (A6b.4).

### Forge detection

Successful detection is cached for that exact source's lifetime:

1. Host is exactly `github.com` → GitHub forge, no probe.
2. Host is exactly `gitlab.com` → GitLab forge, no probe.
3. Otherwise, for a repository-URL-shaped source (not already ending in
   `/catalog-v2.json`), probe in order, each an unauthenticated GET with a
   5-second timeout, first success wins:
   - `<origin>/api/v4/version` returns 200 with a JSON `version` field →
     self-hosted GitLab.
   - `<origin>/api/v1/version` returns 200 with a JSON `version` field →
     Gitea-compatible (covers both Gitea and Forgejo: their release-attachment
     authentication and asset API are identical for this spec's purposes, so
     detection does not distinguish the two).
   - Neither answers → detection fails: "could not detect forge type for
     source".
4. A source already ending in `/catalog-v2.json` needs no forge detection: it
   is fetched as a plain static HTTPS URL (HTTP Basic credential only, no
   forge API).

Probes never authenticate, including when a credential is saved. Each has a
5-second **total** deadline and a bounded JSON body with `version`; a
cross-origin redirect cannot establish forge identity. The source's own
exact-host private permission also applies to probes. Failed detection is
retried only on explicit refresh or relevant source/private-setting edit;
there is no periodic retry or permanent hidden blacklist. Removal/edit
invalidates success and failure state and rejects stale completions.

### Per-forge private asset retrieval

- **GitHub**: `GET /repos/<owner>/<repo>/releases/latest` (or
  `/releases/tags/<tag>`) via the API host, `Authorization: Bearer <token>`
  when a token credential is set; find the asset named `catalog-v2.json`; GET
  its `url` field (the API asset endpoint, not `browser_download_url`) with
  `Accept: application/octet-stream` and the same bearer header. The API
  response is a redirect to presigned storage; the downloader follows it
  itself (`vosu-net`'s existing no-auto-redirect client) and drops
  `Authorization` once the redirect target's origin differs, per origin
  scoping below.
- **GitLab**: `GET /api/v4/projects/<encoded-project>/releases/<tag>` or
  `/api/v4/projects/<encoded-project>/releases/permalink/latest`
  with `Authorization: Bearer <token>`; find the release's asset link whose
  name is `catalog-v2.json`; GET its `direct_asset_url` with the same bearer
  header, dropped on an origin change.
- **Gitea-compatible**: `GET /api/v1/repos/<owner>/<repo>/releases/latest`
  (or `/releases/tags/<tag>`) with `Authorization: token <token>`; find the asset named
  `catalog-v2.json`; GET its `browser_download_url` with the same header,
  dropped on an origin change.
- **Static HTTPS source**: GET the literal configured URL; attach HTTP Basic
  auth only when a `basic` credential is configured for that exact source.

Asset names are exact and case-sensitive; reject zero or multiple matching
`catalog-v2.json` assets. Bound metadata bytes, asset count and text lengths;
do not paginate indefinitely or guess another release/asset. Validate every
initial returned asset URL before requesting it, not only its redirects.
A foreign origin never receives the source credential. Distinguish malformed
source, undetected forge, credential required/rejected, unsupported host/target,
unavailable source, invalid catalog and resolution conflict without upstream
body/URL leakage. A 404 alone does not prove a private repository exists:
offer credential guidance without asserting existence.

### Credentials

`catalog-credentials.toml` in the config root, one array-of-tables per
credentialed source, replaced atomically in the same directory (0600 on
Linux, matching ADR 0015's `api-keys.toml` handling).
The root is channel-aware and separate from release/install roots. Windows
inherits the destination directory ACL; this is not encryption, DPAPI, a
keyring or a custom owner-only DACL. A broadly readable portable config
directory retains its security limitations.

```toml
[[sources]]
source = "https://gitlab.example.com/me/my-plugins"   # exact configured source string
kind = "token"
token = "glpat-…"

[[sources]]
source = "https://plugins.example.net/catalog-v2.json"
kind = "basic"
username = "me"
password = "…"
```

`source` matches the configured source string verbatim (same matching rule as
`record_source`'s exact-string comparisons). `kind` is `"token"` (GitHub,
GitLab, Gitea-compatible) or `"basic"` (static HTTPS only). The dashboard API
(API placement above) is write-only:

- `POST /api/catalog/sources/<source>/credential` body `{"kind":"token","token":"…"}`
  or `{"kind":"basic","username":"…","password":"…"}` → `204`. Replaces any
  existing credential for that source.
- `DELETE /api/catalog/sources/<source>/credential` → `204`.
- `GET /api/catalog/sources` never includes `token`/`username`/`password`;
  it reports only `"has_credential": true|false` per source, matching ADR
  0015's "never returns it" rule for stored secrets.

Credentials, once set, are invisible to plugins, tools, and overlays; catalog
`packages`/`icon_url`/`banner_url` URLs are always fetched credential-free
(ADR 0023), regardless of origin, even when the catalog/release-metadata
fetch that produced them used a credential.

**A6b.3/.4 (approved 2026-11-24):** credential documents are at most
256 KiB with at most 32 exact-source entries; each field is at most 8 KiB
UTF-8 and mutation bodies at most 32 KiB. Reject invalid/control-bearing
header tokens (including CR/LF), never truncate. Forge sources accept tokens,
static sources Basic pairs only. Secret types have no derived Debug or
general Serialize; only the private persistence path serializes them.
No masked previews, usernames, presigned query strings, upstream response
bodies or full request URLs enter responses/logs/reports/caches/browser storage.

Serialize mutations; create same-directory NamedTempFile with Unix 0600
from creation, write/flush/sync, close replacement handle, then use shared
`atomic_replace`, preserving destination security metadata. Read with
`read_published` or the documented same-writer lock. Publish memory only
after durable success. Missing means no credential; malformed/unreadable
means all credential use is disabled with redacted diagnostic and no rewrite.
An explicit validated replacement may repair the store; deletion of an
unknown credential is idempotent only while the source exists. Mutation
invalidates source fetch/plan generations; an already-sent request cannot
be recalled. Removal must not resurrect credentials on re-add.

### Origin scoping on redirects

A credential's network origin is `(scheme, host, effective port)`, distinct
from its verbatim source identity. **A6b.1 (approved 2026-11-24):** GitHub
shorthand and repository URLs on `https://github.com` derive exactly
`https://api.github.com:443` for release metadata/API catalog asset requests.
Static GitHub-host URLs retain their literal origin. Other forges use their
repository origin. There is no arbitrary API-host override, enterprise-host
inference or credential transfer between source spellings.

Credentials attach only at the approved initial origin. Any redirect origin
change strips **all** credential headers permanently for that chain:
A→B→A never reattaches. Check the initial asset URL separately. Use typed
immutable purpose (`Probe`, `SourceMetadata`, `CatalogAsset`, `Package`,
`Artwork`, updater/counter), never ambient authenticated client state.
Probes, packages, artwork, updater and counter requests never carry source
credentials. Same-host package/art requests remain public-only; inaccessible
private artifacts fail honestly and need public/presigned HTTPS URLs.

### Private networks

A source gains an optional `private_network: bool` (default `false`),
settable only by the user for their own added source:
`POST /api/catalog/sources/<source>/private-network {"allowed": true|false}`.
When `true`, catalog, unauthenticated forge-probe and source-asset requests
to that source's own exact configured host may target a private or reserved destination; HTTPS
remains mandatory and certificate validation still uses the OS trust store
(so an installed internal CA is honored). The exception never extends to
`packages`/`icon_url`/`banner_url` URLs, even when they resolve to the same
host, and never extends to any other source's host (ADR 0023). This narrows,
for that one host, the private-destination rule `AGENTS.md` otherwise states
for all downloads.

Same host on another port remains host-eligible but is a different credential
origin. No suffix, subdomain, CNAME-target-name or foreign redirect-host grant.
Before each connection/hop validate all DNS answers (including mapped IPv6),
reject empty/mixed forbidden answers, and pin resolved addresses; preserve
no-proxy/manual redirects, public roots and TLS hostname/certificate checks.

### Trust

`POST /api/catalog/sources/<source>/trust {"trusted": true|false}` sets a
per-source trust flag (default `false` for every source except the fixed
official identities, which are always trusted and cannot be untrusted through
this route). Setting it `true` requires the dashboard to have shown this exact
warning immediately before the request, every time (no "already warned"
skip, since each toggle is a fresh grant):

> Plugins from this source can run in-process, with the same memory access as
> vosu itself. Only trust sources you control or know well.

A `trusted` source's plugins are eligible for `runtime = "in-process"`,
exactly as ADR 0019's eligibility table describes for "a source the user
explicitly trusts". Untrusted-source plugins remain eligible only for
`runtime = "process"`, after the same per-plugin approval 1.x already
requires for user tools (the install plan's `needs_approval` above).

**A6b.7/.8 (approved 2026-11-24):** trust changes immediately invalidate
plans and block new loads under current policy. Previously source-trusted
process plugins and tool backends stop and require approval if now user-trust;
revoking their approval also blocks subsequent loads. The trust response names
a backend `tool.<tool id>`. Running in-process code cannot be
safely unloaded: mark disabled for next load, report **revocation pending
restart**, and leave restart to the user; no automatic daemon restart.
Credential/private permission/hash integrity grants no author trust.
The backend checks provenance/CSRF but cannot attest what a human read:
caller-supplied `warning_shown` is not authority.

#### Process-plugin approval and management (A5.5, approved 2026-11-24)

Approval is the explicit user decision that lets a `user`-trust plugin run
native code under `runtime = "process"`. Only explicitly trusted local
folders can bypass per-build digest approval; noninteractive starts never
grant approval.

**Builds.** A `--plugin <dir>` manifest is handled according to the build:

- **Debug (`debug_assertions`).** A request for `in-process` uses the
  documented developer exception and loads in-process. A request for
  `process` is `user` trust and needs approval.
- **Prerelease release** (a version with a semver prerelease part, D21).
  `--plugin` is accepted without the release-forbidden `test-harness`
  feature, and every such plugin is `user` trust. A request for `in-process`
  is refused at load with `VOSU_ERR_PERMISSION_DENIED`: it is logged and left
  unloaded, never rewritten to `process`. A request for `process` runs only
  after approval.
- **Stable release.** `--plugin` runs only as a user-trust process plugin,
  after approval. The same applies to drop-ins under `<data>/local-plugins/`.

**Approval record.** A record holds:

- the plugin `id`;
- `runtime = "process"`;
- the SHA-256 of the exact `manifest.toml` bytes;
- the SHA-256 of the `[targets.<host triple>].library` bytes for the running
  host;
- the provenance. For M5 this is `{"kind": "development", "path": <canonical
  absolute directory>}`. For M6b it is `{"kind": "installed", "source",
  "version", "package_sha256"}`.

Development records live in `plugins/approvals.json` under the configuration
root, inside the prerelease subdirectory for prerelease builds (D21). The
file is replaced atomically in the same directory and holds one approval per
`(id, provenance)`, either the exact digest record or an explicit local folder
grant. A folder grant binds the canonical absolute path, plugin id, execution
mode and reviewed capability ceiling. It is never used for catalog packages.

**Checking a record.** Every load and every restart, automatic or manual,
checks every bound value. Changed digests on an exact approval, or changes
to a folder grant's identity, runtime or capability ceiling, leave the
plugin `approval_required` rather than executing it. Even with a folder
grant the host re-verifies the fresh library digest from the file it opens
(plugin-abi.md §7.6), so replacing that file after core's check fails startup
with stage `approval`.

**2026-11-26 — installed approvals.** The installed-record publication
(`catalog-installed.json` in the channel-specific `<data>/catalog` root)
owns the sole A5.5 record for an installed plugin. M6b's `approve` list
consents to the pinned archive; commit derives its manifest and library
digests from that verified staged tree and writes the approval in the same
publication as the installed graph. The management routes replace or
remove that same record; they never mirror it to `plugins/approvals.json`.
An official or trusted-source process plugin that needs no explicit approval
must still match both digests from the verified archive. Previously installed
packages with only an archive-level approval lack those executable digests:
the install is retained, but those packages need review before they run.
The approval route revalidates a changed manifest and refuses a changed id,
version or requested runtime; installing different package metadata through
the catalog requires a new plan.

**2026-11-26 ([ADR 0025](../decisions/0025-linux-plugin-user-namespaces.md)).**
The native approval disclosure shows the same fixed Linux user-namespace
wording as the install review. `GET /api/plugins` includes
`"linux_user_namespaces": true` for an opted-in manifest. Adding this request
always needs fresh approval, even for an approved local folder whose library
digest is unchanged.

**Management routes.** These follow "API placement":

- they are on the dashboard listener only;
- every `POST` and `DELETE` needs dashboard-origin provenance plus
  `X-Vosu-CSRF`;
- responses carry `Cache-Control: no-store`;
- `<id>` is percent-encoded.

| Route | Effect |
| --- | --- |
| `GET /api/plugins` | Lists every plugin with `id`, `runtime`, `trust`, `provenance`, `generation`, `state`, `reason`, crash events in the current window and the next restart delay. A plugin that needs approval also has `approval: {"manifest_sha256", "library_sha256"}`. A local process plugin reports `folder_trust` and, when currently approved by digest, `folder_review` with the digests for upgrading the grant. |
| `POST /api/plugins/<id>/approval` `{"manifest_sha256", "library_sha256"}` | Both digests must equal the reviewed ones, or the result is 409 `approval_stale`. For local process plugins only, optional `trust_folder` must equal the displayed canonical package path. Persists the chosen approval, then starts the plugin if needed. Returns 400 `approval_not_applicable` when the plugin does not need explicit approval. |
| `DELETE /api/plugins/<id>/approval` | Removes the record and runs the controlled teardown (plugin-abi.md §7.6). The plugin becomes `approval_required`. |
| `POST /api/plugins/<id>/restart` `{"generation"}` | Manual restart (A5.3) of exactly that generation's plugin. It resets the crash window and the `failed` latch and starts a new generation. |
| `POST /api/plugins/<id>/stop` `{"generation"}` | Controlled teardown of exactly that generation. The plugin becomes `stopped` and is not restarted until a manual restart. |
| `POST /api/plugins/<id>/runtime/{start,stop,restart}` | Invokes the exact eligible in-process plugin's lifecycle action with `{}` and no session. Returns `runtime_state` and `runtime_failure`; it never stops or restarts the vosu plugin instance. |

### Dashboard dependencies

`GET /api/plugins` and `GET /api/tools[/<id>]` include a `dependencies`
array on each listed package. This does not change which plugins the roster
lists: an installed provider can appear as disabled in a consumer's
dependencies without gaining a plugin row. The dashboard overlay details
response (`GET /api/counters/details/<folder>`) includes the same array. Installed
overlay search cards carry it as JSON in `data-dependencies`; their
`data-overlay-package` is the manifest id, not the folder name.

Each entry is `{plugin_id, name, optional, satisfied, capabilities}`.
`capabilities` contains the declared capability ids grouped by supplying
plugin. A plugin is optional only if none of the grouped capabilities is
required. The dashboard uses the install resolver's capability coverage
and version rules: it chooses a running bundled provider first, then the
first other running installed provider. If none is running, it shows a
matching installed provider as disabled (`satisfied: false`). With no
matching plugin, `plugin_id` is `null`, `name` is the capability id, and
`satisfied` is `false`. Satisfied core-only capabilities are not plugin
dependencies. Legacy or unreadable manifests have no declared dependencies.

Each plugin also has `used_by: [{kind, id, name, optional}]`, where `kind`
is `tool`, `overlay`, or `plugin`, and `id` and `name` are the consumer's
manifest identity. These are direct references, including when the supplying
plugin is currently disabled; tools and overlays need not be active to be
listed. This display never installs packages or grants capabilities.

### Plugin controls

A `generation` that is not the plugin's current generation is 409
`generation_changed`. A stale button therefore never acts on a different
generation or a similarly named plugin. The generation is the supervisor's
count of starts (initial load, automatic and manual restart). It only grows
within a daemon run, and core compares it under the same supervisor lock that
begins the next generation or marks the plugin stopped
(`PluginHost::restart_process_generation`/`stop_process_generation`), so an
automatic restart that lands between the dashboard's read and the request
refuses the request instead of letting it act.

Restart and stop apply to `process` instances. For an in-process plugin they
are 409 `requires_daemon_restart`, consistent with A6b.7's "revocation pending
restart".

**Supervised child runtimes.** A loaded in-process plugin can opt in by
declaring all four `<id>.{status,start,stop,restart}` actions on its own
instance, with `cli = true`, `session = "none"` and schemas accepting `{}`.
The dashboard sends only these exact broker actions. They return an object
with `state` (`stopped`, `starting`, `running`, `stopping`, `backoff`, or
`failed`) and an optional `lastFailure` object with `code` and `message`
strings, or `null`. `status` must be read-only and return promptly.

`GET /api/plugins` probes eligible `status` actions in parallel with a
750 ms action deadline. It leaves `state` and `generation` describing the
host plugin instance and adds `runtime_state` and `runtime_failure` for the
child. A failed, timed-out or unrecognized report yields `unavailable`,
not `running`. The failure is `null` unless reported by the runtime; no
other result fields are forwarded. The Plugins page shows that child state
and invokes the runtime controls above. Those commands target the
supervisor and its current child, not a generation from the listing.
Unmanaged plugins have neither new field, and their old controls are unchanged.

**States.** `state` is one of `approval_required`, `starting`, `running`,
`backoff`, `failed` or `stopped`. `reason` names a startup stage or a loss
reason from plugin-abi.md §7.6.

A required bundled plugin's failure stays fatal to the daemon. An optional
external plugin's failure never stops the daemon.

**Noninteractive starts.** A plugin with no dashboard (`VOSU_DASHBOARD=off`) or
no approving user stays `approval_required`. Core logs one WARN per load
attempt naming the plugin and stating that approval needs the dashboard. M5
has no CLI approval, no environment-variable approval and no automatic
approval.

**Implementation (M5 U0, 2026-11-25).**

- **Where.** The approval prompt and the plugin list live on the
  dashboard's Plugins page (`/plugins`,
  `assets/server/dashboard-plugins.js`). Bundled plugins are folded into one
  summary line; `--plugin` packages are listed with their state, reason and
  actions. Cancelling the prompt sends nothing.
- **Listener and credentials.** On the overlay listener, and when no
  dashboard origin is configured, every `/api/plugins` route is 404. A
  mutation without the dashboard origin or with a missing or wrong
  `X-Vosu-CSRF` is 403. An API key never authorizes these routes: no key
  scope covers them.
- **Other refusals.** 400 `invalid_request` (a body that is not exactly the
  documented shape, or a digest that is not 64 lowercase hex digits); 404
  `unknown_plugin` (no loaded plugin has that id) or `unknown_route`; 409
  `busy` (a generation is already starting); 500 `approval_not_saved` (the
  store could not be written; nothing starts) or `start_failed`. A start the
  gate refuses is not an error response: the returned view shows the plugin
  `approval_required`.
- **Listing.** A package that failed to load is listed with `id: null`,
  `state: "failed"`, `reason: "load"` and the error as `detail`, so a refused
  `--plugin` directory (including a stable build's refusal) is visible.
- **Noninteractive.** `VOSU_DASHBOARD=off` belongs to M7. In M5 a
  noninteractive start is one where no approval arrives: the plugin stays
  `approval_required` and the WARN above is logged.
- **Provenance.** Every M5 `--plugin` package has development provenance.

**What the prompt shows.** The prompt is not a catalog installer. It shows:

- the id, provenance, runtime and both digests;
- `provides`, `requires` and `optional`;
- D8's `requires_internal_paths` disclosure;
- a statement that a process plugin runs with the user's OS account rights,
  filesystem and network, and is not sandboxed.

**What M6b depends on.** M6b keeps ownership of source trust, install plans and
A6b.7 revocation semantics, and this section reopens none of them. M6b depends
on two M5 deliverables:

- **Teardown.** The per-plugin controlled teardown and unregistration
  operation (plugin-abi.md §7.6), which untrust, revocation and uninstall
  call. It stops `process` instances and reports in-process code as
  revocation pending restart.
- **Process load.** One process-plugin load path, which takes a validated
  package, its provenance and its approval record. `--plugin` and M6b
  installed plugins share it, and M6b X0 needs it for real installed
  process-plugin load, restart and approval evidence.

#### Official catalog fixtures (X0)

**2026-11-26.** A debug `test-harness` daemon may set
`VOSU_TEST_OFFICIAL_CATALOG` to one exact
`https://catalog.invalid:<port>/…/catalog-v2.json` source URL, with the same
port in `VOSU_CATALOG_TEST_SOCKET=<loopback IP>:<port>`. Add and refresh that
source normally. Only that identity gets official catalog authority: reserved
IDs, D8 eligibility and disclosure, provider resolution, and ordinary catalog
install and load policy (including any approval required for Linux user
namespaces). Catalog receipts, installed provenance and logs mark it
`official-fixture` and/or `fixture: true`, not production official evidence.
The switch cannot change saved source trust. An installed fixture plugin
requires the same fixture selection on restart; a fixture web tool is trusted
and launchable only with that selection and otherwise appears as an untrusted
user tool with fixture provenance. A non-harness or release build never
honors the variable. This is separate from the staged
`VOSU_TEST_OFFICIAL_PLUGIN` fixture and grants no bundled authority.

## 1.x coexistence

Every official repository (vosu-tools, vosulay, vosu-overlays) publishes both
`catalog.json` (1.x, unchanged format and resolution:
`releases/latest/download/catalog.json` or `releases/download/<tag>/catalog.json`)
and `catalog-v2.json` (same resolution pattern:
`releases/latest/download/catalog-v2.json` or
`releases/download/<tag>/catalog-v2.json`) in every release during the 1.x
support window (ADR 0022). A GitHub-shorthand 2.0 source resolves to the
`catalog-v2.json` asset; the generic-URL source form is the literal
`…/catalog-v2.json` URL. 1.x readers reject `catalog_version != 1` and so
ignore `catalog-v2.json` entirely; 2.0 readers reject `catalog_version != 2`
and ignore `catalog.json` entirely. Neither format's fetcher needs to inspect
the other.

AF.4 (owner, 2026-11-24): each official repository's `catalog.json` is a
frozen copy of its last published 1.x catalog, pointing only at immutable
1.x release assets that were packaged independently of the v2 source. The
frozen tags, commits and hashes are in the
[ecosystem release matrix](ecosystem-release-matrix.md#2-repositories-and-frozen-1x-sources).
No v1 metadata is generated around v2 packages, and no 1.x service code is
kept in v2 sources. The end of the 1.x support window is decided separately.

## First-start migration from 1.x

On first 2.0 start, migration is one-time and idempotent (same pattern as
`src/config/migration.rs`'s `tosu.env` migration):

- **Sources**: the existing `catalog-sources.json` list migrates verbatim
  (same source strings, same enabled flags, same order). Every migrated
  source starts `trusted: false` except the fixed official identities, which
  are always trusted; 1.x had no independent "source trust" concept
  (officialness there came from per-installed-item records, not the source
  list), so this is a fresh, stricter default, not a downgrade of anything a
  1.x user had explicitly granted.
- **Installed official tools/overlays**: only a confirmed plan created from a
  resolved official intent carries the old id's presentation preferences to
  the exact new id. It reuses the [1.x replacement machinery](../tools/catalog.md#1x-migrations-in-progress)
  for no-overwrite preference moves and durable retirement; it does not
  overwrite the legacy package with new bytes. Service-tool presentation
  settings use the AF.2 allowlist below instead of moving the whole settings
  file. If there is no matching claim, leave the legacy install unmanaged.
- **User tools**: 2.0 tools cannot run a service, and a 1.x manifest's
  `[service]`/`[api]`/`[[requires]]` cannot be translated into 2.0
  capability ids, so every 1.x user tool migrates to `enabled: false`,
  `status: "disabled"`, `status_detail: "needs-2.0-update"`. Durable data and
  settings are kept untouched, so re-enabling after the author ships a v2
  `manifest.toml` needs no data migration of its own.
- **User overlays** (D20): left enabled; flagged when they use removed APIs.
  Overlays never used the removed host API, so service removal does not
  touch them directly, but an overlay built from the 1.x quickstart
  (`vosu-overlay-quickstart/app.js:449`) subscribes to
  `/websocket/v2/subscribe`, which M4a removes: once that happens, requests
  to a removed route or field are attributed to the requesting overlay (M4a)
  and the dashboard shows a notice with a link to the migration guide (M7);
  the quickstart documents the port. The overlay package stays installed
  and enabled, unmanaged by the 2.0 catalog, and renders normally for any
  field it still receives; only its requests to a route or field M4a
  removed stop working and are the ones flagged, until a
  `kind = "overlay"` `manifest.toml`-bearing update appears.

A4 freezes the attribution policy in
[adapter surfaces](adapter-surfaces.md#a45-removed-route-attribution): validated
installed identity or same-origin overlay path provenance only, never Origin
alone. Unknown is recorded separately. The deduplicated in-memory map holds
at most 128 known overlays with a 24-hour inactivity TTL, plus one unknown
bucket per fixed removed-feature enum; no arbitrary path/referrer logging.
M8's one-time configuration migration removes exactly `ENABLE_KEY_OVERLAY`,
`ENABLE_MANIA_KEY_HIT_ERRORS`, `ENABLE_HIT_OFFSETS`, and
`V2_SUBSCRIPTION_DEBOUNCE`; it preserves `API_V1_SUBSCRIPTION_DEBOUNCE` and
unrelated unknown keys.

**Service tools and cross-kind transfer (AF.2, approved 2026-11-24).** A
1.x official tool with a service becomes a `kind = "tool"` successor with a new
id (`<old-id>-v2`, `vosulay-editor`). Its native code is either the tool's own
[backend](tool-backends.md) (server-pp, downloader, practice, replay-renderer
and skin-studio, since 2026-12-21) or a separate `kind = "plugin"` provider.
`replaces` never names the package's own id or an id of another kind, so it
cannot carry service data or native settings. The successor carries the old
tool's trust and enabled state. The closed AF.2 map copies presentation settings
to the tool's page, and durable data, native settings and write-only passwords
to the tool's backend or to the plugin. A backend's data gets its owner, the
official source, before the first file or setting.
Core runs the map after the target's first successful catalog commit but
before the target's first start, on both install handoff and startup recovery.
An AF.2 collision is reported without blocking start. `lazer-library` has no
web successor; its record leaves catalog management once its row completes.
See the [ecosystem release matrix](ecosystem-release-matrix.md#5-settings-and-durable-data-transfer)
for the closed map, retirement and recovery rules. Legacy data and settings
covered by AF.2 are copied, never moved or deleted.

**A8.2 and A8.3 migration contract (adopted 2026-11-24).** Normal-root 2.0
migration is split into a **durable offline local conversion** and independent
**pending official replacement intents**:

- **Storage roots and journal (`A8.3`).** Migration runs only on normal release
  roots; prerelease/alpha roots (`<root>/prerelease/`, D21) stay isolated and
  read-only-import 1.x sources once, never writing the normal-root migration
  journal, and stable `2.0.0` never silently imports alpha credentials or state.
  Pure CLI invocations (`--help`, `--version`, `logs`, `plugin-host`) never run
  daemon migration. Core records normal-root migration progress in one versioned
  journal, `<config>/migration-v2-journal.json` (format 1, bounded size),
  published via `vosu_sys::platform::atomic_replace` and read via
  `read_published`, alongside the current stores (`<config>/vosu.toml`,
  `<config>/plugins/settings.json`, `<config>/plugins/approvals.json`,
  `<config>/catalog-source-settings.json`, `<config>/catalog-credentials.toml`,
  `<data>/catalog/catalog-installed.json`,
  `<data>/catalog/catalog-install-journal.json`, `<data>/plugins/<id>`, and
  the 1.x `<config>/tools/*` and `<data>/tool-data/*` inputs). See the
  [storage inventory](implementation-plan.md#current-storage-roots-and-migration-journal-a83).
- **Destructive write ordering and recovery (`A8.3`).** Migration runs under
  single-instance / shared operation authority (no core lock held across
  network, filesystem opens, plugin callbacks, or awaits), and recovery runs
  **before** plugin, tool, or catalog discovery or autostart (alongside
  `SourceStore::recover`, `ToolRegistry::recover_replacement`, and
  `InstalledStore::open`). All local inputs are parsed, validated, and
  snapshotted (raw fingerprints and extracted values) into the journal before
  any destructive write. Destination plugin settings
  (`<config>/plugins/settings.json`) are durably published **before** deleting
  moved keys from `<config>/vosu.toml` or deleting readable legacy env inputs;
  canonical `vosu.toml` is durably published **before** deleting readable
  legacy env inputs; and the final `local_conversion_complete` marker is
  written **only after** `plugin_settings`, `core_config`, `catalog_sources`,
  and `user_tools` are all durable. Replay resumes incomplete steps from the
  journal snapshot, never rereads mutated legacy inputs into an already
  committed destination, never reruns completed renames, and performs no broad
  filesystem rollback that could overwrite post-migration user edits.
- **Offline completion and official replacement intents (`A8.2`).** No network
  access is required to finish local conversion and write
  `local_conversion_complete`. Official installed 1.x tools and overlays (plus
  applicable AF.2 cross-kind transfer rows) are persisted in the journal's
  `pending_intents` list. Explicit catalog refresh resolves them from the
  freshly validated snapshots, publishes the changed journal, and updates the
  dashboard summary. Reading the summary does not fetch anything or rerun local
  conversion:
  - queueing an intent **never** marks the replacement installed in
    `catalog-installed.json`;
  - **0** matching same-kind, same-official-source `replaces` claims leave the
    1.x install in place, **unmanaged** (no guessed rename, deletion, or
    fabricated replacement);
  - **1** matching claim resolves an intent. Its dashboard action creates the
    ordinary M6b install plan using `{"migration_intent":"…"}`. The plan pins
    the resolved identity and includes an available AF.2 plugin target if not
    already installed. Neither refresh nor plan creation installs anything;
  - **>1** matching same-kind, same-official-source `replaces` claims record a
    visible **`conflict`** status, never an arbitrary first pick. An
    SDK-rejected catalog contributes no candidates: the diagnostic claim is
    shown as a conflict, while its other intents remain retryable. A later
    valid refresh can clear the conflict;
  - catalog fetch or network errors keep the intent in a retryable pending
    status without falling back to any other source. An unpublished AF.2
    target likewise stays pending;
  - native plugin adds (including dependencies of a replaced web tool or AF.2
    targets) still go through M6b plan confirmation and require exact
    artifact/runtime approvals (and ADR 0025 Linux user-namespace approval when
    declared); migration never grants author trust or auto-confirms native
    execution.
  - for a confirmed same-kind plan, the journal names the intent and the next
    installed-records generation before publication. Recovery at or beyond
    that generation resumes the no-overwrite moves only if the installed
    successor still matches the intent's kind, source and `replaces` claim.
    Otherwise the intent returns to pending. A recovery failure is reported
    for its successor and does not stop unrelated packages from loading.

`GET /api/dashboard/status` lists the intents in `migration_summary`;
`POST /api/migration/dismiss` hides the local-import notices without hiding
intents that still need attention.

## Day-0 release check

The release workflow checks, for the exact fixed official identities
`18-lab-dev/vosu-tools`, `18-lab-dev/vosulay`, and `18-lab-dev/vosu-overlays`,
plus the overlay quickstart `18-lab-dev/vosu-overlay-quickstart`: `GET /repos/<owner>/<repo>/releases/latest`
(unauthenticated GitHub API). Pass requires, for every one of the three
catalog repositories, a response whose asset list contains `catalog-v2.json`;
for the quickstart repository (which is a template, not a catalog source and
so carries no `catalog-v2.json`), pass requires only that its latest release
tag parses as semver with major version `2`. The gate fails closed: a missing
repository, a failed request, timeout, rate limit, malformed response/tag, or
any one of the four checks failing fails the whole gate, with no cached-success
or offline bypass, and 2.0 is not published (ADR 0022).

The gate additionally parses every entry of
`tests/fixtures/upstream/DIVERGENCES.md` under its frozen 5-column table format
(`id | class | scope | reason | closed by`) and fails closed on:

- any `temporary`-class entry (such exceptions must be closed before day-0,
  never merely deleted or reclassified to satisfy the parser);
- any entry whose `class` is missing, ambiguous, or not one of the four defined
  classes (`security`, `contract`, `licensing`, `temporary` — ADR 0021 D6);
- any duplicate `id` or malformed/unparseable ledger row (the parser must never
  silently skip malformed entries).

Correctly scoped permanent `security`, `contract`, and `licensing` entries are
permitted and never fail the gate.

AF.5 (owner, 2026-11-24): vosu-tools, vosulay, vosu-overlays and the
quickstart are released publicly when F ships, so the unauthenticated checks
above stay exactly as written; no credential or private-source exception is
added. Drafts and prereleases never satisfy `/releases/latest`.

**A8.4 publication dependency and candidate evidence manifest (adopted
2026-11-24).** The day-0 HTTP/ledger check stays unchanged and gates **stable
`2.0.0`** publication (never ecosystem-bootstrapping prereleases/alphas). Both
the release workflow (`.github/workflows/release.yml`) and the local final
publication preflight (`scripts/sign-release.py`) must verify a fresh day-0
pass **and** a valid **candidate-bound JSON evidence manifest**
([schema and rejection rules](../testing/verification.md#candidate-bound-release-evidence-manifest-a84))
binding the candidate tag, commit, artifact SHA-256s, latest-alpha own-CI
process smoke receipts (with A8.6's supervisor split), M4b full three-pair
capture pin/inventory, native/package receipts, and the cumulative D17 verdict.
No allow-failure step, stale draft reuse without fresh verification, or manual
bypass is permitted.

## Open questions

(none at this time)

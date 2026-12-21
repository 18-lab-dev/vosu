---
type: Contract
title: "Tool backends"
description: "The [backend] section of a tool package, its catalog mirror, privacy, approval digest, settings, data and lifecycle for vosu 2.0."
---

# Tool backends

A tool may ship native code that only it can use: its **backend**. The decision
is [ADR 0029](../decisions/0029-tool-backends.md). This page is the contract
for the package format and for what the host must do.

**Status, 2026-12-21.** The SDK parses and validates the format through
`PackageManifest::parse_with_backends` and `Catalog::parse_with_backends`. The
host does not run backends yet. Until it does, `PackageManifest::parse` and
`Catalog::parse` refuse them (`manifest.backend-unsupported`,
`catalog.backend-unsupported`). A page is never installed or served without
the backend it needs.

## Which one to write

| You need | Write |
| --- | --- |
| A page that reads state and calls existing actions | A web tool |
| Native code that only your page uses | A tool with a backend |
| State, resources, game support, or actions for anything besides one tool | A [plugin](../plugins/authoring.md) |

## Manifest

```toml
manifest_version = 1
kind = "tool"
id = "downloader-v2"
name = "Beatmap downloader"
version = "0.3.0"
host = ">=2.0.0-alpha.3, <3.0.0"

[ui]
root = "web/dist"

[[optional]]                        # what the PAGE may use
id = "field:vosu.osu.beatmap"
version = "^1.0.0"

[backend]
root = "backend"                    # every path below is relative to this
abi_version = 1
settings_schema = "settings.schema.json"

[backend.targets.x86_64-unknown-linux-gnu]
library = "lib/libdownloader.so"

[backend.targets.x86_64-pc-windows-msvc]
library = "lib/downloader.dll"

[[backend.requires]]                # what the BACKEND may use
id = "action:vosu.osu.beatmap.import"
version = "^1.0.0"

[[backend.actions]]
name = "queue.add"
title = "Queue downloads"
args_schema = "schemas/queue-add.args.json"
result_schema = "schemas/queue.result.json"
session = "none"
```

| Field | Rule |
| --- | --- |
| `root` | Required directory. It holds every file the backend uses. It must not equal, contain or lie inside `ui.root`, `icon` or `banner`, ignoring case (`manifest.backend-root`), so the tool host can never serve a backend file. |
| `abi_version` | Required; `1`. |
| `concurrent_dispatch` | Optional, default `false`; as for a plugin. |
| `settings_schema` | Optional; the same format as a plugin's. |
| `targets` | Required, at least one native target with its `library`. |
| `linux.user_namespaces` | Optional; the [ADR 0025](../decisions/0025-linux-plugin-user-namespaces.md) request, with the same approval rule. |
| `actions[]` | `name`, `title`, `args_schema`, `result_schema` and `session` as for a plugin. `cli` defaults to `false`. `page` defaults to `true`; `false` keeps a command-line action from the page. An action with neither is an error, because nothing could call it. |
| `requires`, `optional` | What the native code may use. Private `field:vosu.osu.internal…` paths are allowed here and stay forbidden in the page's own lists. |

There is no `id`, `runtime`, `provides`, `covers`, `match`, `resource_kinds` or
`root_slots`, and actions have no `version`. Any of them is an unknown field
and makes the manifest invalid. A backend serves files to its page as streamed
[job artifacts](api-v1.md#job-artifacts-af12).

The package's `host` range must start at `2.0.0-alpha.3`, the first vosu that
runs backends, or later (`manifest.backend-host`). An older vosu then skips the
catalog entry instead of rejecting the whole catalog. `>=2.0.0` does not admit
an alpha, so use `>=2.0.0-alpha.3, <3.0.0` until 2.0.0 is out.

## Identity and privacy

Core derives the backend's host identity from the tool id: `tool.<tool id>`.
An action's full id is `tool.<tool id>.<name>`, for example
`tool.downloader-v2.queue.add`. The page passes that id to `vosu.invoke` and
`vosu.start`.

`tool` is a reserved first segment:

- no plugin id may start with it (`manifest.id`);
- no `requires` or `optional` entry of any plugin, tool, overlay or backend may
  name a `field:`, `resource:` or `action:` below it
  (`manifest.private-backend`).

The host must also enforce privacy on every call:

| Caller | Rule |
| --- | --- |
| The tool's own page | Allowed with a live launch session, unless the action has `page = false`. The page declares nothing. |
| Another tool's page | Refused, whatever it declares. |
| A plugin or another backend | Refused, whatever it declares. |
| An overlay, or any client without a launch session | Refused, as for every action. |
| `vosux <tool id> <action>` | Allowed only with `cli = true`. |

**"Own" means the same package, not the same id.** The launch session and the
backend must come from the same discovered package. After an edit, an update or
a `--tool` override, a page with the same id is a different package and cannot
reach the old backend.

**The owner check comes first.** It runs before the action lookup, the session
check and argument validation. Everyone but the owner gets `permission_denied`
for every `tool.` id, whether that action exists or not, so an error never
reveals a name or an argument shape. `permission_denied` is the ABI and core
error; API v1 answers 403 `forbidden`, as for every other refused action. The
whole answer is the same for an existing and a missing action.

`GET /api/v1/actions` is public and must not list backend actions. A backend is
not a capability provider: it takes no part in dependency resolution, `used_by`
or the registrations that packages are validated against. It has no namespace,
so a `PUBLISH_FIELD` is `permission_denied`.

**A missing optional provider never blocks a backend.** The host drops an
`optional` entry whose plugin is not installed before it validates the package,
in the backend's list as it already does in the page's.

When a backend calls a plugin's action, the callee sees the ABI caller
`{"kind": "plugin", "id": "tool.<tool id>"}`. That is the existing wire value
for a native caller. It does not appear in the manifest or on the dashboard.

### Service workers

A service worker outlives the tool that registered it. Without protection it
could answer for the next tool with the same id, take its launch code and use
its backend. vosu therefore keeps service workers away from tools and retires
the ones already registered: see
[service workers](../tools/protocol.md#service-workers) in the tool protocol,
including the one case it does not cover.

### What this protects against

Privacy holds against other pages, overlays and declared capabilities. It does
**not** hold against native code that already runs as the user, such as a
plugin, another tool's backend or any other program. That code can read vosu's
command-line credential, call every `cli` action, read job results and open the
backend's files directly.

## Catalog

A `tools` entry mirrors the backend and lists native packages instead of `any`:

```json
{
  "id": "downloader-v2",
  "name": "Beatmap downloader",
  "version": "0.3.0",
  "host": ">=2.0.0-alpha.3, <3.0.0",
  "optional": [{"id": "field:vosu.osu.beatmap", "version": "^1.0.0"}],
  "backend": {
    "linux_user_namespaces": false,
    "requires": [{"id": "action:vosu.osu.beatmap.import", "version": "^1.0.0"}],
    "optional": [],
    "actions": [{"name": "queue.add", "title": "Queue downloads",
      "args_schema": "schemas/queue-add.args.json",
      "result_schema": "schemas/queue.result.json", "session": "none"}]
  },
  "packages": {
    "x86_64-unknown-linux-gnu": {
      "url": "https://example.org/downloader-v2-linux.zip",
      "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
      "size": 12345,
      "backend_sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    }
  }
}
```

- `backend` is valid only on `tools` entries. With it, every package key is a
  native target and every package has `backend_sha256`. Without it, the only key
  is `any` and `backend_sha256` is an error.
- The entry must equal the package's manifest, including both permission lists.
- Installing the tool also installs what `requires` names, in the page's list
  and in the backend's list.
- The entry stays in `catalog_version` 2 and the manifest in
  `manifest_version` 1. No catalog v2 has been published for a stable vosu yet.

## Approval

### The backend digest

`backend_sha256` is computed by one SDK function, `BackendManifest::digest`,
from an extracted package folder. It covers:

- the tool id and the target;
- the `[backend]` declaration, with only this target's library path;
- the path, size and SHA-256 of every file below `backend.root`.

It does not cover the tool's version, name, page, art or page permissions, or
empty directories. The byte layout is documented on the function and pinned by
a test.

A link, a special file or a name that is not portable (including one that is
not UTF-8) anywhere below the root is an error, never skipped. It refuses the
package at install and at every start. A backend must not write below its own
root: the next start would find other files than the approved ones. Use the
data folder.

### Every start is checked

The installer computes the digest from the extracted package and refuses a
mismatch with the catalog. The installed record keeps that verified digest.

Before **every** start, including automatic restarts, the host computes the
digest again. It must equal the record's digest, even when the source is
official or trusted and no approval is needed. The host then passes the
library's own SHA-256 to the plugin host, as it does for a plugin.

### What is approved

An approval names the tool, the exact source and the backend digest. A tool has
at most one, and a new one replaces it, so going back to an older backend asks
again. Because the digest includes the tool id, an approval never carries over
through `replaces`.

| An update from an untrusted source changes | The user must |
| --- | --- |
| Only the page: files, art, name, version, settings or permissions | Confirm the update. The plan lists added, changed and removed page permissions. |
| Anything in `[backend]` or below its root | Approve the native code again |

Updating keeps an approval whose digest still matches, although the package's
own hash changed. vosu does not store which page permissions were accepted;
confirming the update accepts them.

Official and trusted sources need no approval, with one exception:
`user_namespaces` on Linux always needs it, bound to the same digest.

Installing from an untrusted source asks once. That one review shows the page's
permissions, the native code, the backend's permissions and the page actions.
It says that later versions of the page can call those actions without a new
approval. Accepting it also trusts the tool.

When the user stops trusting a source, its tools' approvals are cleared and
their backends stop.

### Local packages

A package that did not come from a catalog is **local**: a `vosu --tool`
folder, an imported ZIP, or a local build that replaces a catalog tool.

- A local package never inherits a catalog record's trust or approval, even
  when that record stays in place so the catalog version can return. The
  replacement is recorded as local before its files become visible.
- Its backend needs approval of its exact digest, or an explicit grant for its
  development folder.
- **Replace with local build** is one dialog with one confirmation, as for
  plugins. It approves the exact digest of the uploaded build. If the tool's
  data belongs to another origin, the same dialog says so and the same
  confirmation hands the data over.

### What approval does not promise

A backend is not sandboxed. It has the user's file and network access. The
digest says that vosu starts exactly the reviewed files. It cannot stop
approved code from loading other files afterwards. It is stricter than plugin
approval, which covers the manifest and the library but not other files in the
package.

A page from an untrusted source can change without a new approval, and the new
page can call the backend's page actions. A backend should therefore check
every argument, whoever wrote the page.

## Settings

| | Page settings | Backend settings |
| --- | --- | --- |
| Schema | `settings.json` at the package root | `backend.settings_schema` |
| Stored in | `<config>/tools/settings/<tool id>.json` | `<config>/plugins/settings.json`, key `tool.<tool id>` |
| Read by | The page, and any overlay through `/tools/<id>/_settings` | The backend only |
| Secrets | Never readable by the page | Write-only `password` settings, delivered to the backend |

The stores stay separate because page settings are public. The dashboard shows
both in one dialog on the tool's card:

- `GET /api/tools/<id>/settings` gains `backend`, an object with the same
  `settings`, `values` and `secrets` members, or `null`;
- `POST /api/tools/<id>/settings/backend` saves the backend's values;
- `/tools/<id>/_settings` never contains a backend value or key.

## Who owns the data

A backend's settings, secrets and data folder belong to the tool id **and** its
exact origin: the exact catalog source, or `local`. All local packages share the
origin `local`.

Core records the origin before it first creates the data folder or delivers
settings. The record survives uninstalling. It goes away when the user has
deleted both the data and the backend's settings.

A backend whose package has another origin does not start and receives nothing.
Installing or replacing stops until the user chooses:

- **Delete** the old settings and data; or
- **Hand over**: the new origin becomes the owner. Nothing is copied or moved.

The choice names both origins and says whether stored secrets are included. The
same rule applies in every direction, including from the official version to a
local build and back. It is asked once per change of origin: a second local
build of the same tool keeps the data without asking. If a replacement fails and
the old version returns, the old owner returns with it.

A data folder or settings key without a recorded origin counts as another
origin, so vosu asks. A `vosu --tool` folder with the id of an installed tool is
`blocked` for the same reason until the user chooses.

This matters because anyone may use any tool id. The `vosu.` prefix that keeps
official plugin ids for official sources has no equivalent for tools.

## Lifecycle and data

- A backend runs while its tool is enabled, trusted and approved, it owns its
  data, and its requirements resolve. Disabling, untrusting, updating or
  removing the tool stops it.
- Confinement, readiness, restart backoff, the crash limit and shutdown are
  exactly [plugin ABI §7.3–§7.6](plugin-abi.md#73-linux-privilege-drop-and-confinement-before-loading-plugin-code).
- The backend's state, logs and restart control are on the tool's card. It has
  no row on the Plugins page.
- While the backend is not running, the tool is `blocked` and says why. Status
  reads never compute a digest.
- Durable data is `<data>/tool-data/<tool id>`. The backend receives it as
  `data_dir`. Uninstalling keeps data and settings.
- Data and settings are [two separate deletion choices](catalog-v2.md#dependency-only-autoremove),
  as for every package, because settings can hold secrets. For a tool,
  `remove_data` deletes the data folder. `remove_settings` deletes **both**
  settings stores, the page's and the backend's. Kept data and settings are
  listed as leftovers, like a plugin's.
- The owner record goes away only when neither data nor backend settings are
  left. Deleting one and keeping the other keeps the owner, so another origin
  still cannot get what remains.
- The package is one directory. Replacing it stops the backend first, even when
  the backend's digest is unchanged.

## Frozen host shapes

These are fixed now because several parts of the host share them.

**Approval record.**

```json
{
  "id": "tool.downloader-v2",
  "runtime": "process",
  "backend_sha256": "…",
  "library_sha256": "…",
  "origin": {"kind": "installed", "source": "18-lab-dev/vosu-tools"}
}
```

- `origin` is `{"kind": "installed", "source"}`, with `"fixture": true` for a
  test source, or `{"kind": "local", "path"}` with the canonical package folder.
  There is no version or package hash: either would ask again after a page-only
  update.
- A local tool's record is in `<config>/plugins/approvals.json`, in its own
  `backends` list with at most one per tool. A catalog tool's is in its
  installed record, below.
- A plugin's record keeps its current shape. The two are separate strict types.
  A record that is neither is refused, not guessed.

**Installed record.** A tool's record gains `backend`:
`{"backend_sha256", "library_sha256", "linux_user_namespaces", "approval"}`.
The first three are the values verified at install; `approval` is the record
above, or absent. The tool's `target` is then a native target. Its `artifact`,
`process_digests` and outer `approval` belong to plugins and stay empty. A vosu that does not know `backend`
refuses the whole installed-package file. The updater's rollback must expect
that; it is safe, but no catalog package loads until vosu is updated again.

**Data owner.** `<config>/tools/backend-owners.json`:
`{"version": 1, "owners": {"<tool id>": {"kind": "catalog", "source": "…"}}}`,
or `{"kind": "local"}`.

**Tool package identity.** Every discovery of a tool package has its own
identity. Launch sessions carry it, and so does a loaded backend. They match by
identity, never by tool id.

**Loaded backend.** `ToolManifest::backend_host` returns the process host's
manifest and `page_actions`, the full ids the page may call. Core carries both
on the loaded package, with the identity of the package that owns it. An
action's descriptor takes its owner and its page flag from there. Private
actions always have version `1.0.0` on the wire, so a folder grant survives a
new tool version.

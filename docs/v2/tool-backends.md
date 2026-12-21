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
`catalog.backend-unsupported`), so a page is never installed or served without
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
host = ">=2.0.0, <3.0.0"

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
| `actions[]` | `name`, `title`, `args_schema`, `result_schema` and `session` as for a plugin. `cli` defaults to `false`. `page` defaults to `true`; `false` keeps a command-line action from the page. |
| `requires`, `optional` | What the native code may use. Private `field:vosu.osu.internal…` paths are allowed here and stay forbidden in the page's own lists. |

There is no `id`, `runtime`, `provides`, `covers`, `match`, `resource_kinds` or
`root_slots`, and actions have no `version`. Any of them is an unknown field
and makes the manifest invalid. A backend serves files to its page as streamed
[job artifacts](api-v1.md#job-artifacts-af12).

`host` must have a lower bound above the last vosu release that cannot run
backends. Older hosts that skip catalog entries for newer versions then keep
the rest of the catalog.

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

The manifest rule stops honest mistakes and most dishonest packages at install
time. The host must also enforce privacy on every call:

| Caller | Rule |
| --- | --- |
| The tool's own page | Allowed with a live launch session of exactly that tool, unless the action has `page = false`. The page declares nothing. |
| Another tool's page | Refused, whatever it declares. |
| A plugin or another backend | `ACTION_CALL` to a `tool.` action is `permission_denied`. |
| An overlay, or any client without a launch session | Refused, as for every action. |
| `vosux <tool id> <action>` | Allowed only with `cli = true`. |

`GET /api/v1/actions` is public and must not list backend actions. A backend is
not a capability provider: it takes no part in dependency resolution, `used_by`
or the registrations that packages are validated against. It has no namespace,
so a `PUBLISH_FIELD` is `permission_denied`.

When a backend calls a plugin's action, the callee sees the ABI caller
`{"kind": "plugin", "id": "tool.<tool id>"}`. That is the existing wire value
for a native caller. It does not appear in the manifest or on the dashboard.

## Catalog

A `tools` entry mirrors the backend and lists native packages instead of `any`:

```json
{
  "id": "downloader-v2",
  "name": "Beatmap downloader",
  "version": "0.3.0",
  "host": ">=2.0.0, <3.0.0",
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

`backend_sha256` is the SHA-256 of `BackendManifest::digest_input`. It covers:

- the tool id and the target;
- the `[backend]` declaration, with only this target's library path;
- the path, size and SHA-256 of every file below `backend.root`.

It does not cover the tool's version, name, page, art or page permissions. The
exact byte layout is documented on that function and pinned by a test.

The installer computes the digest from the extracted package and refuses a
mismatch with the catalog. The host computes it again before every start,
including automatic restarts, and passes the library's own SHA-256 to the
plugin host as it does for a plugin.

### What is approved

An approval record holds the tool id, the exact source, the backend digest and
the library SHA-256. The tool's record also keeps the page permissions the user
accepted.

| An update from an untrusted source changes | The user must |
| --- | --- |
| Only the page, art, name, version or page settings | Confirm the update; nothing to approve |
| Page permissions: a new entry or a changed version requirement | Accept the listed additions |
| Anything in `[backend]` or below its root | Approve the native code again |

Official and trusted sources need no approval, with one exception:
`user_namespaces` on Linux always needs it, bound to the same digest.

Installing from an untrusted source asks once. That one review shows the page's
permissions, the native code and the backend's permissions, and accepting it
also trusts the tool.

Development folders (`vosu --tool`) and imported ZIPs follow the rules for
local process plugins: exact approval, or an explicit grant for the folder.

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

## Lifecycle and data

- A backend runs while its tool is enabled, trusted and approved, and its
  requirements resolve. Disabling, untrusting, updating or removing the tool
  stops it.
- Confinement, readiness, restart backoff, the crash limit and shutdown are
  exactly [plugin ABI §7.3–§7.6](plugin-abi.md#73-linux-privilege-drop-and-confinement-before-loading-plugin-code).
- The backend's state, logs and restart control are on the tool's card. It has
  no row on the Plugins page.
- While the backend is not running, the tool is `blocked` and says why.
- Durable data is `<data>/tool-data/<tool id>`. The backend receives it as
  `data_dir`. Uninstalling keeps it; "remove data" deletes it.
- The package is one directory. Replacing it stops the backend first, even when
  the backend's digest is unchanged.

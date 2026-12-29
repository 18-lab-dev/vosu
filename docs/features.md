---
type: Feature Map
title: vosu feature map
description: User-facing map of vosu's surfaces with the names the dashboard uses, the code that owns each one, and the check that exercises it.
resource: docs/index.md
tags: [features, dashboard, verification, vocabulary]
---

# Feature map

Use these names when you describe a change or a bug. They are the labels a user sees. The user pages in the [documentation index](index.md#user-documentation) describe the behavior, and the [source map](architecture/source-map.md) lists code ownership.

## Dashboard

The dashboard runs on its own listener (`DASHBOARD_PORT`, [ADR 0016](decisions/0016-separate-dashboard-origin.md)). The header has a **Diagnostics report** button and an update banner (**Update vosu** / **Later**). The status strip shows save state and connection state. Under the header, the **Needs attention** strip lists everything that needs the user (plugins awaiting approval or failing, tools that need approval, a decision or a restart, are invalid or untrusted or have an update, **Memory reading permission needed**, a failed update, **Restart vosu to finish**, **Imported from vosu 1.x**), one line each, with **Hide**/**Show** (`assets/server/dashboard-attention.js`).

Overlays, Tools and Plugins share a list toolbar (`assets/server/dashboard-list.js`): filter chips with counts (**All**, **Needs attention** and per-state chips), **Sort** (**Needs attention first**, **Name**; overlays **Pinned, then folder**, **Name**, **Author**) and, on Overlays and Tools, a **Grid**/**List** view remembered per page. Tool and plugin rows show one action for their state and a **⋯** menu for the rest.

| Page | Path | What the user does there | Owner | Exercised by |
|---|---|---|---|---|
| **Overlays** | `/` | Installed overlay cards: preview, URL bar (click copies the OBS URL, Shift-click opens it), pin toggle, **⋯** menu (**Enlarge preview**, **Move pin earlier/later**, **Open in browser**, **Copy resolution**, **Open folder**, **Nickname and URL…**, **Delete**), per-overlay **Settings for …** dialog, search, **Grid**/**List** view (previews load as cards come into view; List loads none), **All**/**Needs attention**/**Pinned** chips | `src/runtime/render.rs`, `assets/server/homepage*.{js,css}`, `assets/server/dashboard-overlays.js`, `src/counters/` | `tests/dashboard_smoke.py`, `server_compat` |
| **Available** | `/available` | Community catalog (upstream tosu.app) and catalog-source overlays: install, update, required-tool offers, third-party disclosure | `src/server/catalog.rs`, `assets/server/dashboard-catalog.js`, `src/counters/` | `tests/dashboard_smoke.py`, `tests/catalog_art_smoke.py` |
| **Tools** | `/tools` | **Installed tools**, a **List** (default) or **Grid** of rows with one action (**Open**, which mints a launch session, **Trust…**, **Enable** or **Review in Plugins**; for a tool with native code also **Review…**, **Choose…**, **Restart** or **Reinstall…**), a **⋯** menu (**Settings**, **Restart**, **Logs**, **Disable**, **Replace with local build…**, **Use the catalog version…**, **Revoke approval…**, **Uninstall…**) and the tool's name opening **Details**; one **Settings** dialog for the page and the native code; the question whether a version may use or should delete **stored data** of another one; **Data and settings of removed tools**; **Update available**; **Available** catalog tools installed through a reviewed plan (one confirmation); catalog-installed tools and overlays (folded **Tools and overlays from catalogs** list) with uninstall and **Keep** | `src/tools/`, `src/server/catalog_api/`, `assets/server/dashboard-tools.js`, `assets/server/dashboard-tool-backend.js`, `assets/server/dashboard-catalog-browse.js`, `assets/server/dashboard-catalog-flow.js` | `tests/tool_catalog_smoke.py`, `tests/tool_host_smoke.py`, `tests/catalog_art_smoke.py`, `server_compat` |
| **Plugins** | `/plugins` | **Installed plugins** (native code vosu loads: `--plugin`, local and catalog-installed, with **bundled plugins** folded), one row each with a status column, one action (**Review…**, **Start**, **Restart** or **Settings**), a **⋯** menu (**Logs**, **Restart**, **Stop**, **Trust folder…**, **Revoke…**, **Keep**, **Uninstall…**) and **›** details, with source trust, runtime, approval review and revoke, process **Restart**/**Stop**, failure reasons, per-plugin **Settings** (passwords write-only), **Keep**/uninstall, and the *revocation pending restart* state that only a restart of vosu clears; **Add support for …** game offers; **Available** catalog plugins installed through a reviewed plan (D8 disclosure, approvals, one confirmation) | `src/runtime/plugin_management.rs`, `src/server/catalog_api/`, `assets/server/dashboard-plugins.js`, `assets/server/dashboard-catalog-browse.js`, `assets/server/dashboard-catalog-flow.js` | `tests/tool_catalog_smoke.py`, `tests/dashboard_smoke.py`, `tests/tool_host_smoke.py`, `server_compat` |
| **Settings** | `/settings` | **General** (Overlays directory, Open dashboard at startup, Start at login on Linux), **Server** (Listener/Dashboard address and port, Allowed IP addresses; changes are applied and then confirmed), **Game data** (poll intervals, pp calculation, key overlay, mania scroll speed and per-key hit errors), **Advanced** (debug logging, multiplayer commands), **Catalog sources**, **API keys**, overlay settings **profiles** | `src/runtime/render.rs`, `assets/server/homepage-settings.js`, `crates/vosu-core/src/config/` | `config_compat`, `server_compat`, `tests/dashboard_smoke.py` |

## Outside the dashboard

| Feature | Surface | Owner | Exercised by |
|---|---|---|---|
| Tray | **Open dashboard**, **Quit** | `crates/vosu-core/src/desktop/tray.rs` | manual (needs a desktop session) |
| Second launch | Opens the running instance's dashboard and exits | `crates/vosu-core/src/app.rs`, `crates/vosu-core/src/desktop/` | `daemon_smoke` |
| Setup | `vosu --setup` (Linux process-event capabilities), or **Grant permission** on the dashboard's **Memory reading permission needed** line; a running vosu applies the grant by restarting itself in place ([ADR 0028](decisions/0028-apply-setup-by-in-place-reexec.md)) | `crates/vosu-sys/src/platform/{linux/,reexec.rs}`, `crates/vosu-core/src/runtime/{cli,capability_apply,control}.rs`, `assets/server/dashboard-status.js` | `process_memory` (native), `daemon_smoke` (`capability_restart`), `dashboard_smoke` |
| Plugin action CLI | `vosux` / `vosu x` `<plugin-id> <action> [json] [--detach] [--session <id>]`; the 1.x tool form and its options were removed in M7 | `src/vosux.rs` | `api_v1_compat` (`cli::vosux_production_action_routes`), `vosux` unit tests |
| Game state APIs | `/json`, `/json/sc`, `/json/v2`, `/json/v2/precise`, WebSockets, selected-field v2 subscriptions | `src/api/`, `src/server/`, `src/state/` | `state_api_compat`, `server_compat`, `performance_invariants` |
| Current game files | `/files/beatmap/…`, `/files/skin/…` | `src/server/files.rs` | `server_compat` |
| Overlay settings profiles | `/api/counters/profiles`, brokered commands | `src/counters/`, `src/server/` | `server_compat`, `config_compat` |
| Native overlay brokers and API keys | broker token, scoped keys | `src/server/auth.rs` | `server_compat` |
| Lazer offsets | automatic cache → embedded asset → local generator | `crates/vosu-osu-reader/src/offset_generator.rs`, `crates/vosu-osu-reader/src/memory/lazer_loader.rs` | unit tests; nightly lazer offset canary |
| Self-update | **Update vosu**, rollback, crash recovery | `crates/vosu-core/src/updater/` | `updater_compat`, `updater_native`, `vosu-release-smoke`, updater property tests |
| Diagnostics report | **Diagnostics report** | `crates/vosu-core/src/report/` | unit tests (escaping) |

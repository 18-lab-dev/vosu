# ADR 0017: Host tools on the overlay listener under a reserved `/tools` prefix

Status: accepted. For vosu 2.0, [ADR 0019](0019-plugin-runtime-and-trust.md) supersedes its tool services and its rejection of in-process plugins and a native plugin ABI.

## Context

Practice and analysis utilities (rate changers, skill trackers, difficulty calculators) each reimplement process discovery, memory reading, settings, storage, and an HTTP server. vosu already owns game state, beatmap files, calculation, and a dashboard. Tools should consume those services instead, in any language, and share work: a difficulty calculation should run once and serve every consumer.

## Decision

Add **tools** as vosu's first extension type, specified in the [tool protocol](../tools/protocol.md):

- Tools are out-of-process. A `tool.toml` manifest declares identity, an optional static UI, an optional supervised service, API routes, dependencies on other tools, and requested host permissions. No native plugin ABI.
- Tools are served on the **overlay listener** under the reserved `/tools/` prefix: UIs at `/tools/<id>/`, proxied service APIs at `/tools/<id>/api/`. No additional listener or user-visible port. No overlay may be installed, served, or configured as `tools`.
- The dashboard listener gains a Tools page and management APIs, following ADR 0016: lifecycle, trust, settings, logs, and data actions are dashboard-origin mutations with CSRF.
- Tools may depend on other tools. A dependent tool calls its dependencies through the same proxy with its per-launch token, so shared providers (for example the first-party difficulty provider) compute and cache once.
- Services bind loopback port 0, announce readiness on stdout, authenticate every forwarded request with a per-launch token, and exit when stdin closes.
- Tool roots are watched and `--tool <directory>` runs a development tool from any checkout, restarting it when its executable changes, so authors iterate without packaging or restarting vosu.
- Official tools are distributed separately through the vosu-tools HTTPS catalog. Size and SHA-256 verification, hardened ZIP extraction, manifest identity checks and atomic replacement precede trust. This preserves the daemon updater's single-root-executable archive validation. No tools or SDK are embedded in vosu releases.
- Tools may declare optional `[cli]` argv. `vosux` (argv[0] dispatch in the
  same executable) and `vosu x` discover the running daemon through private
  `broker.json`, then spawn directly with inherited terminal streams. The CLI
  path bypasses daemon startup, locking, tray, logging and updater work.
- The native broker can mint bounded, revocable, 24-hour CLI sessions. Unlike
  service tokens, CLI tokens can write their own tool API as well as declared
  dependencies, keeping the service the single writer of shared tool data.
  The launcher revokes after child exit. Tools never receive the broker token.
- [vosulay](https://github.com/18-lab-dev/vosulay) is an optional official out-of-process tool, not an embedded overlay engine. It owns its rendering and manager and retains standalone mode, preserving [ADR 0008's boundary](0008-external-in-game-overlays.md). A voluntary status-0 service exit means `stopped` (`exited`), not a crash; even `always` tools wait for manual start or the next vosu launch.
- One design system for the dashboard and every 18-LAB tool. vosu serves it at `/tools/_host/v1/theme.css` (the dashboard's tokens plus shared `v-` components, documented in [the design guide](../tools/design.md)), and the bridge applies the dashboard's mode as `data-theme`. Tools are told apart by their manifest `icon` and 3:1 `banner` (and catalog HTTPS `icon_url`/`banner_url`) on dashboard cards, not by their own palettes. An earlier iteration gave each tool its own visual identity; user testing found the tools inconsistent and less 18-LAB-like, so the shared, calmer system replaced it.

### Write authority on a shared origin

Tool UIs share the overlay origin, so overlay JavaScript can read anything a tool UI can read and can load tool pages. Tool APIs therefore split routes into `read` (open, like other overlay reads) and `write`. Write routes require either a dependent tool's token or a **UI session** that only the dashboard can mint: Open requests a single-use launch code with CSRF and passes it in the URL fragment of a new, opener-less tab, where the bridge exchanges it for a session held only in that document's JavaScript memory. A UI opened directly, or reloaded, is read-only until opened from the dashboard again.

The session is deliberately never written to `sessionStorage`, `localStorage`, IndexedDB, or cookies: all of them are scoped to the origin, not the tool path, so an overlay that later loads in the same tab (or a window that inherits a copy of `sessionStorage`) could read it. An earlier `sessionStorage` design was reproduced as exploitable this way. Losing write access on reload is the accepted cost.

This is still weaker than an opaque-origin sandbox. Any same-origin document holding a script reference to the tool document — a window the tool UI opens without `noopener`, or an overlay the tool UI frames — can reach its live bridge, so tool UIs must not do either. Opaque-origin UIs were rejected because they lose storage, module loading, and workers, which tools need, and the dashboard origin must stay free of third-party JavaScript (ADR 0016).

### Trust

Only tools installed from the exact default source identities `18-lab-dev/vosu-tools` and `18-lab-dev/vosulay` are `official` and automatically trusted. Exact shorthand identity survives removal/re-addition; tagged and URL variants do not gain trust by resolving to the same repository. These sources use the ordinary source resolver, not privileged transport. The explicit identity allowlist avoids trust expansion through URL equivalence or redirects. Catalog sources are user-configurable and ordered; other catalog tools and manually installed tools are `user` and remain untrusted until approved on the dashboard. Integrity checks do not establish author trust. Overlays from these sources have no tool trust gate and retain the existing third-party JavaScript disclosure. Services run as the user's OS account: host permissions constrain only vosu APIs, not an OS sandbox.

## Rejected alternatives

- **Separate tools listener or dashboard-origin tool UIs**: an extra port to configure and expose, or third-party code with management authority.
- **In-process plugins**: crashes, dependency conflicts, and language lock-in inside the memory-reading daemon.
- **Tool marketplace, dependency resolution/installation, native plugin ABI, OS sandboxing**: deferred; 1.2.0 establishes the contracts they would extend.

## Consequences

Overlays can consume tool data (for example current skill ratings) with plain `fetch`. Disabling a tool keeps its data. Tools never receive the dashboard CSRF token, native broker credential, or API keys. A user tool's manifest permissions are informational at the OS level.

## Amendments

**2026-11-24** (A7.2, M7 contract freeze; full text in the
[tool protocol transition inventory](../tools/protocol.md#20-transition-inventory-a72)
and [API v1 "Tool launch sessions"](../v2/api-v1.md#tool-launch-sessions-a72)):
M7 deletes tool services, readiness, ports, service and CLI tokens, the
`/tools/<id>/api/*` proxy, the host API (`self`, `settings`, `context`,
`overlays`), the v1 bridge and the CLI host routes, and the vosux tool form,
as [ADR 0019](0019-plugin-runtime-and-trust.md) decided. The reserved `/tools`
prefix on the overlay listener, dashboard-minted single-use launch codes,
page-memory-only sessions, the shared theme and design system, tool art and
the read-only `_settings` view stay, each by exact method and path. Core, not
the tool host, owns the launch codes, sessions and action authority. A
session authorizes only API v1 action and job routes for its own jobs.

**2026-12-21** (service workers). A tool's service worker outlived the tool:
after a reinstall under the same id it answered the new tool's launch and
could exchange its code. An overlay's worker could also read the code, because
`clients.matchAll` lists every tab's URL, fragment included. Core now refuses
service worker scripts whose scope could cover `/tools/` and retires those
already registered. It keeps usable launch codes out of URLs by opening tools
through a launch page that hands the code over in `window.name`. Overlay
workers stay allowed: their scope is the overlay's own folder. Refusing with a
404 was rejected because browsers keep the old worker, and `Clear-Site-Data`
because it also deletes overlays' saved settings. See the
[tool protocol](../tools/protocol.md#service-workers).

# Changelog

All notable user-visible changes to vosu are documented here. Older sections are retained release history and use the product names and artifact names that were current at the time.

## Unreleased — 2.0 authoring and migration

- An overlay gets the values of its password settings only at an address vosu
  knows: an IP address, `localhost` or a name listed in `ALLOWED_IPS`. Opened
  from a file it still works, without them: use its `http://127.0.0.1:24050/…`
  address, or give its command socket an API key. Under a name that is not
  listed it does not load properly, as before; the log names such a name once.
  See
  [Network access](docs/configuration.md#network-access).
- Linux: vosu copies the settings and overlays of tosu at its first start and
  leaves tosu's own files alone, so you can go back to tosu. Before, it moved
  them and deleted tosu's file where both had one. The copy runs once and only
  if vosu has no settings or overlays yet. An interrupted copy is finished at
  the next start. See
  [Coming from tosu](docs/migration/from-tosu.md#what-vosu-takes-over).
- A program that is only named like osu!, such as a wrapper script or a test
  stand-in, no longer appears to overlays as a game or takes the focus from the
  one you play. vosu waits for a real client's files, then ignores the program
  and logs one line. New lazer versions, forks and tournament clients still count.
- Linux: osu!lazer started from an AppImage file named `osu!…` is read, and
  lazer running beside osu!stable is no longer reported as stable.
- A request from a device outside `ALLOWED_IPS` is refused before its `Origin`
  or `Referer` is read. Before, a crafted header could crash vosu from any
  device that could reach the port, for example with `SERVER_IP = "0.0.0.0"`.
  `Origin` is now limited to 1 KiB and `Referer` to 8 KiB.
- vosu can no longer crash while it stops, or after a plugin failed to start,
  because a plugin that runs inside vosu, such as vosulay, still has a thread
  running.
- Crafted JSON that nests past the depth limit is refused instead of crashing
  vosu. JSON `mods` for `/api/calculate/pp` are limited to 8 KiB.
- A removed tool can no longer take over the next tool installed under the
  same id. Tools can't register service workers, and workers registered
  earlier are removed when you open a tool. Overlays keep theirs, but can't
  read a tool's launch code from its address any more. Ordinary web workers
  still work. The launch URL from `POST /api/tools/<id>/launch` now opens
  `/tools/_host/v1/launch` and carries `vosu-launch` in its query instead of
  the fragment. See [Service workers](docs/tools/protocol.md#service-workers).
- Tools and overlays that use WebAssembly start faster: the browser can now
  compile the code while it downloads, and no longer logs a warning about its
  type.
- A tool can bring its own native code and is still one thing on the
  dashboard: one entry on **Tools**, one version, one approval and one
  **Settings** dialog. Before, such a tool needed a separate plugin with its
  own version, approval and settings. One review shows what the page and the
  native code may do and what an update changes. The entry shows a problem only
  when there is one, with the one action that helps. When a version from
  another source would take over a tool's stored data, vosu asks first.
- One package that names a plugin nobody offers no longer hides its whole
  catalog. If the plugin is optional the package installs without it; if it is
  required, only that package can't be installed, and its review says why.
- **Tools** lists the data and settings that removed tools left behind.
- **Replace with local build…** on a tool asks once: it approves exactly that
  build and says which stored data it takes over. **Use the catalog version…**
  goes back.
- **Settings** dialogs say next to each password whether one is saved.
- Linux: granting memory-reading permission no longer needs a restart. When
  vosu is running, `vosu --setup` tells it to restart itself in place with
  the new permissions and prints the result; the dashboard's **Memory reading
  permission needed** line gains **Grant permission**, which shows the same
  authentication prompt and reloads the page once vosu is back. The process
  ID and listening sockets survive, so overlays reconnect on their own. See
  [ADR 0028](docs/decisions/0028-apply-setup-by-in-place-reexec.md).
- Linux process plugins now require kernel 5.8 or later so timed channel
  waits and shutdown can drain wakeups without blocking. This does not affect
  core or in-process plugins.
- The dashboard stays scannable with tens of overlays, tools and plugins. One
  **Needs attention** strip replaces the stacked banners; Overlays, Tools and
  Plugins gain filter chips with counts (**All**, **Needs attention** and
  state), a sort and, on Overlays and Tools, a remembered **Grid**/**List**
  view. Tool and plugin rows show one action for their state and move the
  rest into a **⋯** menu, plugin details fold open per row, and overlay
  previews load only as cards come into view. See
  [Dashboard at scale](docs/architecture/dashboard-ux.md).
- Lazer: the results screen that osu! 2026.1223.1 added behind the **Use new
  results screen** setting is recognised. Overlays switch to the results state
  and get the full score, as with the old screen. Before, vosu reported the main
  menu and no result.
- Lazer: watching another player in osu! 2026.1223.1 is reported as spectating
  again, and its new osu!catch mod Rotten Fruits appears among the selected mods.
- **Plugins** can trust a local process-plugin folder across rebuilds. Approval
  is still required for a different folder or new capabilities, and folder
  trust can be revoked from the plugin card.
- Web-tool authors can list exact local development-server origins with
  `DEV_TOOL_ORIGINS` in `vosu.toml`. A new
  [Hello plugin](examples/plugins/hello-plugin/) demonstrates building,
  loading, configuring and checking a native plugin.
- `vosu-package-check` checks tools that have their own native backend, and
  `--backend-digest` prints the digest their catalog entry needs. A new
  [Hello backend](examples/tools/hello-backend/) shows the smallest such tool.
- Windows offers an optional per-user installer with a Start Menu shortcut and
  Start at login. A fresh copy in OneDrive or in a read-only folder uses Windows
  profile storage; existing portable data stays in place. Installed copies
  still update automatically from the portable ZIP.
- Import or drop a local ZIP on **Overlays**, **Tools**, or **Plugins**.
  GitHub-style enclosing folders are accepted; local conflicts offer replacement.
  Catalog-managed packages are protected. Imported tools and plugins need
  fresh trust or approval, even when replacing a trusted local copy.
- Updating a tool or its provider plugin after a breaking change now updates
  both in one reviewed plan. Before, each update was refused because of the
  other's installed version, and only uninstalling helped.
- Updating a plugin that was installed for another package no longer marks it
  as installed by you, so it is still removed with the last package that needs
  it. **Keep** marks it as yours.
- Uninstalling lists the stored data of every package it removes, with folder
  and size, and lets you choose which to delete. Before, removing a tool "with
  data" silently left its plugin's data behind. **Plugins** and **Overlays**
  also list what already removed plugins and overlays left, so you can delete
  it. Saved settings, which can include passwords and API keys, are always a
  separate choice. Nothing is deleted unless you select it.
- A catalog can list packages that need a newer vosu, even in a format this
  version does not know. The dashboard names them and what they need, and the
  rest of the catalog keeps working. Before, one such entry made the whole
  catalog invalid.
- Install plans offer optional plugins that the selected package can use, such
  as Lazer library for Skin studio. They are off by default and are never
  installed unless you select them.
- Stable upgrades can review official 1.x replacements from the migration
  banner. Check the catalogs, then review and confirm the usual install plan.
  Supported legacy data and settings transfer before the new plugin starts;
  existing 2.0 data is kept and a collision is shown rather than blocking
  startup.
- **Plugins** reports the supervised vosulay runtime separately from the loaded
  plugin and offers **Start**, **Stop**, and **Restart**. Its default backend
  follows vosu's overlay listener; the vosulay tray opens the editor directly.
- New [plugin](docs/plugins/authoring.md) and [overlay](docs/overlays/authoring.md)
  authoring guides and a [1.x → 2.0 migration guide](docs/migration/2.0.md)
  cover the web-only tool model, the native approval boundary, alpha's
  read-only settings import, dual catalogs and the approved stable
  data/settings transfer. Adapting an overlay does not require native
  permissions or access to private paths.
- The independent `vosu-plugin-api` SDK versions `1.0.0-alpha.1` and
  `1.0.0-alpha.2` are published on crates.io. Both use ABI v1; alpha.2
  adds job artifacts. The application's version and package `host`
  requirement are separate.
- The [API field differences reference](docs/v2/field-differences.md) explains
  compatibility quirks, 1.x removals and API v1 replacements for overlay and tool authors.
- API v1 reports stable osu!standard's combo-end bonus counts as `legacyGeki`
  and `legacyKatu` in live and result statistics. Compatible feeds are unchanged.
- Game-file requests with a stale `If-Range` validator return the full file
  instead of a partial response.
- Live osu! performance calculations and state updates for overlays and tools
  do less CPU work without changing the published data.
- Calculating performance without supplying precomputed difficulty now respects
  `passed_objects`, so the result uses the requested prefix instead of the full map.
- osu!stable: judgement counts, combo and mode are no longer held back while
  vosu searches osu!'s memory for the mania scroll speed, which it does at the
  first mania play after osu! or vosu starts.
- osu!stable: judgement counts and combo no longer stay at zero for a play
  whose map vosu cannot read or calculate, such as some O2Jam conversions; only
  pp, stars and graphs are missing. Counts osu! runs through while it loads a
  map no longer flash on overlays either.
- Judgement counts, combo, score, hit errors and game time no longer wait for a
  map that takes long to calculate. pp, stars and graphs follow when they are
  ready, and until then read as empty instead of showing the previous map's
  values. This also applies to maps that cannot be calculated.
- Maps with hundreds of thousands of timing points load in under a second
  instead of more than half a minute.
- Stars, pp and maximum combo now include long notes written without a colon
  after their end time, as in most O2Jam conversions. vosu dropped them, so
  such maps showed far too few stars. This also applies to
  `/api/calculate/pp`.
- Stars, pp and strain graphs now include every object on osu! and mania maps
  where a slider or long note ends after the last object. vosu left out the
  objects after it, which lowered the values by up to 0.4 stars on real maps.
- Stars, pp and strain graphs with Hard Rock or Easy are right again in osu!,
  taiko and catch. vosu applied the change in circle size, approach rate,
  accuracy and slider speed twice, which put stars off by 15% on a typical
  osu! map with Hard Rock. The displayed CS, AR, OD and HP were already right.
- osu!stable: pp with misses or a broken combo no longer changes with Hard Rock,
  Easy or Difficulty Adjust in a way osu! does not, because misses are now
  estimated from the map's own values.
- osu!: pp for plays with misses now matches osu! to the last digit. It was off
  by up to about 0.1% because a note without reading difficulty was counted.
- osu!catch: stars, pp and strain graphs now match osu!'s own calculator. They
  were slightly off on almost every map with sliders, and far too high on maps
  with objects outside the playfield. A slider shorter than a millisecond no
  longer stops the calculation.
- osu!catch: stars and pp with osu!'s new **Rotten Fruits** mod match osu!.
- Mods and mod settings that vosu does not know yet, or cannot read, no longer
  stop the calculation of stars and pp. osu!'s new **Perfect timing** setting for
  Relax also works with `/api/calculate/pp`.
- osu!stable plays: pp estimates misses from the score as osu! 2026.1223.1 does.
  This changes pp on a few maps where osu! got stable's score multiplier wrong
  before, and for plays with a score of 0, as with Relax.
- Objects placed outside the playfield are moved to its edge, as osu! does. This
  changes stars and pp of such maps in all modes. Maps saved in osu!lazer's
  editor keep the decimals of object positions, so their stars match osu!.
- osu! stars and pp match osu! 2026.1223.1 on long maps in the last digits too.
  They were off by at most 0.0002%.
- osu! maps with the old **catmull** slider type now match osu!. Their stars and
  pp were off by up to 0.4% in our tests.
- Maps saved in osu!lazer's editor: stars and pp are now right with straight or
  repeated points in **perfect curve** and **catmull** sliders. They were off by
  up to 14% in our tests.
- Very old maps (file format 3 and 4) now show the same stars and pp as in osu!.
  They were slightly off in most cases.
- A slider without any length no longer adds its repeats to the maximum combo, as
  in osu!. A few maps use such sliders for combo that no player can get.
- osu!stable tournament client: the first search for multiplayer chat no
  longer holds back the other tournament values.

## Unreleased — 2.0 M8

The in-tree application version remains `2.0.0-alpha.3` until the stable `2.0.0` release cutover.

- **Hardened plugin settings store (M8-L1):** `PluginSettingsStore` (`<config>/plugins/settings.json`, format v1, 4 MiB cap) now publishes via `atomic_replace`/`read_published`, enters a fail-closed state with redacted diagnostics on corruption or unsupported versions instead of overwriting data, and provides schema-validated `import_missing_overrides` preserving existing valid overrides and explicit `false`/`0`/`""` values.
- **Normal-root 1.x → 2.0 migration and settings cutover (M8-L2):** Added the crash-recoverable offline migration engine (`crates/vosu-core/src/migration/`, `<config>/migration-v2-journal.json`) for release roots (prerelease roots remain isolated). Deleted Bridge B2 and core's M7 `STATIC_FOLDER_PATH` seeding: `vosu.osu`'s five settings (`CALCULATE_PP`, `POLL_RATE`, `PRECISE_DATA_POLL_RATE`, `SHOW_MP_COMMANDS`, `READ_MANIA_SCROLL_SPEED`) and `vosu.overlayhost`'s `static_folder_path` now live exclusively in `<config>/plugins/settings.json` (edited under **Tools → Plugins** via `GET`/`POST /api/plugins/<id>/settings`). Migration strips the 6 moved keys and 4 retired keys (`ENABLE_KEY_OVERLAY`, `ENABLE_MANIA_KEY_HIT_ERRORS`, `ENABLE_HIT_OFFSETS`, `V2_SUBSCRIPTION_DEBOUNCE`) from canonical `vosu.toml`, copies 1.x catalog sources verbatim with exact-official-only trust, disables 1.x `tool.toml`-only user tools (`needs-2.0-update`) while leaving durable data/settings and user overlays intact, and records offline official replacement `pending_intents` plus closed AF.2 copy-only data/settings transfers. Covered by the 27-test native `migration_compat` corpus.
- **Fail-closed day-0 release gate (M8-L3 G0):** Added `scripts/check-day0.py` and `scripts/day0_evidence.py`, wired into `.github/workflows/release.yml` and `scripts/sign-release.py` for stable `>= 2.0.0` tags. Verifies unauthenticated latest releases for `18-lab-dev/vosu-tools`, `18-lab-dev/vosulay`, `18-lab-dev/vosu-overlays` (`catalog-v2.json`), and `18-lab-dev/vosu-overlay-quickstart` (SemVer major 2), strictly validates `tests/fixtures/upstream/DIVERGENCES.md` (rejecting any `temporary` or malformed row), and verifies the candidate-bound format-1 release evidence manifest.
- **Standalone C ABI header asset and 2.0 release smoke (M8-L4 R0):** `scripts/package-release.py` and the release workflow now publish `vosu_plugin.h` (`include/vosu_plugin.h`) as a standalone signed release asset alongside the unchanged two-entry daemon ZIPs and Linux packages. Modernized `vosu-release-smoke` to validate vosu 2.0 production binaries (all 7 bundled plugins, absence of `test-harness` endpoints, `vosu plugin-host` argument rejection, `/api/ingame` 404 policy, and Windows job process cleanup).

## Unreleased — 2.0 M7

- Catalog-installed process plugins now start in supervised plugin hosts
  after approval, including after vosu restarts. Manage their approval and
  lifecycle from the Plugins section. Updates and uninstalls stop the old
  host before moving its files; changed bytes require new approval.
  Development approvals and catalog-installed approvals are kept
  separately. On Linux, process hosts require kernel 5.8 or later and
  seccomp, but do not require `--setup`; they never inherit its file
  capabilities. The fifth unexpected loss in five minutes latches that
  host as failed until a manual restart.
- Plugins can subscribe to session events from `create`; vosu replays existing
  sessions once the plugin is ready. Demand-driven providers such as Map
  analysis can now see sessions without waiting for a direct action.

- Process plugins can request Linux user namespaces, with explicit
  per-artifact approval. This lets plugins such as the replay renderer use
  Chromium's sandbox. The install plan and approval prompt disclose the
  request; other plugins and Windows launch behavior are unchanged.
  Packaging an opt-in requires the published `vosu-plugin-api`
  `1.0.0-alpha.3` checker or later; older checkers reject the runtime table.
  The native ABI remains v1.
  Plugins using `[runtime.linux]` must declare `host = ">=2.0.0-alpha.2, <3.0.0"`;
  the published `2.0.0-alpha.1` does not support that table.

- Fixed a process-plugin disconnect when concurrent sends published acknowledgement IDs out of order.

- Session-bound actions can now run against sessions owned by another plugin.
  The provider learns the session handle before the action is invoked.
  The provider can subscribe to that session's state from the action handler.

- Shutdown closes the overlay command and API v1 subscription WebSockets and
  waits for their workers before destroying plugin instances. Slow plugin
  cleanup no longer leaves these connections open.

- Isolated test-harness discovery detaches fixture sessions when their processes
  exit and does not attach to a recycled PID.

- Plugin settings: the Tools page has a **Settings** dialog for every
  non-bundled plugin, catalog-installed ones included, served by the new
  dashboard-only `GET`/`POST /api/plugins/<id>/settings`. Values come from
  the plugin's validated `settings.schema.json` with its defaults applied;
  `password` values are never shown again (blank keeps the stored one,
  **Clear** removes it, and a failed save clears what was typed). A save is
  validated as a whole: an unknown setting or wrong type changes nothing,
  and a valid one reaches the plugin as one complete `SETTINGS_CHANGED`.
  vosu stores them in `plugins/settings.json` in its config directory.
- The Tools page lists **Plugins** (native code vosu loads) apart from
  **Web tools** (pages it serves). Catalog plugins show their source trust,
  runtime, approval and load outcome, and a plugin whose trust was revoked
  while it runs inside vosu says *revocation pending restart*: it keeps
  running until you restart vosu, which vosu never does for you. Untrusting
  a source names such plugins instead of claiming they stopped. Web tool
  cards show **Update available** when the tool's own catalog source lists
  a newer installable version (`ToolView.update_available`).
- Uninstalling the last web tool closes its Details drawer instead of
  blocking the rest of the Tools page.
- Installed tools and plugins that require a core resource kind
  (`resource:chart.file`, `.audio`, `.background`, `.set` or
  `resource:skin`) now see it as always available at the `vosu.chart` /
  `vosu.skin` schema version, as the install resolver already did. Before,
  the tool host reported them as missing and blocked such tools.
- Plugins can list installed overlays again: the bundled overlay host
  provides the sessionless action `vosu.overlayhost.overlays.query`, which
  a plugin calls after declaring it in `requires` or `optional`. Each page
  (up to 50, resumed with `after`) gives every overlay's folder id, display
  name, entry page URL, version when the package states one and its current
  settings values, with no file path and no `password` value. Tools and
  `vosux` cannot call it; it replaces 1.x's `/tools/_host/v1/overlays` for
  plugins such as the replay renderer, which no longer need their own
  overlay-folder setting. Each page also names `origin`, the overlay
  listener's base URL as vosu actually serves it (for example
  `http://127.0.0.1:24050`), so a plugin can load overlay pages without
  asking a browser; it follows a listener rebind and is `null` while the
  overlay listener is not bound.

- Job artifacts (AF.12): a plugin action run by a tool or `vosux` can
  declare protected or sessionless output files (an export, a stored replay,
  a rendered video) owned by that one job. `GET`/`HEAD
  /api/v1/jobs/{job}/artifacts/{artifact}` serves them only to the launch
  session or broker that can read the job, with one byte range,
  `Cache-Control: no-store` and `Content-Disposition: attachment`, streamed
  without buffering and released when the job expires, fails, or its launch
  session ends. A succeeded job lists them as `artifacts`; `vosux` prints that
  list on stderr. A tool reads them through the bridge: `handle.artifacts()`
  or `vosu.artifacts(jobId)` return each artifact with `fetch` (whole, one
  byte range or `HEAD`) and `download`, which streams into the file the user
  picks where the browser supports it. Public resources are unchanged. The
  plugin SDK gains the `ARTIFACT_DECLARE`/`DECLARED`/`OPEN`/`RELEASE` opcodes
  in `vosu-plugin-api` `1.0.0-alpha.2`.
- vosu 2.0 does not serve `/api/ingame`, and the clean-room reimplementation
  that ADR 0021 had planned is dropped (owner decision, 2026-11-25). Every
  request gets the ordinary 404 that other removed routes return, as in 1.x
  since the in-game overlay was removed. Use vosulay standalone or with the
  separately installed vosulay runtime and the official `vosulay-editor`
  tool and `vosu.vosulay` plugin. The daemon logs one warning per run on the
  first `/api/ingame` request.
- The dashboard shows a notice when an overlay, or an unidentified client,
  still requests a route 2.0 removed: the selected-field feed
  `/websocket/v2/subscribe`, the skin folder listing `/files/skin/` or
  `/api/ingame`. It names an overlay only when vosu can tell which installed
  overlay sent the request, shows how many requests and how long ago, and
  links the new [migration guide](docs/v2/migration-from-1x.md#overlays-that-used-removed-apis).
  The overlay stays enabled. For `/api/ingame` the notice offers to install
  vosulay through the normal install plan and its approvals, or to launch
  it when it is installed. Notices are kept in memory for 24 hours after the
  last request and cleared on restart; dashboard previews are not counted.
  `GET /api/dashboard/status` gains `removed_routes`, and a removed route on
  the dashboard listener is an ordinary unknown route that is not recorded.
- The dashboard can be turned off: set `ENABLE_DASHBOARD = false` in
  `vosu.toml` or start vosu with `VOSU_DASHBOARD=off` (any other value of
  that variable stops startup). Off, vosu binds no dashboard listener, opens
  no browser, skips the second-launch dashboard check and shows only **Show
  logs** and **Quit** in the tray; `GET /api/dashboard` and the overlay
  listener's dashboard redirects return 404, while overlays, API v1 and tool
  hosting keep running. `/api/settingsSave` rejects `ENABLE_DASHBOARD`, and
  a live edit of the key takes effect only after a restart.
- The dashboard uses overlay-origin API v1 session summaries without a
  live state subscription. API v1 is not served or proxied on the
  dashboard listener. **Show logs** and `vosu logs` still read local
  logs with the dashboard off; there is no network log endpoint.
- Overlays are hosted by the bundled `vosu.overlayhost` plugin: discovery,
  the community catalog and its cards, download, update and delete, names
  and aliases, settings and profiles, `/websocket/commands` and overlay
  static serving. Core still checks API keys, the native broker, dashboard
  origin and `X-Vosu-CSRF` before any of these runs, and keeps opening the
  overlay folder or root. Routes, methods, payloads and key scopes are
  unchanged except as listed below.
- `GET /api/counters/search/<query>` is served on the dashboard listener
  only, like the other dashboard reads; the overlay listener answers 404.
  An empty query (`/api/counters/search/?source=installed|available`)
  returns the whole list, which the dashboard's Overlays and Available pages
  load.
- A counter route whose folder or URL is empty (for example
  `POST /api/counters/delete/` or `GET /api/counters/settings/`) is 404
  instead of a `{"error":"no folder name"}` body.
- An overlay HTML page larger than 64 MiB that needs the injected
  `COUNTER_PATH` script returns 500 instead of streaming without it.
- Tools are web-only 2.0 packages (`manifest.toml`, `kind = "tool"`). The
  bundled `vosu.toolhost` plugin serves each tool's static UI, icon, banner
  and password-filtered `_settings`, the v2 bridge and the theme and design
  assets; core keeps tool state, settings, launch codes, launch sessions and
  action authority.
- A 1.x package with only `tool.toml` is listed as `disabled` with
  `status_detail: "needs-2.0-update"`. It is never parsed, started, proxied or
  served; enabling, trusting or launching it returns 400. Its files, settings,
  trust record and data are kept unchanged for the 2.0 migration.
- Removed tool services and everything around them: process supervision,
  readiness, ports, service tokens, autostart and logs, the
  `/tools/<id>/api/*` proxy (every method is now 404 and never falls through
  to a static file), `GET /tools/_host/v1/{self,settings,context,overlays}`,
  `GET /tools/_host/v1/bridge.js`, the `/tools/_host/v1/cli*` routes,
  `POST /api/tools/<id>/{start,stop,restart,open-data,clear-cache}`,
  `GET /api/tools/<id>/logs` and `PUT /api/tools/<id>/autostart` (all 404).
  Disabling, removing or replacing a tool now ends its open tabs' sessions
  and requests cancellation of the jobs they started.
- `GET /api/tools[/<id>]` returns the 2.0 `ToolView`. The service-era
  fields (`kind`, `startup`, `autostart`, `cli`, `api`, `permissions`,
  `process`, `required_by`, `path` and others) are gone.
  `update_available` reflects newer installable versions from the tool's
  own catalog source.
- A request for a directory inside a tool's UI, such as `/tools/<id>/docs/`,
  serves that directory's `index.html`; `/tools/<id>/docs` redirects to it.
- `vosux` keeps only the plugin action form
  (`vosux <plugin-id> <action> …`). The tool form and its `--list`, `--json`,
  `--open` and `--autostart` options exit with usage status 2.
- Removed `docs/tools/tool.schema.json`, the 1.x `tool.toml` editor schema.
- `/tools/_host/v2/bridge.js` is the only tool bridge. `vosu.fetch` and
  `assets/server/tool-bridge-v1.js` (with its `/websocket/v2/subscribe`
  client) are removed; `/assets/tool-bridge-v1.js` is 404, and so are the
  `/assets/tool-bridge.js` and `/assets/design.html` copies (use
  `/tools/_host/v2/bridge.js` and `/tools/_host/v1/design`).
- The shared design files under `/assets/` and `/favicon.ico` are served by
  `vosu.toolhost` on both listeners (the overlay listener only while the
  dashboard is off); `/assets/` names outside the design and dashboard sets
  are 404.
- The bridge removes the launch fragment before any asynchronous work, sends
  the session only on the API v1 action and job requests it builds, and
  rejects `.` and `..` as a session target. A reload, bookmark or replayed
  launch URL stays read-only.
- The tool protocol, authoring reference, tutorial, design guide and README
  describe 2.0 web tools only: package, frozen routes, launch sessions, API
  v1 pointers, resources and actions. `examples/tools/hello-python` is
  replaced by the build-free web example `examples/tools/hello-web`.
- A plugin can publish its own namespace into a game session another plugin
  owns (plugin ABI §6.6 amendment, 2026-11-26), so tool plugins such as
  `vosu.tools.map-analysis` and `vosu.tools.server-pp` can serve their fields
  for every client. The plugin must have received `SESSION_ATTACHED` for the
  session as a `vosu.sessions` subscriber, and may publish only plain values
  in the namespace its `provides` names; common and core namespaces, the
  owner's namespace, other plugins' namespaces and resource references stay
  refused with `VOSU_ERR_PERMISSION_DENIED`. These fields are read through
  API v1 like any plugin namespace, count against the usual commit budgets,
  produce `DEMAND_CHANGED` for that plugin limited to its own namespace, and
  are removed when the plugin unloads, crashes or is disabled.

## Unreleased — 2.0 F (SDK packaging)

- Make the `vosu-plugin-api` SDK crate packageable on its own (AF.9): it
  declares no Cargo features and no workspace dependency, ships a README and
  its MIT/Apache-2.0 license texts, and its tests build from the packaged
  crate. `export_plugin!` keeps the `cdylib` forms (`export_plugin!(MyPlugin)`,
  `export_plugin!(concurrent MyPlugin)`); its bundled form, `PlanMemory`
  synchronous reads and the read-plan profiler moved to the unpublished
  workspace crate `vosu-plugin-internal`. `HostServices::send_flat`,
  `StageRef` and `encode_read_plan_submit_into` are now always available for
  allocation-free publishing and asynchronous read plans;
  `HostServices::submit_read_plan_sync` is removed.
- Add `vosu-package-check`, an example of the SDK crate that runs the SDK's
  own manifest, schema and catalog-mirror validation over a publisher's
  catalog and extracted packages against an explicit registry context
  (AF.10), and `scripts/sdk-package.py verify`, which checks the packaged
  `.crate` from outside the workspace with an isolated serialized and
  concurrent consumer. No crate is published by either.
- The SDK now owns the bounded action-schema compiler
  (`manifest::action_schema`), the `settings.schema.json` parser
  (`manifest::settings`) and the package-path and byte-bound rules
  (`manifest::files`, `catalog::MAX_CATALOG_BYTES`). vosu's installer, plugin
  loader and archive extractor and `vosu-package-check` all call these, so the
  checker refuses what the host refuses. Catalog install now also refuses a
  settings schema that is valid JSON but not the settings array the loader
  requires.

## Unreleased — 2.0 M6b

- Manage catalogs through catalog v2 in the dashboard. Settings › Catalog
  sources edits the ordered source list (all source forms), shows each
  source's fetch status, and has per-source **Trusted** (the exact trust
  warning before every grant), **Private network** and write-only
  **Credential…** controls. Tools and plugins on the Tools page and overlays
  on the Available page install only through a reviewed install plan
  confirmed once: native code, runtime, trust, required approvals, the
  install-path disclosure and plan errors are shown first, then the job
  outcome with each package's load result. Catalog-installed packages can be
  uninstalled after a preview of the dependencies that go with them, or kept
  when nothing needs them. Game-support offers for a running game open the
  same plan. A "Restart vosu to finish" notice names in-process plugins
  whose removal or revoked trust takes effect only after a restart.
- Add the dashboard-only `/api/catalog/*` routes (sources, credentials,
  trust, private network, refresh, entries, install plans and confirmation,
  jobs, installed packages, uninstall preview/start, promote, offers, art,
  status); every `POST`/`DELETE` requires dashboard provenance and CSRF.
- Remove the 1.x immediate catalog install path: `/api/tools/catalog*`,
  `POST /api/tools/<id>/install|update|uninstall`, the overlay catalog
  install routes and the `vosux --sources`, `--install`, `--update` and
  `--uninstall` options. Tools installed by 1.x keep loading; the 1.x
  source list is no longer rewritten at startup. Test-harness builds use
  `VOSU_CATALOG_TEST_SOCKET` instead of `VOSU_TOOL_CATALOG_TEST_SOCKET`.
- Add the D15 catalog-forge gate (`scripts/test-catalog-forge.py`, required in
  `prepush.py` and CI): a pinned Forgejo behind a throwaway internal CA that is
  installed only in the test container's OS trust store, exercising private
  exact-host access, token/Basic receipt and storage, real-forge redirects,
  foreign-host and same-host package/art denial, and missing-CA/wrong-name
  failures through the production client. Native Windows store and owner
  live-forge evidence remain pending.
- Compose the catalog services once at daemon startup: source/credential and
  install-journal recovery run before discovery, installed catalog plugins load
  under current source trust, and catalog game offers follow discovery.
  Official catalog plugins now register their namespace schemas with official
  provenance instead of failing as untrusted. Untrusting or removing a source
  durably clears revoked approvals first and keeps running in-process code
  "revocation pending restart" until vosu restarts, even after re-trust.
  Corrupt catalog stores disable their feature without being rewritten.
- Fetch catalog-v2 release assets through bounded GitHub API, nested-project
  GitLab, Gitea/Forgejo and literal static protocols with exact asset selection,
  initial-origin rejection and request-local credentials. Reconcile credential
  membership before exposing the core fetch service; disabled/failed sources
  contribute no candidates. Real-CA/owner-forge D15 evidence remains pending.
- Classify credential kind through the shared source parser, including uppercase
  HTTPS static URLs, without normalizing exact credential identities.
- Add exact-identity catalog source settings and HTTPS source parsing, with
  dedicated trust/private-network mutations and journaled credential-purge
  recovery. Preserve legacy source lists and migration markers for M8.
- Add a bounded exact-source credential store in the channel-aware config root,
  with write-only inputs, redacted presence/errors, serialized durable mutation
  generations and source-removal purge hooks. Malformed stores are disabled
  without rewriting; explicit validated replacement repairs them. Persistence
  follows existing same-directory atomic writes, Unix 0600 temporary/final files
  and inherited Windows directory ACLs, not a keyring or encrypted secret store.
  Native Windows ACL/replacement evidence remains pending.
- Add pure current-source native trust policy and exact artifact approvals.
  Revocation clears process approvals and reports running in-process code as
  disabled pending user restart; actual runtime handoff remains M5/W4 work.
- Resolve catalog capability graphs with bounded deterministic ranked backtracking,
  retained installed consumers, one version per plugin, dependency-first output,
  and optional grants that never initiate installation.
- Detect unknown catalog forges through bounded unauthenticated origin-pinned
  probes; cache success for the source lifetime and retry failures only on
  refresh or relevant edits. Publish generation-checked SDK-validated candidate
  snapshots without discarding alternatives or reusing failed-source entries.
- Review immutable bounded catalog plans before single-use confirmation, with
  artifact-bound approvals, stale snapshot refusal, lazy ten-minute expiry,
  serialized catalog operations and the existing catalog-job polling envelope.
  Add the dashboard/config `MAX_PACKAGE_MIB` integer setting (1–4096, default
  512), pinning the same checked byte cap for resolution and executor downloads.
  Package installation is handed to M6b I0, not implemented by plan creation.
- Offer "add support" for running games matched by uninstalled catalog game
  plugins from enabled sources, using the existing discovery service and the
  runtime process matcher (catalog hints alone never match; overlapping catalog
  alternatives are allowed). Offers are bounded, never download, approve or
  trust anything, and vanish on process exit, PID reuse, source changes or
  install; accepting one builds a normal requested install plan for its exact
  source. Catalog entries add at most 64 bounded pre-filter hint names and
  never widen or displace the Linux process-event filter, so path-only entries
  detect only processes already observed. Native Windows observation evidence
  remains pending.
- Install confirmed catalog plans through the core executor: every package is
  downloaded public-only and credential-free, checked for exact size and
  SHA-256 from the same handle, ZIP-preflighted into same-filesystem staging
  (now also refusing duplicate entries and Windows case/device-name/trailing-dot
  collisions), and verified against its catalog entry with the SDK
  (manifest, schemas, lanes, target library/UI) before anything is published.
  The dependency-first graph and its provenance/approval/`installed_for` records
  commit through a journal with all-or-rollback recovery before discovery/load.
  The initial handoff deferred process plugins until the M5 runtime was
  wired in. Native Windows rename/reparse/locked-file
  and crash-recovery evidence remains pending; root composition, routes and the
  legacy catalog-v1 install cutover are not part of this change.
- Uninstall catalog packages through a core uninstall service. The installed
  provider graph is rebuilt from the committed packages' current manifests with
  the resolver's own provider selection; no reference count is stored. Removing
  a provider that a kept package still requires is refused, and the refusal
  names every dependent; resolved optional grants are dropped instead.
  Dependency-only plugins that nothing references any more are removed
  recursively. Built-ins and requested plugins are never removed automatically.
  Runtime activity stops before the removal is committed. The whole removal
  commits or rolls back through the install journal, including recovery after a
  crash. Data and settings are kept unless the user explicitly chooses to remove
  the uninstalled package's own data. Explicitly requesting an installed
  dependency promotes it to requested without downloading it again. Native
  Windows removal evidence is still pending, and routes and root composition are
  not part of this change.

## Unreleased — 2.0 M5

- Add the internal `vosu plugin-host` command, which core starts once per
  `runtime = "process"` plugin instance. It runs before any daemon service,
  drops privileges (Linux) or runs inside a kill-on-close job (Windows)
  before loading the plugin, and loads only a library whose SHA-256 matches.
  A malformed or foreign command line exits at once without starting the
  daemon.
- Prerelease builds now accept `--plugin <dir>` for `runtime = "process"`
  plugins. Such a plugin stays unloaded until you approve it in the
  dashboard's new Plugins section (Tools page), which shows its id, folder,
  manifest and library SHA-256, capabilities, and that it runs with your
  account's rights. The approval covers exactly those bytes: a changed
  library or manifest is refused on the next start or restart until you
  approve it again. The section also lists each plugin's state (starting,
  running, restarting, failed, stopped) with restart, stop and revoke. An
  `in-process` request from `--plugin` is refused in release builds, and
  stable releases still refuse `--plugin`.
- Child processes the daemon starts now go through one creation path, so a
  plugin host's inherited channel handles never leak into other children on
  Windows.
- A plugin now always learns that a game session ended, even when its
  message queue was full at that moment or it was being stopped or
  restarted (2026-11-25). Previously the session-ended message could be
  lost in that case. Plugins that follow sessions of other plugins get the
  same guarantee.

## 2.0.0-alpha.1 — prerelease

The first vosu 2.0 development prerelease, for plugin, tool and overlay
authors and for testers. It is published as a GitHub prerelease and is never
the repository's latest release, so 1.x installations are not offered it.
Plugin manifests, the plugin ABI and API v1 may still change before 2.0.0.

- Runs entirely on separate `prerelease/` config, data, cache, log and broker
  roots. The first start imports 1.x settings once, read-only, with copied
  static paths reset to the isolated default; the 1.x installation is never
  written, so running 1.x again returns to its own settings.
- Updates only to a newer stable release of the same major version (2.0.0 once
  published). It never offers a 1.x release or another prerelease.
- This release build loads only the bundled osu! plugin. External plugins can
  be developed against debug builds' `--plugin <dir>` until the 2.0 plugin
  process runtime arrives in a later alpha.
- Linux packages record the version natively (`2.0.0~alpha.1` for Debian and
  RPM, `2.0.0alpha.1` for Arch) so the final 2.0.0 package upgrades them. The
  Windows file version is `2.0.0.0`; `vosu --version` reports `2.0.0-alpha.1`.

### Release

- Report the executable's own version to the updater, the dashboard, the
  catalog host checks, the updater's User-Agent and every log line. They
  previously reported an internal library's `0.1.0`, which made an alpha
  build offer stable 1.2.5 as a major update.
- Accept SemVer prerelease release tags that exactly match the package
  version, and publish them as GitHub prereleases that never become latest.
  Malformed, leading-zero, build-metadata and mismatched tags stay rejected.
- Verify that a packaged prerelease build imports 1.x settings read-only and
  keeps the normal configuration root byte-identical.

### M4a

- Remove vosu-only `/json/v2` fields `beatmap.time.rate`, `beatmap.time.running`
  and `play.source` (including filtered and WebSocket output). Accurate facts
  remain available as `vosu.osu.beatmap.time.{rate,running}` and
  `vosu.osu.play.source` on the state bus; `vosu.play.rate` is unchanged.
- The optional live-parity diagnostic now targets the 2.0 bus-backed adapters:
  it attests the 2.0 package version, reports any reappearing 1.x extension
  member instead of exempting it, and no longer writes the retired
  `ENABLE_KEY_OVERLAY`/`V2_SUBSCRIPTION_DEBOUNCE` keys into its vosu config.
- Fix `/json/sc` HTTP reads with no streamCompanion WebSocket client always
  serving chart-less values (bpm 0, empty `mapStrains`) and cancelling their own
  chart work, as 1.x always served chart facts. The selected chart's job now
  completes after its reader leaves and its one result is reused; an HTTP read
  waits at most 80 ms for an in-flight job of its exact map. A new map still
  cancels old work, and nothing is parsed while no client reads.
- Announce a session to `vosu.sessions` watchers only once its bus state is
  open, so their immediate subscription is never refused.
- Shutdown still destroys plugins and joins every remaining service when the
  adapter providers fail to stop, and reports that failure with the other
  cleanup errors.
- Compatibility WebSocket feeds no longer send a client a frame captured
  before its last write acknowledgement observed a newer state, so the first
  frame after an acknowledgement is always the latest.
- Off Windows, where core has no OS-foreground source, report the foreground
  fact as unknown again instead of `false`: plugins' `FOCUS_CHANGED` omits
  `foreground` and identified-roster sessions carry `foreground: null`, as the
  plugin ABI documents. Adapter wire output is unchanged; `game.focused` was
  already omitted off Windows.


- Delete both interim typed-snapshot bridge directions and root adapter models.
  Capture, settings, resource/action ownership and precise ABI demand stay
  game-plugin-owned; selector demand is composed without a forwarding task.
- Preserve tool context with adapter-selected facts and host-only confined
  display metadata. Dashboard/report metadata now comes from host sessions;
  the obsolete "resolving offsets" side-channel label is replaced by the
  host lifecycle states "starting reader" and "reading".
- Retire pending identification offers as well as identified sessions when a
  plugin owner is torn down, so shutdown leaves no stale host diagnostics.

- Mount gosuMemory, streamCompanion and upstream v2/precise HTTP/WebSocket
  projections through their explicit bundled plugin registrations and permanent
  surface API. Share latest-only encodings and independent selector demand;
  stream legacy game files through retained roots and keep calculation confined.
  Remove the old root file/index and calculation serving paths. Core retains
  peer/Origin/API-key policy, command framing, limits and listener ownership.
- Remove the selected-v2 subscription feed, legacy skin metadata index and four
  extension-only config flags. API v1 subscriptions retain their own debounce;
  real selector demand owns collection. Keep bounded validated removed-route
  attribution for the future D20 notice, and preserve unrelated unknown config.
- Share the pure chart calculation engine from `vosu-osu-calc`, independently of state orchestration.
- Derive streamCompanion strains, breaks, timing and kiai facts from authorized chart resources with bounded latest-only, joined workers; preserve the upstream empty `mapKiaiPoints` wire quirk.

- Add the bus-backed upstream v2/precise projection crate, with
  explicit private-path grants, source-faithful key slots and tournament
  readiness, upstream wire names and ADR 0021 field removals.

- Extract shared legacy wire mechanics into `vosu-adapter-support` without
  changing served routes, payloads, filters or transport behavior.
- Publish osu! schema 1.3 source facts for independent overlay buttons, raw
  gameplay values, parsed chart clocks, leaderboard identity and tournament
  readiness, without changing existing common fields or legacy routes.
- Identify stable tournament managers as priority sessions and publish their
  IPC-ordered spectator aggregate to every stable session, with source readiness,
  raw score facts and subscription-owned spectator precision demand.
- Preserve independent primary strain histories and captured background/audio
  names even while the chart folder and filename are unavailable.
- Add coherent, demand-free bundled adapter captures with identified session
  rosters, per-namespace revisions and independent foreground observations;
  add atomic route/feed registration and RAII demand/registration cleanup.
- Add the bus-backed streamCompanion base projection and direct/DTO encoders,
  with explicit path grants and a chart-resource-derived input seam. The new
  wire model omits extension-only press/release histories.
- Add the bus-backed gosuMemory builder and borrowing encoder, preserving
  state-specific values and tournament quirks without extension hit histories.
- Add opaque declared-root file/directory operations and capability-checked
  chart-resource readers for bundled adapters, reusing M3 confinement and stream
  leases without changing API v1 resource membership or legacy routes.
- Add requester-injected upstream file/calculation providers for the M4a atomic
  cutover: retained declared-root reads, stable case/directory lookup, lazer
  legacy skin 404 and root-confined legacy calculation without changing its engine.
  Legacy directory HTML has a 131,072-entry / 16 MiB name budget and explicit
  truncation marker. Production mounts all adapters through requester-bound routes.

### M6a

- Validate plugin, web-tool and overlay package manifests through the SDK's
  unified validator, with the executable's version and fresh live-provider
  namespace context. Namespace registration checks the declared schema version
  and explicit bundled/development provenance.
- Discover manifest-only overlays and prefer `manifest.toml` even when it is
  invalid or unreadable. Legacy `metadata.txt` stays read-only, with its historic
  defaults and separate settings; invalid manifests never fall back to it.
- Reject the reserved `vosu.sessions` namespace in every capability class.
  Malformed namespace-schema references report `D7.ref`, distinct from malformed
  catalog mirror pointers.
- Add strict SDK catalog-v2 validation and asset-backed manifest/catalog mirror
  comparison, sharing namespace-schema extraction with core. Validation performs
  no fetch or installation; source/trust/resolver work remains M6b-owned.
- Commit offline Draft 2020-12 manifest and catalog packaging schemas with
  TOML-to-JSON parity controls. Structural checks complement, not replace, SDK
  semantic/context validation.

### M3

- `vosu logs` and the tray **Show logs** fallback now read the log directory
  of the running build's release channel, so an alpha build follows its own
  `prerelease/` logs instead of a normal installation's.
- Register `vosu.osu.beatmap.import` for session-scoped API and CLI calls with
  bounded local `.osz` validation, cancellable selected-client preparation and
  honest queued/submitted results. Stable still needs game-owned refresh;
  lazer handoff never falls back to another installation or daemon environment.
- Add the independent API v1 field/session-event subscription hub, with immutable
  selections, bounded latest-only output, focus baseline resets and demand RAII.
- Serve published API v1 resources and indexed tree members through bounded,
  range-aware GET/HEAD responses, with revalidated tree indexes, immutable
  resource validators, sandbox/nosniff headers and current-reference redirects.
- Return API v1 resource/tree 410 errors when a provider reply races with
  retirement of its published reference; keep failures of current providers
  distinct from retired resources.
- Add independent `API_V1_SUBSCRIPTION_DEBOUNCE` configuration and dashboard
  settings, defaulting to 1 ms with a fractional 1–60000 ms range. Legacy V2
  subscription and B1 reader settings retain their own debounce.
- Resolve storage roots and CLI/daemon broker paths from the executable's
  release channel before creating directories. Prerelease versions isolate
  config, data, cache and broker files under `prerelease/` and never migrate
  normal legacy roots. Activate `2.0.0-alpha.1` with a one-time, read-only
  import of 1.x settings; copied static paths reset to the isolated default.
  Explicit overrides in alpha's own config remain user-controlled.
- Add API v1 production-path benchmarks, separate cold resource-identity IO,
  and idle allocation/task plus slow-consumer invariants. Shared-host numbers
  remain provisional; they do not establish a D17 performance pass.
- Require the tool-host smoke's real Playwright launch/action/progress/cancel
  phase alongside the retained v1 HTTP checks, and verify debug-plugin resource
  bytes plus alpha source preservation/restart through the actual daemon.

### M2

- Run graphical daemon launches in the background with a tray **Show logs**
  action. Add `vosu logs [-n N] [--follow]` for crash-independent file-based
  log inspection. Windows 11 24H2+ starts without a console; older Windows
  detaches private daemon consoles. Existing terminal and CLI behavior stays intact.
- Publish identified osu! sessions to `/vosu.osu` on the 2.0 state bus, plus
  common status, chart, play and skin namespaces and core-owned client facts,
  alongside the unchanged legacy bridge, including when no legacy sink exists.
  Bundled/plugin readers share atomic, latest-only subscriptions; the public
  2.0 HTTP/WebSocket transport is not part of M2.
- Make 2.0 selectors overlapping `/vosu.osu/play/hitOffsets` or
  `/vosu.osu/play/keyHitErrors` the opt-in to extended hit-error collection,
  independent of `ENABLE_HIT_OFFSETS` and `ENABLE_MANIA_KEY_HIT_ERRORS`.
  Unrelated precise subscriptions do not opt in. Reader demand is unioned
  across the bus and legacy bridge; existing 1.x outputs retain their flags.
- Keep installation/current-file paths private to explicitly granted plugin
  readers; API-facing state always excludes `vosu.osu.internal`.

### M1

- Run osu! discovery and capture through the bundled `vosu.osu` plugin; remove
  the former instance runtime while retaining the existing HTTP/WebSocket
  surfaces through the interim B1 bridge.
- Fail startup if the required osu! plugin cannot load/create or discovery is
  absent. Report the first successful scan's candidate count, attachment probes,
  plugin startup errors, and plugin/core tracing in the daemon logs.
- Store versioned lazer offsets and the embedded generator under
  `<data>/plugins/vosu.osu/`, without migrating the old offsets cache; a version
  not satisfied by embedded offsets regenerates locally on first use.
- Reduce synchronous plugin-read overhead with revocable host lookup and
  validated-layout caches, retain Linux PID-generation checks at the native
  read boundary, and batch lazer's forty visualizer amplitudes in one plan.
- Finish shutdown cleanup after a background task panics, joining the config
  and log writers before returning the original error instead of hanging on exit.

## 1.2.9 - 2026-12-29

**Please update.** This release improves how vosu protects the passwords and API keys you save in overlay settings. Stars and pp change only for the maps listed below.

### Overlay settings

- vosu now gives an overlay the values of its **password** settings only at an address it knows: an IP address, `localhost`, or a name listed in `ALLOWED_IPS`. Overlays added by their usual `http://127.0.0.1:24050/…` address work as before.
- An overlay opened from a file still works, but its password settings are empty there. Use the usual address instead.
- To open overlays by another name of your computer, such as `stream-pc.lan`, add that name to `ALLOWED_IPS` in the settings. Otherwise the overlay does not load properly, as before, and gets no passwords. The log now tells you once when vosu was opened by a name it does not know.

### Stars and pp

- osu! maps with the old **catmull** slider type now match osu!. Their stars and pp were off by up to 0.4% in our tests.
- Maps saved in osu!lazer's editor: stars and pp are now right with straight or repeated points in **perfect curve** and **catmull** sliders. They were off by up to 14% in our tests.
- Very old maps (file format 3 and 4) now show the same stars and pp as in osu!. They were slightly off in most cases.
- A slider without any length no longer adds its repeats to the maximum combo, as in osu!. A few maps use such sliders for combo that no player can get.

## 1.2.8 - 2026-12-25

This release adds support for osu!lazer 2026.1223.1. Stars and pp of normal maps do not change: in a check of 36,729 maps without mods, including converts, none moved by more than 0.0002%.

### osu!lazer 2026.1223.1

- **New results screen:** osu! has a new results screen, which is off by default. If you turn on **Use new results screen** in osu!'s settings, vosu now recognises it, and overlays show the results and the full score as they do with the old screen. Without this fix, vosu reported the main menu after a play and showed no result.
- **Spectating:** watching another player is reported as spectating again. In this osu! version, vosu 1.2.7 reported it as your own play.
- **Rotten Fruits:** the new osu!catch mod now appears among the selected mods, and stars and pp with it match osu!. vosu 1.2.7 left it out.
- The first start with this osu! version no longer has to work out where osu! keeps its data. Other versions do that once after this update.

### Stars and pp

These special cases now match osu!lazer 2026.1223.1:

- **Objects outside the playfield** are moved to its edge, as osu! does. This changes stars and pp of such maps in all modes.
- **Maps saved in osu!lazer's editor** keep the decimals of object positions.
- **osu!stable plays in osu!:** pp estimates misses from the score as osu! does now. This changes pp on a few maps where osu! used to get stable's score multiplier wrong, and for plays with a score of 0, as with Relax.
- **New mods and settings:** a mod or mod setting that vosu does not know yet, or cannot read, no longer stops the calculation of stars and pp. osu!'s new **Perfect timing** setting for Relax also works with `/api/calculate/pp`.
- **Long osu! maps:** stars and pp now match in the last digits too. They were off by at most 0.0002%.

### Compared with tosu

vosu's live stars and pp now differ from tosu's in these cases, because tosu's calculator follows an older osu! version:

- maps with objects outside the playfield;
- osu!catch with Rotten Fruits;
- osu!stable plays in osu! with a score of 0, and those on the few maps whose score multiplier changed.

## 1.2.7 - 2026-12-22

Stars and pp change in this release. They were wrong in the cases below and now match osu!'s own calculator.

### Stars and pp

- **Hard Rock and Easy:** stars, pp and strain graphs are now right in osu!, osu!taiko and osu!catch. vosu applied the changes these mods make to circle size, approach rate, accuracy and slider speed twice. With Hard Rock, stars were about 15% too high on a typical osu! map. The CS, AR, OD and HP shown were already right.
- **O2Jam conversions in osu!mania:** long notes in these maps are now counted. vosu skipped them on most O2Jam conversions, so stars, pp and maximum combo were far too low, and some maps showed no values at all.
- **Long sliders and long notes near the end of a map:** if one of them ends after the last object, vosu now counts it and everything after it in osu! and osu!mania. Leaving them out cost up to 0.4 stars on real maps.
- **osu!catch:** stars and pp were slightly off on almost every map with sliders, by 0.03% on a typical map and 7% on the worst one checked. Very short sliders no longer stop the calculation.
- **osu!stable plays with misses or a broken combo:** pp with Hard Rock or Easy now uses the same estimate of misses as osu!.
- **osu! plays with misses:** pp was up to about 0.1% off, because one note too many was counted as hard to read.

### Compared with tosu

- On osu! and osu!mania maps where a slider or long note ends after the last object, vosu now shows higher stars and pp than tosu, which leaves those objects out.
- `/api/calculate/pp` now counts the long notes in O2Jam conversions. tosu's version of this endpoint skips them, so its values are lower on those maps.

### Performance

- Maps with hundreds of thousands of timing points load in about a second instead of more than half a minute.

## 1.2.6 - 2026-11-24

### Updater

- Report and compare the running version correctly. vosu 1.2.5 identified itself as 0.1.0, the version of an internal library, so its update check offered 1.2.5 itself as a major update, and accepting it reinstalled the same version. The dashboard and **Settings / About** also showed 0.1.0, as did console log lines and the User-Agent of update and community-catalog requests. All of them now use the executable's own version.

### Windows

- Retry transient module-snapshot failures while osu! is loading or unloading modules, avoiding failed attachment at startup. Retries are limited to eight attempts for Windows errors 24 and 299; other snapshot failures still return immediately.

## 1.2.5 - 2026-11-22

### Server

- Serve beatmap, song folder, and skin files with `Content-Security-Policy: sandbox`. These folders hold whatever an imported `.osz` or `.osk` contained, and an HTML or SVG file from them opened in a browser could previously run script on the overlay origin, which installed counters and tool UIs share. Overlays that embed these files as images, audio, or video are unaffected.

## 1.2.4 - 2026-11-21

### Updater

- Keep the daemon responsive while handing off an update. Waiting for the update helper's acknowledgement (up to 15 seconds) and the post-update cleanup that waits for the helper to exit (up to 10 seconds each for exit and lock retries) now run on Tokio's blocking pool instead of an async worker thread, so HTTP, WebSocket, and polling tasks keep running during **Update vosu**, startup updates, and the first launch after an update.
- Never install a newer stable release whose major version exceeds the running build's without explicit consent, at startup or from **Update vosu**. It is reported instead, with its version and release page link; the dashboard shows it distinctly and asks you to confirm you've read the release notes before `POST /api/runUpdates` will install it. Same-major updates are unaffected.

### Configuration

- Coalesce configuration-file watcher events into one pending reload signal instead of an unbounded queue; the store still rereads the file after every burst of changes.

### Server

- On Windows, refuse served-file requests in which a later path segment starts with a drive prefix (for example `folder\C:Windows`). Such a segment replaced the root-relative path with a drive-relative one. The post-open containment check already refused to serve the file, but the different error revealed whether the path existed outside the root. A native Windows property test found the case.

## 1.2.3 - 2026-11-19

### Lazer

- Restore automatic offset generation for osu!lazer 2026.1117.0, which renamed `SkinManager`'s retro skin property and made offset generation for that client fail. The generator now accepts recorded upstream renames for a template field while still measuring older clients under the original name.

### Tools

- Add 18-LAB's official overlays, `18-lab-dev/vosu-overlays`, as a default catalog source after vosu-tools and vosulay; their overlays install from **Available** with an Official badge. A saved list that is exactly the previous two defaults gains the source once at startup; customized lists are unchanged, and removing the source in **Settings / Catalog sources** is remembered.

## 1.2.2 - 2026-10-27

### Configuration

- Keep Windows config and settings filenames continuously readable during saves on hard-link-capable filesystems. Merge the original file's ACLs, creation time and alternate streams through a private link before publishing with a single native rename, rather than exposing `ReplaceFileW`'s transient missing-name window. Retain bounded sharing/access-denied retries and the existing fallback on filesystems without hard links; clean inactive private staging links at startup.

### Tools

- Offer catalog-declared tool renames (`replaces`) as same-source updates on the Tools page and through `vosux --update <old-id>`. Preserve durable data, settings, trust, enabled and autostart choices; refuse existing targets and cross-source migrations, and recover interrupted migrations before discovering tools. Installed replacements satisfy dependencies on former IDs without retaining old hosted routes. Catalog-only metadata keeps packages installable on vosu 1.2.0/1.2.1, where installation remains separate and state is not migrated.

### Performance

- Project selected-field subscriptions from only the requested subtrees, borrowing hit-error histories instead of copying and normalizing the whole V2 document on every precise publication. Initial/update frames, JSON Pointer semantics, full-document selections, and error handling are unchanged.

## 1.2.1 — 2026-10-26

### Dashboard

- Show catalog card art from release downloads. Available tool cards and catalog overlay cards showed initials and no banner or preview because release downloads (GitHub included) serve SVG art as `application/octet-stream`, which browsers do not render. The dashboard now loads catalog art through `GET /api/tools/catalog/art`: vosu fetches only URLs the loaded catalog lists, with the catalog download rules (HTTPS, public destinations, at most 5 redirects, 1 MiB), types it from its content (SVG, PNG, WebP, or JPEG), caches it in memory per catalog revision, and serves it as a sandboxed, inert document, so an SVG opened directly can run nothing on the dashboard origin. See the [tool protocol](docs/tools/protocol.md).

### Tools

- Install valid packages whose compressed data happens to contain ZIP end-record bytes. vosu treated every `PK\x05\x06` in a file as a possible end of central directory, so a 221-entry tool package was refused with "unsafe ZIP entry: entry limit exceeded" because bytes inside a deflated binary read as 31,185 entries. Only the end record that ends exactly at the end of the file now decides the entry count, as in the ZIP specification; the opened archive must list that many entries. Data after the archive and a second end record inside the archive comment are still refused, ZIP64 records must sit right before that end record, and a ZIP64 record inside entry data stays capped. Tool packages, overlay downloads, and update archives share the same check.
- Refresh skin file listings and case-insensitive lookups when directory contents change even if directory timestamps do not advance, including deferred NTFS updates on Windows. Cache validation now checks bounded directory membership signatures as well as existing file sizes and modification times.

### Updater

- Keep the Windows update helper alive through transient record sharing and delete-pending errors after authorizing the live owner. These errors now use the same bounded two-second retry window as truncated records instead of aborting handoff on a busy machine.

## 1.2.0 — 2026-10-25

### Tools

- Host tools: out-of-process applications in any language, described by a `tool.toml` manifest, with an optional browser UI, an optional supervised background service, versioned APIs, dependencies on other tools, and requested host permissions. See the [tool protocol](docs/tools/protocol.md) and [authoring guide](docs/tools/authoring.md).
- Distinguish independently useful background services from on-demand UI/CLI backends with manifest `service.role`; show only public UI/SERVICE/CLI interfaces and hide backend lifecycle controls. Add persisted **Start with vosu** overrides in tool Details, Settings, the dashboard API and `vosux --autostart <id> on|off|default`; launch eligible services dependencies-first after listeners bind.
- Show usable UI/CLI tools as Ready on their cards, or Working while their native backend starts or runs, rather than exposing idle backend process state. Background-service and error labels, API status values, and Details process status stay unchanged.
- Serve tools on the overlay listener under the reserved `/tools/` prefix: UIs at `/tools/<id>/`, service APIs at `/tools/<id>/api/`. No overlay can be installed or served as `tools`. Read routes are open to overlays; writes need a dependent tool's per-launch token or a session minted by the dashboard's Open action. That session lives only in the opened page's memory, never in browser storage overlays can read, so reloading a tool page makes it read-only until it is opened again.
- Supervise services: loopback readiness handshake, health checks, on-demand start and idle stop, crash restart with backoff, dependency-first start, bounded logs, and orderly shutdown; children are killed with vosu on Linux and Windows.
- Respect voluntary status-0 service exits as stopped (`exited`), without crash counting or automatic restart, including `always` services; manual start and the next vosu launch can start them again.
- Run a tool from any directory with `vosu --tool <directory>`; manifests reload live and development services restart when their executable changes.
- User tools in `<data dir>/tools/<id>/` require explicit trust on the dashboard. Official tools and their SDK now live separately in [vosu-tools](https://github.com/18-lab-dev/vosu-tools); vosu embeds none.
- Add a Python reference tool and a JSON Schema for `tool.toml`.
- Add [Create a tool](docs/tools/create-a-tool.md): a guided isolated-development-to-catalog tutorial, backed by the Python example's live UI, settings, selected-map context, optional read integration, CLI and package builder. Document the consumer's catalog/ZIP format in the protocol and separate the authoring reference from the tutorial.
- Share one 18-LAB design system with tools: `/tools/_host/v1/theme.css` serves the dashboard's tokens plus documented `v-` components (app shell with a fixed top bar, panels, buttons, fields, themed select, file picker, toggles, segmented control, tabs, table, stat readout, meter, status dot and badge, help hover, empty state, toast, drawer), with a live reference at `/tools/_host/v1/design` and rules in the [design guide](docs/tools/design.md). The bridge applies the dashboard's mode as `data-theme` and exposes it as `vosu.colorScheme`.
- Add an optional manifest `banner` (3:1) beside `icon`, served at `/tools/<id>/_banner` and reported as ToolView `banner_url`; catalog tool and overlay entries may carry HTTPS `icon_url` and `banner_url`. Serve icons and banners in every tool status, sandboxed against script.
- Add `GET /tools/<id>/_settings` and the bridge's `vosu.settings()` so tool UIs read their effective settings. `password` settings are write-only from the dashboard (never returned; blank keeps, Clear removes) and never included in that route; only the tool's service reads them through the host API.
- Make the bridge's `vosu.subscribe()` survive vosu restarts and network drops: it reconnects with capped, jittered exponential backoff, re-sends the subscription, keeps a single socket, stops on unsubscribe, and reports `"connecting"`/`"open"`/`"closed"` through an optional `onStatus` callback.

### Official catalog

- Install, update, and uninstall official tools from the Tools page's Available section or `vosux --install`, `--update`, and `--uninstall` with an explicit keep/remove-data choice.
- Verify HTTPS destinations, redirects, package SHA-256 and size, ZIP safety, and manifest identity before atomic installation; install dependencies first and restart running services after updates. Surface update badges and job progress.
- Add selected-instance `osu_dir` and current `skin` name/folder to the permission-filtered tool host context (lazer folders remain null).
- Add `GET /tools/_host/v1/overlays` (service or CLI token, `context` permission): the installed overlays that have an `index.html`, with id, name, dashboard nickname and alias, metadata author/version/resolution and absolute folder, so tools can load a local overlay. Read-only; settings values are never included.
- Serve the current imported lazer skin through `/files/skin/<path>` with case-insensitive filename lookup and confined content-addressed storage. Add public `/files/skin/` metadata and tool-context availability/built-in identity so tools can explain built-in fallback.
- Add a cached, bounded skin file index to `/files/skin/` as `entries` and `truncated`, retaining its existing `files` boolean. Stable entries report size/mtime and lazer entries report size/store hash; built-ins have no entries. Resolve stable skin filenames case-insensitively with exact-path priority and deterministic collisions, including under Wine/Linux.
- Add strong ETags, Last-Modified/no-cache revalidation, bodyless conditional 304s and HEAD support to current skin and beatmap file routes without changing GET bodies or byte-range behaviour.
- Add v2 renderer state: own-gameplay/replay/spectator source, authoritative lazer track rate/running state, fractional mania scroll speed and base scroll time, timing-based note colours, visual toggles and viewport scaling. Expose imported lazer skin families and stable per-map mania speed when readable. Preserve unset random seeds as null instead of exposing uninitialized storage.
- Generate lazer's local configuration enum keys per client version, fixing stale mappings for beatmap skins/colours, scoring display, replay controls and song-select settings. Clear stale replay/spectator flags when entering local play.
- Publish beatmap selection changes to current-file routes and compatibility APIs before notifying selected-field subscribers, even between regular polling ticks. A new subscribed checksum no longer briefly selects the previous map's file.
- Expose lazer's current combo-colour normalisation amount at `/settings/visual/comboColourNormalisation` using its generated version-specific configuration key; report null on stable.
- Stop slow selected-field subscriptions (ruleset/settings, client, skin folders and beatmap metadata) from forcing both memory readers to 1 kHz. Fast fields request only their producing lane, gameplay-only demand sleeps outside play, and live song-select time can still request the precise clock. Subscriber frame debounce and latest-only delivery are unchanged.
- Keep selected-field reader demand incrementally instead of locking every subscriber on each publication. Share immutable settings graphs across snapshots and copy only changed settings, eliminating repeated allocation and teardown without changing API payloads.
- Manage ordered catalog sources (`owner/repo[@tag]` or HTTPS catalog URLs) in Settings, with enable/disable, add/remove/reorder and per-source fetch results. Merge tools and overlays across sources; show provenance and shadowed duplicates. Default to `18-lab-dev/vosu-tools` and `18-lab-dev/vosulay`; only these exact source identities grant automatic tool trust. Overlays remain available through the existing tosu community catalog.
- Move live repository, updater, packaging, and schema links to the 18-LAB organization. At startup, idempotently migrate the two former official source identities and remove the unavailable private overlay source only from untouched old default lists. Customized lists retain their entries, ordering, and enabled flags; a retained former private overlay source is unreachable and can be removed in **Settings / Catalog sources**.
- License project-authored code under the 18-LAB copyright holder, retaining years, tosu and other third-party notices, and sxlvia's branding/artwork attribution.
- Install/update catalog-source overlays alongside the existing community catalog, retaining settings and offering required tools; keep the existing overlay disclosure and deletion flow. Add `vosux --sources`; CLI install/update/uninstall remain tool-only.
- Offer vosulay as an optional official tool supervised out-of-process; retain its standalone mode and keep in-game rendering outside the daemon.

### Dashboard

- Redesign every page as a calm app shell in the 18-LAB system with Workstation (dark) and Drafting (light) modes, embedded Barlow and IBM Plex Mono fonts, and a restyled diagnostics report. Text, controls and dialogs use the tool design system's sizes (16 px root, 14 px body, 32 px controls); headings, labels and buttons are sentence case, booleans are switches, and the wordmark, tabs and header buttons share one baseline with the current tab's underline on the header rule. Sheet labels, card numbers, crop marks and the title-block footer are gone; the affiliation notice, version and source live in Settings › About.
- Add a Tools page with status, dependencies, permissions, API routes, storage, logs, lifecycle and trust actions, and tool settings that reuse the overlay settings editor. Cards stay compact (icon, name, version, status and primary actions, with a short banner strip); description, facts, routes and maintenance actions open in a Details drawer.
- Show tool and catalog-overlay icons and banners on installed and Available cards, falling back to initials; list each interface (UI, Service, CLI) as its own chip; give cards in a row equal heights with their actions aligned at the bottom. The Tools page's Available section lists only tools that are not installed or have an update; Update and Uninstall for installed tools are on the card and in Details, with permissions, routes and the command under "Developer details". A disabled tool's card leads with Enable. Catalog failures read as one line with Retry and per-source details.
- Make overlay previews transparent in both modes. Each installed preview frame takes the colour scheme its overlay declares, because browsers paint an opaque backdrop behind an embedded page whose scheme differs from its frame's. Available previews sit on the neutral sheet colour.
- Keep the "About community overlays" link under the search field after the notice is dismissed.
- Edit tool settings from the tool's card in the same dialog overlays use; tools without `settings.json` show no Settings action.
- Give installed overlays a dashboard nickname and a short URL alias (`/acc/` redirecting to the overlay's folder) from the card's **⋯** menu; aliases are validated against vosu's routes, folders, and other aliases and persist in `overlay-names.json`.
- Use the width of large screens on Settings: a sticky section rail and runtime groups in two columns from 1440 px (three from 2400 px).
- One unreadable overlay folder (a bad `metadata.txt` or settings schema) is an error card with Open folder and Delete instead of emptying the Overlays page; a folder vosu cannot list at all shows its own error, never the empty state. The Overlays page renders from local files without waiting for the catalog; update badges and Update buttons come from the last catalog fetch.
- Network changes: after Apply the dashboard lands on the new address with a bar under the header, Keep focused, Revert now and the seconds left; a revert, timed or chosen, is reported on the page. Settings rows show "Saved" or the error beside the field, and an absolute overlays folder that does not exist is rejected. The Settings save state shares the title row with the search field (and moves into the pinned header's status strip once the title row is scrolled away, never over content): empty at rest, a brief "Saved" or "Network settings kept" that fades, and "Unsaved changes" or errors while they apply, including network fields waiting for Apply.
- Keyboard and screen readers: every checkbox and switch shows a focus ring; cards have one Tab stop per action (pin, menu, URL) with arrow keys between cards; Enlarge, Open in browser and Copy resolution are menu items; focus moves to a sensible place after deleting or reordering; only short summaries are announced; errors stay until dismissed. Destructive confirmations use a danger button, and dialogs with unsaved input ask before discarding it.
- The enlarged preview scales small overlays up to fill the dialog; the connected chip no longer counts the dashboard's own previews (their pages tag the WebSockets they open, since browsers send no Referer on a handshake); every search matches all of its words; the Available page lists catalog-source overlays (official first, with a source badge) above the community catalog in the same card and filters both; the update notice can be put off with "Later" and stays one click away in the status strip; pages that don't exist show a styled 404 page with a link back to the dashboard on both listeners, while scripts and API clients still get the plain `Not Found` body.
- An invalid `settings.schema.toml` error names the file and the setting at fault. Switching or managing a settings profile and removing a command row ask before discarding unsaved edits. Installed cards offer Update once (no repeated badge), and the version the update offers is named as soon as the catalog arrives.

### Brand

- vosu is now an 18-LAB product. The signal V keeps its shape in 18-LAB colours (amber or blueprint line, signal-coloured node) with the 1.x monoline wordmark and an 18-LAB endorsement; light and dark README banners and a 1280×640 social preview are new. The mark is used across the dashboard header, diagnostics report, favicon, Windows executable and tray icon, Linux tray and packages, with pixel-fitted 16 and 24 px versions. Rules are in [branding](docs/branding.md).
- Linux packages install `hicolor` icons from 16 to 512 px plus the scalable icon, and the tray offers 16–64 px pixmaps instead of one scaled 64 px image. The rasters are committed (rendered by `scripts/render-brand.py`), so packaging no longer needs ImageMagick. Packages name 18-LAB as vendor.

### Known limitations

- Live osu!lazer on Windows was not exercised for this release: lazer itself would not start on the Windows test machine (a native crash before vosu was involved). Windows lazer support passed its native tests against recorded memory, but reading a running lazer client, lazer's current-skin files, the tools' lazer features and vosulay inside lazer were verified only on Linux.

<!-- Released entries below retain former organization spellings as historical release records. -->

## 1.1.0 — 2026-10-17

### Dashboard origin

- Move trusted dashboard pages and management APIs to an independent loopback listener on port 24051 (`DASHBOARD_IP`/`DASHBOARD_PORT`), keeping overlay URLs on port 24050 so localStorage and IndexedDB remain intact. Add `/api/dashboard` discovery and safe path/query-preserving redirects for old dashboard links. Tray, startup and second-instance links follow the dashboard listener.
- Reject overlay-origin management mutations, require dashboard provenance plus a per-start CSRF token, and never serve overlay scripts on the dashboard origin. Scoped API keys, profiles, broker tokens and overlay command-socket settings remain compatible.
- Add explicit network Apply with server-side 30-second automatic rollback unless confirmed from the new dashboard origin. Rebind both listeners independently. Support IPv4/IPv6 CIDR allowlists, including the precise Tailscale `100.64.0.0/10` range, alongside legacy wildcard octets.
- Harden dashboard HTML with inert runtime context, CSP, Host checks, and no dashboard WebSocket upgrades. Network rollback targets cannot come from URL parameters; pending edits survive crashes as rollback journals, Keep checks both listeners, and dashboard binds cannot reuse recorded overlay origins.
- Print full clickable overlay/API and dashboard URLs at startup and after successful rebinds, mapping wildcard binds to loopback.
- Allow loopback native broker credentials to save HTTP settings values and manage profiles, with authorization rechecked after body reads; grant no schema or management authority.
- Dashboard pages cannot be framed by other sites.

### Dashboard

- Manage settings profiles from a dropdown and overflow menu (Create, Copy, Rename, Delete, Set as default) with in-app naming and delete confirmation.
- Match API-key management to the runtime settings groups and rows, with compact permission dialogs, per-key overflow actions and a copyable show-once dialog.
- Restore mouse dragging of pinned overlays with a visible insertion marker, retaining keyboard menu moves and the existing dashboard-origin saved order.
- Add permanent local dismissal of the community-overlay notice and an About link to reopen it.
- Keep installed previews at or below their native size and label reduced previews with their scale.
- Give overlay updates a warning-coloured action, remove redundant settings badges, and use styled update/delete dialogs with the folder path and a bounded on-disk file-size scan.
- Match Installed cards against the catalog too, so their update action is visible without visiting Available; update the actual local folder even if it has a custom name. Hide empty author segments rather than leaving doubled metadata separators.
- Show per-instance attachment/version/polling information and identified live WebSocket connection counts. Counts include previews and profile-qualified command sockets, not unique users; unidentified connections are intentionally omitted.
- Present allowlist entries one per line, warn about public-space CIDR ranges (including `0.0.0.0/0` and `::/0`) and broad wildcards, add interval units, simplify subscription wording, and make the catalog notice collapsible with quieter carousel controls and normalized display metadata.
- Rename "Download report" to "Diagnostics report".

### Overlay settings

- Add named, revocable, hash-only API keys with fixed settings/profile scopes,
  same-origin dashboard management, native Bearer HTTP/WebSocket authentication,
  browser WebSocket subprotocol authentication, and immediate open-socket revocation.
  Revocation actively closes idle sockets and rejects in-flight POSTs whose bodies
  finish after revocation; warn about unsafe Unix registry ownership/permissions.

- Add per-start private broker credentials for loopback command WebSockets, so
  counters hosted by native overlay brokers can save and relay settings without
  forging Origin. Invalid credentials fail the upgrade with 401; HTTP management
  authorization and headerless read-only behavior remain unchanged.
  Treat Bearer scheme names case-insensitively and ignore other auth schemes;
  publication failures warn and disable broker writes without stopping serving.
  The credential file is replaced atomically at each start and never deleted; a
  stopped daemon's token is stale.
- Add named settings profiles with a default profile for unpinned overlays, per-instance
  `vosuProfile` overrides, a management API, and profile-aware command refreshes.
  The reserved `default` profile retains existing values files.
- Add profile management, title/description/ID search, and section navigation to
  the dashboard's card settings and inline `/settings?overlay=` editors.

### Gameplay

- Added opt-in `ENABLE_MANIA_KEY_HIT_ERRORS` (default false) and vosu v2/precise `keyHitErrors` per-column press/release arrays. Stable preserves matched displayed lanes, including Mirror; lazer reads object columns and mirrors hold-release corrections.
- Added opt-in `ENABLE_HIT_OFFSETS` (default false) for vosu v2 `play.hitOffsets` and precise `hitOffsets`: flat cursor-x/y-offset
  and timing-error triples for osu!standard circles and slider heads, with
  incremental replay/map matching on stable and judgement-position reads on lazer.
  Stable under HR reflects positions before applying the stack offset, as the game does.
- osu!lazer: the embedded offsets now include the mania column, catch catcher and
  standard hit-object position fields, so `keyHitErrors`, `catcher` and `hitOffsets`
  work on lazer `2026.921.0` without runtime generation. A cached offsets file
  generated before an update that adds offset fields is regenerated instead of
  silently leaving those features off.
- osu!lazer: runtime offset generation no longer fails intermittently with a crash
  in `osu.Game.Skinning.Skin` finalization; the daemon previously retried and
  sometimes ran without offsets for a while.
- osu!stable mania: a final hit error that matches no key press or release is now also published as a press after the play ends. In 1.0.2 the one-second fallback only ran during play, so such a hit could stay missing from `pressHitErrors` on the results screen.
- Stable `keys.all` now uses replay-frame logical actions with lazer-compatible B names/order, frame-time transitions and incremental counts, independently of in-game overlay visibility. Legacy key members and configuration gating are unchanged. Catch movement actions remain unpressed because stable records positions rather than left/right input; dash is recorded. Preloaded replay capture follows the play clock. Lazer now accepts the full 20-action dual-stage mania range.
- Catch: v2 `play` and precise payloads expose a vosu-only `catcher` object with the client's playfield `x` and ordinary `dashing` state, omitted outside catch gameplay. Stable samples by current play time even for preloaded replays and without new hit errors; lazer uses precise native field reads.

### Command line

- `vosu -V` and `vosu --version` print the version and exit. Previously the flag was ignored, so vosu started the daemon, or opened the running instance's dashboard and exited.

### Performance

- osu!lazer settings are read in a handful of batched native reads instead of two reads per configuration entry, which removes most of a regular lazer capture's cost.
- Other osu!lazer state (gameplay score and leaderboard entry, user, multiplayer room and ranked play, menu checksum, global state, skin name) also reads independent fields together, and pointers the capture reuses (game services, the current screen's fields) are read once per capture.
- osu!stable regular captures batch pointer chains and related fields, reusing per-capture reads with sequential recovery when a batched read fails. The osu!lazer menu now batches its full traversal as well.
- Linux: nearby fields requested together share one native read range, and each native read checks the process generation once, after the read, instead of before and after it. A reused PID or exited process is still rejected.
- Selected-field v2 subscriptions share extraction and encoded frames for matching plans and baselines, write frames into shared bounded chunks, and skip memoization for plans used by only one client. Wire frames and latest-only delivery are unchanged.
- Selected-field subscriptions deliver changes with fewer locks, allocations, and wakeups while retaining bounded queues and latest-only delivery.
- Cold API serialization avoids repeated output-buffer growth; the high-rate v2 precise document writes directly from snapshot data without building an owned response first, preserving the existing JSON contract.
- Unfiltered v1, v2, and streamCompanion responses now write directly from snapshots without first building owned response documents, preserving JSON bytes and field semantics.
- Filtered compatibility WebSockets project only requested DTO fields directly, rather than materializing full JSON and typed trees. Identical ordered filter plans share encoded bytes within each broadcast pass, with at most 64 retained variants and 1 MiB of payload bytes; filters beyond either bound are still served without cache retention.
- Distinct filtered WebSocket plans reuse a broadcast's schema document and write only selected fields; frequently visited properties share bounded projection work even when clients request different filters.

### Packaging

- Release builds now create a draft GitHub release. The release key signs the draft's files and then publishes it, because the repository's immutable releases reject new files after publication.
- v1.0.2 was published before it could be signed and has no `.sig` files. Verify its downloads with GitHub's release attestation instead: `gh release verify-asset v1.0.2 <file> --repo shiruviaa/vosu`.

## 1.0.2 — 2026-10-13

### Gameplay

- osu!stable mania: `pressHitErrors` and `releaseHitErrors` no longer stop updating for the rest of a play when stable records two judgements from the same millisecond in a different order than the map lists them (for example two hold notes released together). Hits kept appearing in `hitErrorArray` but stopped reaching the press/release arrays, so overlays reading them lost every later hit.
- osu!stable mania: a hit error that cannot be matched to a key press or release no longer holds back later hits. It is published as a press once the replay has moved 250 ms past it or one second has passed.
- osu!stable mania: hold-note releases are now classified with the Mirror mod. Before, Mirror plays published every hit as a press.
- osu!stable: reading the hit-error list while the game grew it could pair the new length with the old storage and replace that hit's error with a made-up 0. vosu now reads the length first, which always matches the storage it reads.
- The selected-field subscription README section no longer documents an application-level `["ping", nonce]` heartbeat that was never implemented; any text sent after subscribing closes the connection with code 1008.

### Packaging

- The AUR package is now `vosu-git`, built from `main` with `packaging/aur/PKGBUILD`. Releases no longer include the `vosu-bin-aur-v<version>.tar.gz` bundle.
- Release files, commits and tags are signed with an OpenPGP release key (`6F0F 0D30 C09D 3A03 6246  A810 2CB6 524B B54B 2CDA`), starting with the published 1.0.1 files; each `<file>.sig` sits next to its file on the release page. The public key is `packaging/release-signing-key.asc`.

### Licensing

- tosu's copyright holder, Mikhail Babynichev, gave written permission on 2026-10-12 for vosu's tosu-derived Rust (memory readers, API, state and related code) to be distributed under MIT OR Apache-2.0 with tosu credited. `THIRD_PARTY_NOTICES.md` and the provenance audit record the permission and its scope; it does not cover the LGPL calculator wrapper reference.

## 1.0.1 — 2026-10-12

### Dashboard

- The **Available** page notice now names tosu.app and osuck.link, states that vosu is not affiliated with the tosu project and does not operate either service, and points catalog or download outages to the tosu project.
- A failed overlay install names the download host when the host caused it, including a host that answers with a text page instead of a ZIP archive (osuck.link does this when rate-limiting), instead of reporting an opaque ZIP error.

### Licensing

- The vosu logo and icons are now licensed separately from the code, under CC BY 4.0 crediting sxlvia, with an extra permission to show them without credit when using or talking about vosu. The terms are in `LICENSE` and ship in every release archive and package.

## 1.0.0 — 2026-10-10

### Dashboard

- Move navigation and search into the top bar; remove the retired local-overlay guide and schema builder.
- Show larger installed cards with enlargeable live previews, and list catalog overlays with lazy-loaded preview images and their metadata.
- Adapt the dashboard to the screen: catalog rows sit side by side when there is room, previews follow the window height so short laptop screens show more cards, catalog text scales with its card, and the whole layout grows slightly on large monitors. Phones get a compact header with full-width page tabs and settings checkboxes beside their labels; short landscape screens no longer pin the header.
- Autosave runtime settings with interval/port validation; preserve the unsaved/error status until every rejected field is corrected.
- Show a community-overlays notice above the **Available** listing: listed overlays are third-party work from the tosu catalog, run with the dashboard's access, and should be installed only when trusted. It links the upstream catalog and the privacy policy.
- Describe **Automatic updates** accurately: turning it off stops startup installation, but release builds still check for a new version at every start.

### Packaging and desktop

- Publish Debian/Ubuntu (`.deb`), Fedora (`.rpm`), and Arch (`.pkg.tar.zst`) packages next to the portable ZIPs, plus a rendered AUR `vosu-bin` PKGBUILD bundle. Packages install `/usr/bin/vosu`, an application launcher, and icons, and run `vosu --setup` on install and upgrade without failing the transaction when capabilities cannot be set.
- Build Linux releases against glibc 2.35, so the binary runs on Debian 12+, Ubuntu 22.04+, Fedora, and Arch; release CI asserts the baseline and install-tests every package in clean containers.
- Show a tray icon on Linux (StatusNotifierItem) and Windows with **Open dashboard** and **Quit**; headless sessions without a tray host run unchanged.
- Launching vosu while another instance already serves the configured address opens that instance's dashboard and exits instead of failing to bind.
- Add the Linux-only **Start at login** setting (`START_AT_LOGIN`), which manages a marked systemd user unit for the graphical session.
- Treat an executable whose directory the user cannot write (for example a package-managed `/usr/bin/vosu`) as externally managed: skip self-update checks, reject `POST /api/runUpdates` with an explanation, and disable the dashboard's automatic-update setting.
- Build tagged releases from a clean target directory without restoring any Cargo cache. Windows releases stay unsigned until SignPath signing is enabled; signed releases must carry a timestamped signature issued to SignPath Foundation.

### Security

- Prevent counter-delete CSRF and protect the shared management mutation boundary with exact same-origin browser provenance. Counter delete/download/open, updater, and report actions now require POST; no mutating GET aliases remain. The dashboard uses the new methods.
- Preserve headerless/file-origin read-only overlay access and stock settings commands. Hosted counters can still save settings without new tokens or code; non-hosted sockets may read settings but cannot save them.
- Management writes require exact HTTP scheme/host/port browser provenance; `Origin` is authoritative, with `Referer` fallback only when absent. Missing, null, malformed, or duplicate provenance cannot authorize writes. Non-hosted settings sockets retain reads but close with 1008 before saving or relaying mutations.
- Made an unprivileged `vosu --setup` request OS-owned authentication through a trusted polkit `pkexec` boundary before any capability change. Root execution skips authentication; cancellation, denial, unavailable/noninteractive elevation, and missing `pkexec` fail without invoking `setcap`. Vosu never reads credentials and has no sudo fallback.
- `vosu --setup` warns before the authentication prompt when the executable or its directory is writable without root, as with a portable ZIP: the polkit prompt authorizes whatever file currently sits at that path. Setup still continues so portable installs can receive capabilities.
- Bound native telemetry, calculator inputs, counter installation and transport work without losing stable hit-error catch-up, ordered filter precedence or settings refreshes during receive-side connection contention. Preserve per-recipient control-queue backpressure.

### Runtime and maintenance

- Selected-field v2 subscriptions now sample game state on their own cadence. While any selection is established, both readers run every `V2_SUBSCRIPTION_DEBOUNCE` milliseconds, so subscribed fields can change before HTTP and compatibility WebSocket payloads. Those payloads keep their `POLL_RATE`/`PRECISE_DATA_POLL_RATE` cadence; beatmap changes and retries still reach them immediately. The osu!stable stall-pause heuristic no longer depends on how often state is sampled.
- `V2_SUBSCRIPTION_DEBOUNCE` now defaults to `1` with a minimum of `1`. Saved values below the minimum clamp to `1`, and settings saves below `1` are rejected.
- Disable Nagle's algorithm (`TCP_NODELAY`) on every accepted connection. Small WebSocket state frames written while an earlier frame was still unacknowledged waited for the client's delayed ACK (about 40 ms on Linux loopback) and then arrived in bursts; at the 1 ms selected-field cadence this showed up as live-time delivery jitter.
- Fix automatic offset generation for lazer framework upgrades, including `2026.1005.0` on .NET 10: run both embedded helpers with the exact client's bundled CLR/framework in disposable staging instead of measuring under the helper's .NET 8 build runtime. No user-installed SDK, runtime download, or game-file modification is needed.
- Include client-published NuGet framework replacements and their transitive dependencies in the staged helper runtime. Native Windows startup with the client's .NET 8 runtime and `System.Text.Json`/`System.IO.Pipelines` 10 now resolves the game and serves its live API without changing the game or verified helper payload.
- Route maintained Windows autoresearch benchmarks through the shared `windows-vm` command: transfer filtered source/vendor archives with SFTP, extract through native PowerShell, and clean temporary archives on success or failure. Sources, Cargo vendor caches, builds, and run output stay on `V:\agent-workspaces` instead of an account-specific C: profile.

- Fix mania gradual-performance completion so `last()` and oversized skips return the final attributes before exhaustion; correct the osu! gradual example to finish without consuming the calculator before checking exhaustion.
- Make the daemon reload smoke verify rejected malformed TOML through unchanged served settings, untouched source bytes, and an unbound requested port, independently of whether osu! is running. Production last-good configuration and state-readiness behavior is unchanged.
- Split maintained code into domain-focused modules capped at 1,000 lines, preserving API and calculator behavior; remove tracked offset-tool build output while retaining source, locks, and provenance.
- Use the upstream tosu catalog service at `https://tosu.app/api.json`; vosu does not operate a website. Use `vosu/<version> (+https://github.com/shiruviaa/vosu)` as the first-party request identity.
- Derive Windows textual and numeric executable-resource versions from the root Cargo package version, keeping both resource version fields consistent with the package.

- Remove the report-only graphics stack; use Linux sysfs and Windows WMI hardware metadata, with explicit unavailable/unknown states.
- Bound report log retention with visible truncation notices; isolate counter discovery, report capture, configuration persistence/reload, and ordered console output from async workers.
- Avoid primary API graph/hit-error encoding copies, share live-calculator map preparation and unchanged stable mania replay batches, and bound WebSocket pong backpressure.
- Use component-aware case-insensitive Windows startup-path checks rather than string-prefix matching.
- Separate MSVC SDK, Cargo downloads, and build caches; restrict cross SDK downloads to x86_64; classify changes conservatively and always publish `CI required`, including docs-only changes.
- Move packaged-executable smoke checks into `vosu-release-smoke`, remove duplicate daemon asset embedding, and maintain existing Markdown without scheduled inference. Linux process-event backends and defaults remain unchanged.
- Pin release toolchain actions to reviewed commits and limit repository-write permissions to the release-publishing job. Documentation-only changes retain required CI checks without triggering native compilation.
- Add `CONTRIBUTING.md` with per-platform setup, the local check set, and a repository map; move the historical offsets-asset reproduction recipe from the README into `docs/operations/offsets-asset.md`. Remove the vendored third-party agent skills, personal agent settings, the superseded Windows verification batch script, and the retired docs instruction stub; the Linux process-event benchmark now lives at `tools/autoresearch/process-events-bench.sh`.
- Replace remote/manual offset acquisition with automatic exact-instance resolution: valid versioned `<version>.json` cache entries are preferred, then matching embedded offsets, then local generation from the exact PID and version. The extracted helper cache is keyed by the embedded bundle checksum; no bundle identity is added to offset-file metadata. Release binaries embed the platform-matching self-contained generator; end users do not install .NET, and debug builds without a prepared payload report an explicit missing-bundle error.
- Maintainer source builds prepare `target/offset-generator/<rid>/offset-generator-v1-<rid>.zip` plus its `.zip.sha256` sidecar with the .NET 8 SDK. Release archives remain exactly the executable and root `LICENSE`; updater behavior is unchanged.

- Consolidate the five retained autoresearch lanes: reduce Linux read/scanner allocation work, combine lazer key-read stages, avoid per-byte stable mod-checksum allocations, reserve v1 serialization capacity and sort StreamCompanion strains in place, share selected-field comparison results, and reuse immutable calculator source maps.
- Retain the Linux sparse-large iovec capacity change with a measured limitation: 65,536-request/33-active spread/back probes improved 10.64–13.54%, while all-empty and 32-active controls regressed 2.64–3.83%. These are synthetic native self-process measurements, not a general daemon speedup; see the [benchmark guide](https://github.com/18-lab-dev/vosu/blob/0051afc5fd046d4dbee9ea36006f929374b66de0/openwiki/testing/benchmarks.md#five-lane-autoresearch-consolidation-2026-09-08).
- Merge all five reopened lane histories and benchmark the combined source against both the original optimization base and previous integration. Production calculator preparation and shared subscriptions improved on the measured fixtures; native lazer precise capture was 16.04% faster than previous while requested bytes rose 570 → 912 per cycle.
- Preserve the final measured limitations: sparse 33-front/64-spread controls were 16.48%/13.69% slower than the original base, distinct-plan fast-writer subscriptions were 4.03% slower than previous, and mania parsing was 4.89% slower than previous. These are workload-specific results, not a general daemon speedup; see the [final combined measurements](https://github.com/18-lab-dev/vosu/blob/0051afc5fd046d4dbee9ea36006f929374b66de0/openwiki/testing/benchmarks.md#final-reopened-lane-consolidation-2026-09-08).
- Qualify the retained parsing regression as archived-binary/protocol-specific: follow-up diagnosis found unchanged allocations and negligible instruction-work changes, while a disposable diagnostic reversed the timing sign with setup both present and absent. The exact cause remains unresolved; no parser speedup or fix is claimed. Preserve the original unfavorable numbers and see the [parsing interpretation and local evidence](https://github.com/18-lab-dev/vosu/blob/0051afc5fd046d4dbee9ea36006f929374b66de0/openwiki/testing/benchmarks.md#combined-measurements).
- Keep live-parity attestation compatible with protected Git for Windows/MSVC build layouts; require initialized client settings before promoting the menu barrier. Compare shared fields strictly while recognizing only vosu's documented additive hit-error arrays and `keys.all` paths. Distinguish stale Windows exit snapshots from new clients without relaxing PID/creation-time ownership checks.
- Attest the exact published compressed Linux parity reference by its pinned executable SHA-256 rather than requiring an uncompressed version string; retain ELF, configured-digest, ownership, and strict comparison checks.
- Preserve the Linux live-parity socket-ownership cache across CLI module composition; keep its 5 ms lifetime and exact process/connection ownership checks unchanged.
- Require the exact Linux production build command, including `linux-process-events`, when verifying live-parity build attestation; keep the Windows command and all capture/comparison gates unchanged.
- Preserve the attested executable search order on POSIX when constructing the reference-build PATH, so system Rustup proxies cannot shadow a protected Rust toolchain; continue rejecting untrusted paths and cross-tool shadowing.
- Build the pinned upstream Node reference on Linux without requiring `cmd.exe`; retain protected `cmd.exe` and MSVC discovery requirements on Windows.
- Mark Linux osu!stable through Wine as experimental and not release-verified; retain its existing discovery/read implementation without claiming a live-parity pass.
- Record clean strict Windows stable, Windows lazer, and native Linux lazer release-gate captures with exact source/artifact identities; preserve failed sampling-boundary captures without claiming those boundaries are fixed.

### Documentation

- Move maintained Markdown from `openwiki/` to `docs/`, update live navigation and relative references, and document the reviewed-maintenance workflow without generator dependencies.
- Add a [privacy policy](PRIVACY.md) covering every network request (GitHub update checks and downloads, the tosu catalog, overlay download hosts, and catalog preview images), the local API, and locally stored data.
- Add a [code signing policy](CODE_SIGNING_POLICY.md) for SignPath Foundation signing of the Windows executable, link it from the README and release notes, and add uninstall instructions.
- Document the community-overlay licensing position in the third-party notices, and record the decision to keep counters on the dashboard origin ([ADR 0013](docs/decisions/0013-counters-share-dashboard-origin.md)).
- Add a [security and installation disclosure](docs/security.md) (memory access, Linux capabilities and process-event backends, installed files, system changes, network exposure) and a [security policy](SECURITY.md) for private vulnerability reports.
- Record the final released-tosu comparison on native Windows and the Linux VM, keeping whole-daemon resources separate from synthetic reader latency and preserving the unfavorable Linux VM precise-reader result. See the [measured protocol and limitations](https://github.com/shiruviaa/vosu/blob/57b322bae580198d0c0fae7360615348b85a47e8/docs/testing/benchmarks.md#released-tosu-comparison-2026-10-09); those measurements describe the recorded 0.3.0 generation, not the final 1.0.0 dashboard build.


### Gameplay

- Reset published hit-error arrays when osu!lazer or osu!stable rebuilds the live hit-event list, so editor test-mode section restarts drop pre-restart errors and skipped-object zeros instead of waiting for those notes to elapse again.
- Track upstream tosu changes through `2359305a63f2aaebb201bc8d2eee58177f52590e`: expose lazer multiplayer rooms and optional avatars, preserve falsey stable settings, recognize multiplayer ScoreV2, and calculate unstable rate incrementally using the active clock rate.
- Retain lazer gameplay score, hit counts, accuracy, rank, and modifiers while paused; entering song selection still clears the previous play epoch.

### Licensing

- Correct first-party attribution to `Copyright (c) 2026 sxlvia` in the root/calculator license copies and Windows resources, preserving genuine upstream copyright and canonical MIT/Apache terms.
- Include the six retained calculator MIT texts (rosu-pp, rosu-map, osu!, osu-framework, osu-tools and dotnet/runtime) in the root release `LICENSE` without changing the updater's two-entry ZIP contract; reject stale license members and bad ZIP CRCs.
- Qualify unsupported source-independence claims, inventory locked dependency license declarations, and record concrete source matches and unresolved production-file origins in [the provenance audit](docs/provenance-audit.md). Map the current calculator to its pinned permissive sources and keep the former wrapper only as a historical parity reference and black-box oracle.

### Calculation

- Replaced the former LGPL-declared native live calculator with a Rust facade and pinned MIT `rosu-pp` 4.0.1 / `ppy/osu` sources; retained the former calculator tree only as non-production historical parity evidence. The replacement commit's clean-room characterization is not a certification of source independence; see the provenance audit.
- Update max-achievable/full-combo score and accuracy projections, nested tick-score metadata, long-slider/spinner strain graph bounds, Hidden slider opacity, and source-calculator performance clamps. Regenerate current API/calculator fixtures while retaining historical source and NUnit provenance.

- Report converted osu!→mania display circle size using the source-OD fallback with ties-to-even rounding and 4–7 bounds, then apply key-count overrides and Dual Stages doubling. Native mania display and playable-map difficulty/PP remain unchanged.
- Refresh the embedded lazer offsets for osu! `2026.921.0`, including room-user fields, with version-matched runtime-derived `GameBaseVtable` evidence.

### API

- Add mode-aware `beatmap.stats.hitWindow` judgement windows, including upstream's zero-valued Catch windows; normalize StreamCompanion token-array commands without broadening other WebSocket command paths.

- Restored the tosu-compatible hit-error arrays at `hitErrorArray` and `hitErrors`; ordered press and release classifications now use additive sibling `pressHitErrors` and `releaseHitErrors` fields.
- Matched gosuMemory v1 replay visibility and stable tournament spectator global-rank fields to current tosu behavior instead of emitting fixed defaults.
- Replaced `beatmap.stats.timingWindows` with Storycraft's merged tosu `beatmap.stats.hitWindow` contract and its mode-specific `miss`, `meh`, `ok`, `good`, `great`, and `perfect` keys.
- Replaced the separate `keypresses` object with a tosu-compatible `keys` object. Regular and precise v2 responses retain `k1`, `k2`, `m1`, and `m2` and add the ordered mode-agnostic controls under `keys.all`, matching the planned upstream port.

## 0.2.0 — 2026-07-28

### Product identity and clean cutover

- The clean-cutover vosu package and release line starts at **0.1.0**.
- Renamed the current product, Rust package, executable, API terminology, logs, and updater metadata to `vosu`. Workspace crates are now `vosu-pp` and `vosu-test-harness`.
- Canonical server configuration is the flat, typed `vosu.toml` document with uppercase binding names. Former environment-variable interfaces are migration inputs only; current operation does not accept them as configuration aliases.
- Release archives are now `vosu-linux-<tag>.zip` and `vosu-windows-<tag>.zip`, each containing the matching `vosu` or `vosu.exe` root executable. Automatic updates follow `shiruviaa/vosu`.
- At the time of the 0.2.0 release, first-party catalog, offset, and identity URLs used <https://vosu.app>.
- Added an idempotent, one-time migration for existing state. Linux moves non-conflicting files from former `tosu` XDG config, data, and cache roots into the corresponding `vosu` roots. Server configuration layers defaults, readable `tosu.env`, readable `vosu.env`, and canonical `vosu.toml` with precedence `vosu.toml > vosu.env > tosu.env > defaults`; it atomically replaces the canonical target before removing readable legacy files. Malformed canonical TOML leaves every source untouched at startup and preserves the last-good configuration during live reload.
- Made each overlay/counter package's root `settings.schema.toml` authoritative while retaining compact mutable values at `<config>/settings/<counter>.settings.values.toml`. A missing schema is created from root `settings.json`, or otherwise inferred from scalar root `settings.toml` (`string`→`text`, integer/float→`number`, boolean→`checkbox`); ambiguous arrays, tables, and datetimes are rejected without creating a schema or mutating package inputs. Old config TOML/JSON schemas remain lower-priority fallbacks and every legacy counter schema/value input remains untouched after durable root schema and values creation. Root JSON and TOML inputs remain untouched, and when both exist JSON defines the schema while TOML may seed values.
- Kept the upstream tosu name only where it identifies the compatibility source, provenance, parity fixtures, migration inputs, or the historical release record below. No permanent product aliases were added.

### In-game overlay removal

- Removed the retained in-game overlay configuration bindings, `/api/ingame`, dedicated browser assets, `__ingame__` storage, and the command WebSocket catalog flow. vosu no longer provides an embedded in-game overlay; external overlay software can continue to consume the remaining documented APIs.

### Dashboard

- Added persistent pinning and drag-and-drop ordering for installed counters, Shift-click URL opening, `/` search focus, and the reference magenta–iris–cyan dark dashboard palette.
- Replaced the inherited tosu dashboard bundle, fonts, icon font, and image assets with a dependency-free first-party Vosu interface; applied the approved brand mark to the dashboard, reports, file indexes, browser favicon, and multi-resolution Windows executable icon.
- Standardized installed-overlay previews on a responsive 5:3 viewport with a dark transparent canvas, aligned card rows and metadata footers, and preserved authored overlay backgrounds.

### API

- Added `beatmap.stats.timingWindows` to stable and lazer v2 responses across all rulesets, including map-aware speed mods, osu!lazer Difficulty Adjust values above OD 10, and osu!mania Classic/ScoreV2 windows. osu! and taiko temporal windows scale to real time by `clockRate`; osu!mania applies gameplay rate before floor-plus-half quantization and exposes the resulting raw chart-time windows for direct comparison with raw hit errors, so the displayed `perfect` window changes from 19.5 ms at 1.0x to 25.5 ms at 1.3x. osu!catch exposes its spatial `300` catch boundary in playfield units; unsupported judgements are omitted.
- Split every public hit-error field into ordered `all`, `press`, and `release` arrays, with osu!lazer mania hold-note releases classified separately.
- Corrected osu!lazer mania hold-release classification to read each hold's measured `TailNote` reference instead of its adjacent body reference, then match exact tail objects across interleaved chords and snapshot boundaries; osu! and taiko timing errors remain press-only.
- Added osu!stable hold-release classification on native osu!mania maps by correlating map judgement phases with exact replay key-state transitions, preserving ordered press/release arrays across misses and snapshot boundaries.
- Added ordered mode-agnostic key states to the regular v2 document and selected-field subscriptions. Each key reports its logical name, pressed state, count, and nullable edge timestamps; consumers read the active ruleset from the existing beatmap or play fields.

### Reliability

- Stopped reporting false `game.paused` during lazer/stable map start and retry clock holds by gating the play-time stall heuristic until time has advanced in the current play segment, and by reading osu!lazer's authoritative `DrawableRuleset.IsPaused` / gameplay-clock pause bindable when offsets provide it.
- Made `vosu -g`/`--generate-offsets` measure managed field offsets from the running client's on-disk assemblies (no live Satori DAC attach), fixing generation failures on official AppImages that ship Satori CLR with a stock-versioned DAC.
- Read lazer gameplay lead-in time from `FramedBeatmapClock.decoupledTrack` so `beatmap.time.live` advances during decoupled intro instead of waiting on the shared track/menu clock.
- Read osu!lazer play time from `Player.GameplayClockContainer.GameplayClock` during active gameplay so lead-in/decoupled intro time tracks the ruleset clock instead of the menu `beatmapClock` residual near 0–5 ms.
- Completed server-initiated WebSocket close handshakes with a bounded wait for peer acknowledgement, preventing Windows connection resets from dropping v2 subscription terminal close codes.
- Made the Windows updater helper tolerate the brief missing-record window that can occur while the parent atomically replaces the durable handoff record, without retrying malformed or unauthenticated records.
- Fixed lazer paused/repeated-time samples so they retain gameplay mode and mod identity without leaking gameplay or precise state after returning to the menu, preventing `.play.mods.rate`, realtime BPM, and osu!mania timing windows from flapping to NoMod between polls.
- Added standalone `-h`/`--help`, `-s`/`--setup`, and `-g`/`--generate-offsets` CLI actions. Offset generation measures managed field offsets from the running client's assemblies and atomically writes generator-produced offsets for its discovered version.
- Added a Linux startup warning when the running daemon lacks effective `CAP_SYS_PTRACE`, and made `process_vm_readv` permission denials emit one terminal error per osu! process generation instead of retrying silently.
- Replaced the root-only `--setcap` systemd installer with `--setup`, which accepts sudo or equivalent setcap authority, probes compiled eBPF and CN_PROC support, reports polling fallback, and narrows file capabilities to `CAP_SYS_PTRACE` plus only the loader capabilities required by a working eBPF backend. Official Linux archives and default local Cargo builds/installations now include `linux-process-events`; with `VOSU_PROCESS_EVENTS` unset, runtime automatically tries eBPF, then CN_PROC, then polling. If the maximum eBPF capability set cannot be applied, setup retries with ptrace-only privileges and still probes CN_PROC instead of aborting before fallback detection.
- Restored legacy counter compatibility by injecting the logical `window.COUNTER_PATH` into served counter HTML, allowing overlay settings WebSocket requests to identify the correct counter.
- Kept legacy overlay WebSocket deadlines anchored to their configured cadence across staggered client write-completion and catch-up wakes, preventing slow overlays from postponing 100 ms updates for fast overlays.
- Restored Linux gameplay snapshot freshness by reading valid process-memory batches directly instead of reparsing thousands of `/proc/<pid>/maps` entries for every primitive read; faults still retry through fresh mapping-aware validation.
- Coalesced ordered, non-overlapping same-page Windows process reads only when their span fits a bounded 1 KiB stack scratch, dispatched singleton `read_many` requests directly, and rejected/zeroed false full-length backend reads while retaining short-read retries and all-destination zeroing on errors.
- Reduced Linux process-event overhead with idle-poll bypass, bounded sorted queue coalescing, direct inspect/exit batching, delta-only eBPF tracked-map synchronization, early in-kernel candidate filtering, and reusable bounded CN_PROC receive storage; Linux 6.16+ also uses the `sched_process_exit` group-dead argument while older kernels retain the compatible fallback.
- Logged the effective process-event backend (`eBPF`, `CN_PROC`, or polling) and active bound server IP/port at startup, plus endpoint changes after successful listener rebinds.

### Documentation

- Updated installation, configuration, API, architecture, benchmark workflow, ownership, and release documentation for the vosu cutover.
- Recorded the durable clean-cutover and state-migration decision in [ADR 0007](docs/decisions/0007-vosu-clean-cutover.md).

## Historical releases

## 4.25.0 — Rust daemon cutover

This release replaces the shipped Node.js/Electron daemon package with one native Rust daemon while preserving the public **tosu** identity and version. Release archives remain `tosu-windows-v4.25.0.zip` and `tosu-linux-v4.25.0.zip`; each contains only the root `tosu.exe`/`tosu` executable and the authoritative `LICENSE`.

### Compatibility surface

- Retained the `tosu.env` bindings and defaults, the `tsosu.env` first-load migration, Windows program-directory storage, Linux XDG storage, counter discovery, central counter values, dashboard pages, and report surface.
- Retained the stable and lazer reader architecture, all four game modes, gosuMemory (`/json`, `/ws`), streamCompanion (`/json/sc`, `/tokens`), tosu v2 and precise state routes, the command WebSocket, counter APIs, and game/static file routes.
- Retained the public `tosu` executable, dashboard strings, data/config directory names, settings filenames, updater release channel, and existing counter data rather than introducing a `vosu` namespace.
- Kept legacy `/api/calculate/pp` on the pinned rosu-pp 4.0.1 behavior and moved live state calculation to the native Rust lazer calculator port.
- Embedded dashboard and offset inputs so release builds and normal runtime do not require Node.js, npm, Electron, CMake, .NET, or C#.
- Changed the Windows resource description to identify the executable as the **tosu Rust daemon**, rather than carrying the former TypeScript description.

This changelog does not claim native live parity for every osu! build. Supported processes still require matching memory patterns/offsets and native permission; release qualification must use the separately recorded stable/lazer live evidence.

### Intentional security differences

These changes deliberately reject unsafe or ambiguous inputs instead of reproducing exploitable behavior:

- HTTP and WebSocket authorization now requires `peer_ok && header_ok`. The normalized peer must be loopback or match an exact IP/four-component IPv4 wildcard entry; when a request supplies Origin/Referer, the selected header must also match an allowed hostname/IP token or `SERVER_IP`. An approved browser header alone no longer authorizes a hostile remote peer.
- User-supplied counter downloads require HTTPS in production, follow at most five validated redirects, reject HTTPS-to-HTTP downgrade, pin each connection to the addresses approved for that hop, and reject loopback, private, link-local, unique-local, CGNAT, multicast, reserved, benchmarking, and documentation-only destinations.
- Counter ZIP extraction rejects traversal, absolute paths, symlinks, excessive entries, and excessive expanded size. File routes reject traversal and symlink escape, and malformed/multiple/out-of-range media ranges return 416.
- POST bodies and WebSocket frames/messages are bounded. Unknown WebSocket paths return HTTP 404 rather than upgrading.
- Report and generated directory-index content is HTML-escaped.

### Intentional reliability differences

- Configuration writes use a same-directory temporary file, flush, and atomic replacement. Linux uses rename; Windows uses `ReplaceFileW`/`MoveFileExW` with bounded sharing-violation retries. Reload suppresses self-generated events and publishes one complete new snapshot.
- Listener reload binds a desired address before draining the old listener. A DNS/bind failure leaves the effective listener serving and retries with bounded backoff.
- Downloads validate status, timeouts, size, digest, and archive shape, clean partial files, and install from same-filesystem staging.
- Updates are single-flight and maintain an fsynced phase/owner/digest record. A copied helper performs crash-atomic replacement, waits for a private readiness signal, rolls back on candidate failure, and recovers or quarantines interrupted transactions according to verified target/backup digests.
- Windows archive/OneDrive guards run before replacement. The update API responds before the old daemon drains HTTP/WebSocket work and hands off.
- Logging uses a bounded asynchronous writer and flushes on fatal/graceful shutdown so memory polling does not wait on ordinary disk writes.

### Daemon-only overlay status

- The Electron/asdf-overlay in-game overlay and its updater are intentionally not shipped or launched in this release.
- `ENABLE_INGAME_OVERLAY`, its keybind/FPS settings, `/api/ingame`, `/websocket/commands`, and `__ingame__.values.json` remain recognized for configuration/data and browser-client compatibility.
- Setting `ENABLE_INGAME_OVERLAY=true` is preserved on disk but emits `In-game overlay is unavailable in the Rust daemon-only build; ENABLE_INGAME_OVERLAY is ignored.` The daemon never silently rewrites it to false.

### Build and delivery

- Pinned the workspace to Rust 1.96.1 and edition 2024, with locked dependencies and native Windows/Linux CI.
- Native CI runs formatting, Clippy, workspace all-target/all-feature tests, process-memory self-read coverage, updater recovery coverage, and locked no-default-feature release builds.
- Release-profile builds reject the development-only `test-harness` feature.
- Tagged Windows builds retain SignPath signing and verify the signed executable's version/icon/resource fields before publishing.
- Packaging validates the exact two-entry archive root and publishes only the Windows and Linux daemon ZIP assets.

### Licensing and retained development references

- This historical release was licensed `LGPL-3.0-only`; its existing root `LICENSE` was unchanged and authoritative at that release.
- Added third-party notices for embedded Vue, Roboto, IcoMoon-generated icons, retained images/static assets, Rust crates, the pinned rosu/osu! calculator inputs, and the pinned lazer-calculator reference.
- Retained oracle generators, source-revision manifests, reference sources/licenses, and committed golden fixtures for reproducible parity work. Generated Python bytecode and oracle/package build caches are not release inputs and are removed.

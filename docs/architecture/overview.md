---
type: Architecture Guide
title: vosu runtime architecture overview
description: Maintainer map of vosu’s runtime boundaries, process discovery, native memory access, state reduction, atomic publication, calculation contracts, configuration, files, updates, and failure behavior.
tags: [architecture, runtime, state, api, concurrency, maintainers]
---

# Architecture

This document is a maintainer map for the current Rust implementation of **vosu**. It describes ownership and runtime boundaries rather than duplicating user-facing setup or endpoint reference material. Architectural decisions are indexed in [decisions](../decisions/index.md); performance observations belong in [benchmarks](../testing/benchmarks.md).

[Runtime and configuration workflows](../workflows/runtime-and-config.md) cover startup, reload, listener replacement, and shutdown. [Compatibility and calculation workflows](../workflows/compatibility-and-calculation.md) cover public projections and the two calculation contracts.

## Goals and constraints

The daemon discovers running osu! clients, reads their memory without modifying them, reduces samples into coherent immutable state, and publishes compatible HTTP and WebSocket schemas. The implementation must preserve four vosu API surfaces—v1, stream companion, v2, and v2 precise—while supporting multiple client processes and both stable and lazer memory layouts.

Important constraints visible in the code are:

- Linux and Windows have different process, memory, path, focus, and update implementations; platform selection is compile-time (`crates/vosu-sys/src/process/{linux,windows}.rs`, `crates/vosu-sys/src/platform/{linux,windows}.rs`, `crates/vosu-core/src/updater/platform.rs`).
- Remote reads are fallible and may race the target process. Decoding distinguishes ready, pending/unchanged, unsupported, corrupt, and failed data instead of treating every failure as an empty value (`crates/vosu-plugin-api/src/memory.rs::ReadStatus`, `crates/vosu-osu-reader/src/memory.rs::MemoryReader`).
- Regular and precise sampling have independent configured cadences, but all state transitions are serialized before publication (`crates/vosu-osu-state/src/worker.rs::spawn_state_worker_with_clock`).
- Public wire views decode one coherent selected bus image with a resolved session/roster; adapters never load independent root snapshots (`crates/vosu-surface/src/state.rs`, `crates/vosu-core/src/server/bus_provider.rs`).
- Calculation compatibility has two contracts: state-driven live calculation uses the dedicated calculator crate, while the calculation endpoint follows the legacy rosu-pp-js-compatible builder (`crates/vosu-osu-calc/src/engine.rs`).

## System context

```mermaid
flowchart LR
    Game[osu! stable or lazer] -->|process discovery and read-only memory access| Vosu[vosu daemon]
    Config[vosu.toml and local files] -->|watch and reload| Vosu
    Vosu -->|HTTP JSON, files, pages| Client[overlay or API client]
    Vosu -->|WebSocket state and commands| Client
    Vosu -->|release HTTPS only| Remote[18-lab-dev/vosu releases]
    Vosu -->|logs, cache, settings, downloads| Disk[vosu platform application roots]
    Parity[tools/live-parity] -. captures and compares .-> Vosu
    Parity -. compares against pinned upstream daemon .-> Reference[upstream tosu parity reference]
```

One executable runs the daemon and, in a separate invocation, one child host per process plugin. Hosted tools are browser pages, not processes. osu! is an observed external process; overlays, browsers, release services and the filesystem are external dependencies. [ADR 0008](../decisions/0008-external-in-game-overlays.md) keeps in-game rendering outside the daemon. `tools/live-parity/run.py` orchestrates deterministic upstream-tosu-versus-vosu captures for the supported Windows/stable, Windows/lazer and Linux/lazer matrix; it is not a production service.

## Containers and ownership

```mermaid
flowchart TB
    Entry[src/main.rs] --> Runtime[crates/vosu-core/src/runtime/lifecycle.rs<br/>ProductionRuntime]
    Runtime --> Config[crates/vosu-core/src/config<br/>ConfigStore]
    Runtime --> Discovery[crates/vosu-core/src/plugin/discovery.rs<br/>DiscoveryService]
    Discovery --> Plugin[crates/vosu-osu<br/>classification and session lifecycle]
    Plugin --> Process[vosu-plugin-internal PlanMemory<br/>core executor over vosu-sys]
    Process --> Readers[crates/vosu-osu-reader<br/>stable and lazer readers]
    Runtime --> Adapters[Bundled upstream, gosuMemory and streamCompanion adapters]
    Readers --> Workers[crates/vosu-osu-state/src/worker.rs<br/>regular and precise capture]
    Workers --> Reducer[crates/vosu-osu-state/src/bundle<br/>StateBundle]
    Reducer --> Publisher[vosu-osu ABI publisher]
    Publisher --> Bus[vosu-core state bus]
    Bus --> Surface[vosu-surface coherent capture]
    Surface --> Adapters
    Adapters --> Server[crates/vosu-core/src/server HTTP and WebSocket transport]
    Runtime --> Hosts[Bundled dashboard, overlay and tool hosts]
    Hosts --> Server
    Runtime --> Children[Approval-gated native plugin hosts]
    Reducer --> Calc[crates/vosu-osu-calc and<br/>crates/vosu-pp]
    Config --> Runtime
    Runtime --> Update[crates/vosu-core/src/updater/*]
    Runtime --> Desktop[crates/vosu-core/src/desktop/*<br/>tray and login service]
```

The root library exports only `BUNDLE` and `BUNDLED`. `src/main.rs` dispatches `plugin-host` first and `vosux`/`vosu x` second, before building Tokio and calling `vosu_core::runtime::run_cli`. Private root composition binds concrete adapter and host providers, including the overlay command relay; it owns no daemon service or business model. Core validates the complete ordered registry before creation: `vosu.osu`, `vosu.adapter.upstream`, `vosu.adapter.gosumemory`, `vosu.adapter.streamcompanion`, `vosu.dashboard`, `vosu.overlayhost`, `vosu.toolhost`. Only test-harness builds add `vosu.testkit.echo`. Core stops discovery, seals subscriptions and closes sockets, joins listeners, subscriptions and adapter workers, then destroys plugin instances before joining the remaining services. No root snapshot or control fallback remains.

`crates/vosu-core/src/desktop/login.rs` owns the opt-in Linux graphical-session user unit, independently of daemon startup and settings persistence. It injects the existing `PathResolver` and a `CommandRunner`, writes only a vosu-marked unit, and invokes `systemctl --user` without a shell or `--now`. Runtime composition treats startup reconciliation errors as warnings; settings save must reconcile before publishing or persisting `START_AT_LOGIN`.

On Windows, the same setting manages the single current-user `Run` value. The
[optional installer](../decisions/0026-windows-installer-and-storage.md) invokes
vosu to set it and the saved preference; its uninstaller removes only the
registration for that executable. `vosu_sys::platform::Paths` selects portable
or profile roots identically for daemon startup, `vosu logs`, and `vosux`.
The updater uses the executable location independently of the selected data roots.

Offset resolution is part of each discovered lazer instance lifecycle.
`crates/vosu-osu-reader/src/offset_generator.rs` receives the exact PID and version. The loader
first accepts a valid exact-instance cache entry, then matching embedded offsets,
then invokes the embedded self-contained generator against that same PID. The
generator returns bytes; the loader validates them and atomically installs the
versioned offsets cache entry.

The platform-matching generator ZIP and checksum are embedded in release
binaries. On first use, the plugin extracts the payload into
`<data>/plugins/vosu.osu/offset-generator` and reuses it only when its embedded
checksum matches. Validated versioned offsets live in the sibling
`offsets/<version>.json`; M1 does not migrate the old `<cache>/offsets` directory
(DH). No remote offset source, local-source environment override, or global
process scan is involved.
The generator uses no user-installed .NET runtime. Release builds require the
payload; a debug/development build without one reports an explicit
missing-bundle error. Maintainer preparation uses the .NET SDK and
`scripts/prepare-offset-generator.py`; generated binaries are not source inputs.

`crates/vosu-osu-reader/src/offset_generator/client_runtime.rs` stages the helper entry points
with the exact client's self-contained runtime pack and runtime configuration.
It replaces the helper's build-runtime dependency entry with the client's
managed/native runtime manifest, including NuGet framework replacements and
their transitive dependencies. Game application assemblies stay in the target's
isolated load context. Framework-version upgrades therefore require neither
an end-user SDK nor offsets measured under a different CLR. Entry points
and host libraries use hard links or copies rather than symlinks: the .NET host
canonicalizes the entry assembly path, and a symlink would select the original
bundle's runtime. Linux links the remaining runtime files; Windows hard-links
or copies them. Staging is generation-local and removed afterward; the
checksum-verified payload and game installation remain untouched.

### Process plugin boundary

The SDK validates packages for core; core selects one execution backend.
Linked bundled instances and permitted in-process loads use local vtables.
For a process grant, `ApprovalGate` checks the manifest and library
digests and development or installed provenance, then passes the verified
digest into `CREATE`. Only the child loads the verified library object.
Core retains native target handles, generation checks, read-plan
execution, state, resources and actions.

Two 2 MiB rings use event wakeups (Linux memfd/eventfd; Windows unnamed
section/events). Each dedicated ring reader routes frames without
dispatching plugin callbacks. A synchronous read result goes to the
blocked submitter, which dispatches it before `send` returns; ordinary
ingress and broker work stay bounded in core. Idle children are not
polled. A lost generation is retired once; its sessions detach with
`lost` and the supervisor backs off until the five-in-five-minutes
`failed` latch. Startup refusals are not retried, and manual restart
rechecks approval.

Linux sets `no_new_privs` before exec, then verifies the capability drop,
seccomp policy and parent-death signal before any library code. Only the
artifact-bound opt-in allows namespace creation; joining stays denied.
Linux pidfds track the child, not its descendants. Windows assigns a
suspended host to a kill-on-close job before resuming it, so core-only
death ends the job's descendants too. See the
[security disclosure](../security.md#native-plugin-execution) and
[M5 evidence](../v2/implementation-plan.md#m5-x2-outcome).

### Ownership map

| Concern | Primary ownership | Main entry points |
|---|---|---|
| Startup and process-wide lifecycle | `crates/vosu-core/src/app.rs`, `crates/vosu-core/src/runtime/lifecycle.rs` | `App::run`, `run_cli`, `ProductionRuntime::compose` |
| Client discovery, generations, focus | `crates/vosu-core/src/plugin/{discovery,session,focus}.rs`, `crates/vosu-osu/src/plugin.rs` | host-owned lifecycle and Focus rule |
| Native process access | `crates/vosu-plugin-api/src/memory.rs`, `crates/vosu-sys/src/process{,/linux,/windows}.rs`, `crates/vosu-osu-reader/src/process.rs` | `ProcessMemory`, `ProcessHandle`, platform backends |
| Signature/offset scanning | `crates/vosu-plugin-api/src/memory/pattern.rs`, `crates/vosu-sys/src/process/scanner.rs`, `crates/vosu-osu-reader/src/memory/stable/signatures.rs`, `crates/vosu-osu-reader/src/memory/lazer_{loader,offsets,version}.rs` | `Pattern`, `StablePatterns`, `LazerOffsetLoader` |
| Raw client decoding | `crates/vosu-osu-reader/src/memory/stable/*`, `crates/vosu-osu-reader/src/memory/lazer/*`, `crates/vosu-osu-reader/src/memory/snapshot/*` | `MemoryReader`, `StableMemory`, `LazerMemory`, raw snapshots |
| Capture scheduling and state transitions | `crates/vosu-osu-state/src/worker.rs`, `crates/vosu-osu-state/src/readers.rs`, `crates/vosu-osu-state/src/bundle/*` | `spawn_state_worker`, `StateBundle`, `SnapshotTransition` |
| Coherent state publication and selection | `crates/vosu-osu/src/publish.rs`, `crates/vosu-core/src/state/`, `crates/vosu-surface/src/state.rs` | ABI commits and captured selected images |
| Legacy wire construction | `crates/vosu-adapter-{upstream,gosumemory,streamcompanion}/` | adapter-owned typed views, DTO/direct/filter encoders |
| HTTP routing and authorization | `crates/vosu-core/src/server/routes.rs`, `crates/vosu-core/src/server/auth.rs`, `crates/vosu-core/src/server/service/*` | `Endpoint`, `RouteProviders`, `ProductionRouteDelegate` |
| WebSocket publication, subscriptions, and commands | `crates/vosu-core/src/server/{websocket,bus_provider}.rs`, `crates/vosu-core/src/server/api_v1/subscriptions.rs`, `crates/vosu-core/src/runtime/worker.rs`, `src/bundle/overlay/` | latest-only hubs, granted connection plans, API-v1 subscriptions and the bundled overlay command bridge |
| Listener bind/reload/drain | `crates/vosu-core/src/server/runtime.rs` | `ListenerRuntime`, `AxumListenerFactory`, `ListenerOwner` |
| Live and endpoint calculation | `crates/vosu-osu-calc/src/*`, `crates/vosu-pp/src/lib.rs` | `LiveStateCalculationBackend`, `LiveBeatmapEngine`, `LegacyRosuEngine` |
| Filesystem and platform paths | `crates/vosu-sys/src/platform.rs`, `crates/vosu-core/src/server/files.rs` | `Paths`, `safe_child`, `resolve_resource` |
| Configuration | `crates/vosu-core/src/config/*` | `ConfigStore`, `ConfigDocument`, `ConfigSchema` |
| Desktop integration | `crates/vosu-core/src/desktop/*` | session tray, executable ownership policy, Linux `login::reconcile` |
| Self-update | `crates/vosu-core/src/updater/*` | startup recovery, release validation, prepare/transaction/platform stages |
| Hosted tools | `crates/vosu-core/src/tools/`, `crates/vosu-tool-host/` | validated v2 web packages, tool settings, live launch authority and static UI serving through read-only leases |
| Live compatibility validation | `tools/live-parity/*` | `run.py`, `parity_capture.py`, `parity_compare.py`, `parity_diff.py` |

## Runtime data flow

```mermaid
sequenceDiagram
    participant D as Core DiscoveryService and vosu.osu sessions
    participant M as Memory readers
    participant W as State worker
    participant R as StateBundle reducer
    participant P as ABI publisher and state bus
    participant S as Authorized surface capture
    participant A as HTTP and WebSocket APIs

    D->>W: identified session generation, offsets ready
    par regular reader thread
        W->>M: capture regular plan and context
        M-->>W: RawRegularSnapshot
    and precise reader thread
        W->>M: capture precise context and synchronization
        M-->>W: latest RawPreciseSnapshot
    end
    W->>R: apply accepted regular or precise sample
    R-->>W: immutable StateBundleSnapshot and next context
    W->>P: owning session ABI batch
    A->>S: coherent selected image
    P-->>S: immutable selected bus values
    S-->>A: one resolved session, roster and revision vector
    A-->>A: encode v1, stream companion, v2, or precise
```

### Discovery and reader boundary

Core's `DiscoveryService` queries a platform `ProcessSource`, matches enabled plugin manifests, and owns session generations. `vosu-osu` parses the attached process facts, declines debug clients, identifies `--tournament` stable managers as priority sessions, classifies stable/lazer, and identifies sessions. A matching name alone never makes a session; the [confirmation rules](#which-processes-count-as-osu) below do. Windows metadata is keyed by PID plus process start time, so reuse invalidates cached facts and detaches the old generation before attaching the new one. The upstream adapters capture core's focused session under the API-v1 Focus rule, where a tournament manager's `focus_priority` wins; no separate 1.x client selection remains.

#### Which processes count as osu!

Discovery matches process names, and wrapper scripts, AppImage helpers and test
stand-ins carry osu!'s name too. Such a process is only a candidate: it has no
API session, can't be focused, and overlays see nothing of it, until
`vosu-osu` finds a real client.

| Client | What proves it |
| --- | --- |
| osu!lazer (AppImage, extracted, packaged, Windows) | An `osu!.deps.json` beside the executable that names osu!. A version without offsets and a fork whose version vosu can't parse both count. |
| osu!stable on Linux | An `osu!.exe` (or `osulazer.exe`) process run by Wine. |
| osu!stable on Windows, or under an emulated Wine | One of the libraries stable ships (`osu!auth.dll`, `osu!gameplay.dll`, `osu!ui.dll`, `bass.dll`, `OpenTK.dll`) beside the executable or in the resolved osu! folder. |
| Tournament manager (`--tournament`) | Any of the above; it is always the stable priority session. |

Memory permission is not part of the proof, so a client vosu may not read is
still a session, and the dashboard shows it with the permission warning.

vosu looks once immediately, then every 500 ms, eight times in all. After that
it declines the process and logs one line. If the folder can't be looked at,
the candidate stays hidden and the dashboard lists it as "found, but can't be
read". When a process starts another program in place, as an AppImage launcher
does, core offers it again with its new name and path.

On Windows, core samples the foreground owner once every 100 ms and caches it before recomputing plugin focus. Surface captures carry that cached observation for every identified session, not a second OS query or timer.

`vosu_plugin_api::memory::ProcessMemory` is the object-safe all-or-error read boundary, with its request, error, status and signature-pattern vocabulary; `vosu-sys` implements it over native handles and owns the signature region walk and module tables. The plugin's `PlanProcessMemory` adapts synchronous `PlanMemory` requests (workspace-only `vosu-plugin-internal`) to the existing reader's pointer-width-aware `ProcessHandle`; core owns native handles and executes the plans. Stable scanning and lazer offset resolution stay above the OS backend. Each lazer session owns at most one resolver; detach/destroy cancels and joins it, and capture waits for immutable offsets.

Resolver version discovery, generated-offset parsing and cache installation run
on Tokio's blocking pool. The embedded generator uses a blocking-pool bridge
for filesystem operations, JSON merging and temporary-directory cleanup on every
exit path; its child processes remain asynchronous and cancellation-aware.

`crates/vosu-osu-reader/src/memory.rs::MemoryReader` is the client-decoding boundary. Stable and lazer implementations translate client-specific pointers and sentinels into typed raw snapshots and `ReadStatus`. Regular and precise reader instances are independent because their blocking capture threads cannot share mutable pointer caches. `ReaderSynchronization` copies only the small address state needed by lazer precise capture; stable leaves it empty.

### Regular and precise state

`crates/vosu-osu-state/src/worker.rs` owns two named blocking reader threads plus one async reducer task per ready process generation. The regular path is backpressured by a one-slot permit channel, so only the requested capture plan is produced. The precise path overwrites a latest-only slot; it does not queue every high-frequency observation. The reducer gives regular input priority, rejects samples whose source, generation, sequence, mode/mod context, or hit-error suffix is stale, then calls `StateBundle::apply_regular` or `StateBundle::apply_precise` serially.

The plugin owns one Tokio scheduler worker; reader threads send each sample to
the serialized reducer, which publishes synchronously onto the state bus.
There is no per-publication task or reducer polling timer. Heavy
PP/progressive calculation runs through the blocking pool, while capture and
shutdown retain their existing generation checks and bounded lifecycle.

A regular tick waits for its calculation only briefly: 50 ms for the first one
of a map, mode and mods, 5 ms afterwards. If it takes longer, the tick publishes
the values read from the game and the calculation runs on. No other starts until
it ends, and later ticks do not wait for it. Its result is applied by the next
regular tick, unless the map, mode, mods or play it was for is over. Until a map
has values of its own, or if it cannot be calculated, its map values publish as
they do before any calculation (zero, empty or null), never as another map's. The
one exception is a selection without a folder, such as osu!'s theme music, which
keeps the previous map's values.

Authorized ABI and bundled-surface subscriptions drive sampling lanes. The game plugin synchronously combines direct and tournament-source demand. Gameplay-only lanes stay dormant outside play; root configuration no longer supplies legacy input flags.

Each connection owns a selector plan and schema-local RAII lease. Replacement updates that subscription atomically; disconnect and shutdown release only that lease. API v1 retains independent demand.

Filtered encoders assemble immutable adapter-owned views from one coherent selected image, preserve legacy filter order and share successful subtrees/bytes within bounded caches. No selected-field v2 subscription transport remains.

The game-plugin reducer emits immutable source snapshots internally. The ABI publisher projects changed namespace fields atomically and coalesces concurrent source updates. Source snapshots never cross the bundled surface or reach an adapter.

Settings values are an immutable shared graph (`Arc<SettingsObject>`), with one lazily initialized default graph. Captures copy it on write only when a known setting changes; unchanged publications and snapshots share it. Change detection preserves JSON object insertion order and floating-point representation so sharing does not change serialized output.

Hit-error reads and appends require an authoritative precise `Play` status rather than a stale regular-context fallback. The first-object/150-ms timing guards do not suppress hit errors or reset their history. A native list rewind updates the acknowledged cursor without erasing accumulated `all`, `press`, or `release` events or their totals. Pause/results retain history; map exit and a genuine retry reset the attempt through the regular lifecycle/epoch boundary.

Schema providers use the configured regular/precise cadence and cache by relevant semantic revisions plus session/focus identity. Irrelevant precise-only changes retain regular encodings. HTTP performs demand-free coherent current reads; WebSocket consumers own authorized subscriptions.

### State bus (M2)

Alongside [ADR 0002's atomic publication](../decisions/0002-immutable-latest-only-snapshots.md),
`crates/vosu-core/src/state/` owns the game-agnostic bus: immutable per-session
namespace documents, manifest-derived grants, schema-lane demand, audience
projection and latest-only subscriptions. A `PUBLISH_BATCH` is validated in
full before one serialized ArcSwap replacement; an invalid batch changes neither
values nor revision. Committed state is capped at 4 MiB per namespace and
65,536 keys per session. Core embeds trusted schema inputs and consumes the
SDK's bounded `manifest::schema` compiler and demand union; it retains registry
lifetime, grants and rollback, not a second lane walker. This is load-time
metadata extraction, not runtime JSON Schema validation of published values.

`crates/vosu-osu/src/project/` maps each accepted snapshot into `vosu.status`,
`vosu.chart`, `vosu.play`, `vosu.skin` and `vosu.osu`; core supplies
`vosu.client`. `publish.rs` diffs a fixed pointer partition and sends changed
values as one batch after identification, coalescing concurrent snapshots and
foreground refreshes. Unchanged snapshots publish nothing. The
[state-schema parity map](../v2/state-schema.md#1x-to-20-field-mapping)
defines the common formulas and the intentional 1.x differences.

The production plugin publishes only to the bus. `demand.rs` synchronously
combines direct authorized bus demand with instance-owned tournament demand.
Selectors overlapping `/vosu.osu/play/hitOffsets` or
`/vosu.osu/play/keyHitErrors` opt into extended reader collection; precise-lane
demand alone does not. The retired `ENABLE_*` keys gate nothing.

ABI readers and `vosu-surface::state` share subscriptions, demand and grant
checks; one-shot surface reads create no demand. API audiences always strip
`vosu.osu.internal`, including installation/current-file paths. Plugin
readers need an explicit `field:vosu.osu.internal` or descendant grant;
`field:vosu.osu` alone does not grant it. Core strips non-owner process facts
from session replay. Detach flushes final selected state before its terminal
event and closes the store.

M2 alone did not replace the HTTP/WebSocket compatibility providers. M3 added
the `/api/v1` transport and resource references; M4a replaced the providers
with the bus projections described below.

### API and server publication

The bundled adapter crates own wire construction: `vosu-adapter-gosumemory` (`/json`, `/ws`), `vosu-adapter-streamcompanion` (`/json/sc`, `/tokens`) and `vosu-adapter-upstream` (`/json/v2`, `/json/v2/precise`, their feeds, legacy game files and calculation). Each builds a typed immutable view from one coherent, grant-checked surface capture of the focused session. `crates/vosu-core/src/server/bus_provider.rs::BusStateProvider`, one per schema (`crates/vosu-core/src/runtime/adapters.rs`), serves HTTP and WebSocket from the same latest-only encoding cache. HTTP reads are demand-free captures; each WebSocket connection owns one RAII selector lease, and the leases of a schema share one surface subscription. No route reads game memory or a typed game snapshot.

`crates/vosu-core/src/server/routes.rs` classifies exact methods and paths into typed `Endpoint` values, enforces authorization and request-body limits, and delegates state, calculation, files/pages, counters, settings, reports, updates, and WebSocket upgrades through narrow provider traits. `crates/vosu-core/src/server/runtime.rs::ListenerRuntime` resolves and binds desired targets, retains the old effective listener if replacement resolution/bind fails, and drains superseded listeners. `ListenerOwner::start` does not report readiness until the initial address is actually bound.

`auth::MutationAuthorization` separates exact same-origin mutation intent from the overlay-compatible read policy. Dispatch enforces it before every management POST and captures it in request extensions for WebSocket upgrades. The production socket transport permits read/settings/filter commands on untrusted-origin sockets, but closes them before any state-changing command reaches `CommandProcessor`. This preserves stock hosted counter writes and non-hosted reads without adding a handshake token.

`crates/vosu-core/src/server/origins.rs` separates trusted dashboard pages/management from the unchanged overlay origin ([ADR 0016](../decisions/0016-separate-dashboard-origin.md)). Each listener has an explicit origin role and shares effective address metadata. Dashboard mutations require exact dashboard provenance plus a per-start CSRF token; dashboard HTML is not CORS-readable, and overlay static files never run on that listener. Overlay command-socket settings and scoped key grants retain their compatibility contracts. This browser-origin boundary does not authenticate against malicious native same-account clients.

### Dashboard, overlay and tool listeners

Core owns exact routing, peer/origin/CSRF checks and privileged
management handlers. The three hosts depend on `vosu-surface`,
`vosu-plugin-api` and `vosu-plugin-internal`; only the overlay host also
uses `vosu-net`. They depend neither on core nor on one another. The
[A7 method and path inventory](../v2/implementation-plan.md#route-method-listener-and-provider-inventory)
lists the adapter, counter, plugin, tool and catalog routes.

- `vosu-dashboard` (`vosu.dashboard`) registers dashboard `GET` shells
  `/`, `/settings`, `/available`, `/tools` and `/plugins` and its assets. Core injects
  page context and serves `GET /api/settings` and
  `GET /api/dashboard/status`; the host receives no settings values or
  credentials. Browser status also reads public session summaries from
  overlay-origin `GET /api/v1/sessions`, without a subscription or
  precise demand. The dashboard listener neither serves nor proxies API v1.
- `vosu-overlay-host` (`vosu.overlayhost`) owns overlay discovery,
  catalog cards, settings/profiles, `/websocket/commands` processing and
  static files. Core authorizes writes and feed admission, persists
  `vosu.overlayhost`'s `static_folder_path` override in `PluginSettingsStore`
  (`<config>/plugins/settings.json`, delivered resolved through ABI settings),
  and mints the read-only `RootLease` for serving. Overlay writes use hardened
  ZIP and atomic publishing from `vosu-net`, not the lease.
- `vosu-tool-host` (`vosu.toolhost`) serves static UI, artwork,
  password-filtered `_settings`, `GET /tools/_host/v2/bridge.js`, theme
  and design assets. Core discovers SDK-validated v2 tool manifests, owns
  enabled/trust/settings state and pushes a redacted `ToolHostView`. Core
  owns the launch page (`GET /tools/_host/v1/launch`) and
  `POST /tools/_host/v1/session`, refuses service workers that could control a
  tool (`server/routes/service_workers.rs`) and checks live action/job authority;
  the host never receives the session. The service, readiness protocol,
  proxy, path context, tool CLI and v1 bridge are gone. A `tool.toml`-only
  package is reported `needs-2.0-update` and never parsed, run or served.

Core serves plugin schemas and effective settings at
`GET /api/plugins/<id>/settings`. A valid dashboard settings write is
atomic and delivers one complete `SETTINGS_CHANGED`; it never echoes
passwords. Catalog sources, trust, credentials and reviewed install plans
remain core services. Core and the package checker share the SDK's
manifest/catalog validators, not a parser in each host.

Dashboard off (`ENABLE_DASHBOARD = false` or `VOSU_DASHBOARD=off`) suppresses
its listener and instance, not its compiled registry entry. Startup, tray
and second launch open no dashboard. Overlay, adapter, tool and API v1
routes remain available; so do **Show logs** and `vosu logs`. Windows
graphical launches have no persistent console; terminal launches retain
normal CLI behavior. Logs are local, not a network endpoint.

The overlay listener records exact `/websocket/v2/subscribe`,
`/files/skin/` and `/api/ingame` attempts and returns the ordinary 404
without upgrade or redirect. The bounded D20 recorder feeds the dashboard
notice, never disables an overlay, and logs only the first exact
`/api/ingame` request per daemon run. See the
[observed X0 results](../testing/verification.md#m7-x0-functional-evidence).


Compatibility WebSocket connections belong to `crates/vosu-core/src/server/websocket.rs::WebSocketHub`; publication tasks belong to `WebSocketHubs`. Each client has one pending state frame. Shutdown seals registration and sends protocol close 1001 before cancelling publication loops. The API v1 subscription service seals new worker admission and joins existing workers before plugin destruction. The selected-field `/websocket/v2/subscribe` feed is removed. The bundled overlay host's `CommandProcessor` parses commands; `src/bundle/overlay/relay.rs` delivers browser relays and joins its worker.

State delivery retains its one-frame latest-state bound. Compatibility control queues and the shared relay mailbox each have capacity 16; relay producers use nonblocking admission, and shared delivery never waits for a recipient mutex/control queue. Saturated recipients are cleaned up without stalling healthy recipients. Legacy filter parsing caps input nodes/depth and deduplicates the resulting projection.

### Calculation path

There are two intentional paths:

1. **Live state calculation.** Regular state transitions build requests in `crates/vosu-osu-state/src/bundle/calculation.rs`. `crates/vosu-osu-state/src/state_backend.rs::LiveStateCalculationBackend` resolves beatmap readiness, parsing/cache state, gameplay/result progression, and runs blocking work outside the async reducer. `LiveBeatmapEngine` delegates difficulty, strains, and performance to the `crates/vosu-pp` Rust facade, whose `rosu-map-api` and `rosu-pp-api` workspace members preserve pinned upstream evidence and licensing boundaries. Results return to the reducer only when their state key and calculation generation are still current.
2. **Calculation endpoint.** The registered `/api/calculate/pp` route in `src/bundle/adapters/routes.rs` calls `vosu_adapter_upstream::calculate`. It selects the captured session's current beatmap or a canonical regular `.osu` file inside declared roots and invokes `vosu_osu_calc::engine::LegacyRosuEngine`. This preserves the legacy rosu-pp-js-compatible setter order rather than using the live calculator contract.

Beatmap parsing, timing/events, object graphs, and cache ownership are under `crates/vosu-osu-calc/src/beatmap/*`; progressive gameplay/result state is under `crates/vosu-osu-calc/src/progressive/*`.

## Configuration, files, and updates

`ConfigStore` treats the platform config root's `vosu.toml` as the canonical flat, typed TOML document with 13 uppercase core binding names. On normal (stable) roots, `crates/vosu-core/src/migration/` runs an idempotent, crash-recoverable offline 1.x → 2.0 conversion before `ConfigStore::initialize`, persisted in `<config>/migration-v2-journal.json` (prerelease roots skip it and use their read-only bootstrap). Before any destructive write, the migration snapshots and validates legacy inputs (`vosu.toml`, `vosu.env`, and `tosu.env` layered as `vosu.toml > vosu.env > tosu.env > defaults`, 1.x catalog sources, `tools/state.json`, `tools/overlay-catalog-state.json`, and `<data>/tools/`). It imports missing `vosu.osu` and `vosu.overlayhost` overrides into `PluginSettingsStore` (`<config>/plugins/settings.json`, published via `atomic_replace`/`read_published`, fail-closed on corruption), publishes canonical stripped `vosu.toml` (removing the 6 moved keys and 4 retired keys) before deleting readable legacy dotenv files, migrates 1.x catalog sources verbatim with exact-official-only trust, disables 1.x `tool.toml`-only user tools without touching durable data or user overlays, and records offline replacement and AF.2 copy-only transfer intents. Malformed canonical TOML or legacy inputs fail startup before any write or removal. The parent-directory watcher reacts to create/modify events for the canonical path, parses complete valid documents, and leaves the last-good `Arc<Config>` published when a reload is malformed. Programmatic updates publish immediately and schedule a debounced atomic save. Runtime config and plugin-settings wiring live in `crates/vosu-core/src/runtime/config.rs`; authorization, listener targets, and overlay roots are reloadable rather than process globals.

`crates/vosu-core/src/runtime/catalog_migration.rs` connects the normal-root
journal to the catalog operation lease. Refresh projects only newly validated
candidates into intent resolution; a rejected catalog supplies diagnostics, not
installable entries. The ordinary plan registry pins the intent and checks the
same approvals as every catalog install. Before publishing an authorized
successor, the journal pins the next installed generation so the tool
replacement code can carry preferences forward after the commit or on restart.
The install handoff runs the AF.2 copy before starting a committed plugin, and
reports destination collisions through the dashboard status.

Windows shared file persistence (`crates/vosu-sys/src/platform/windows.rs::atomic_replace`) keeps the existing public name intact while `ReplaceFileW` merges metadata through a private hard link, then publishes with same-volume `FileRenameInfoEx` (`REPLACE_IF_EXISTS | POSIX_SEMANTICS`) and flushes the merged file before and after publication. Existing readers keep valid old handles; new opens see the replacement. This retains the target's DACL, creation time, streams, encryption/compression and other `ReplaceFileW` metadata without copying its old contents or exposing that API's multi-step public-name gap. A delete-access guard and a shared two-second retry budget cover both access-denied and sharing violations from readers without share-delete. A missing target uses the existing creation path. FAT/exFAT and remote filesystems reporting unsupported hard links retain the previous `ReplaceFileW` fallback and its weaker concurrent-reader visibility; no hard-link atomicity claim applies there. Filesystems supporting hard links but rejecting extended POSIX rename use a bounded `MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)` fallback, which can be delayed by open readers. Private `.vosu-atomic-*` staging directories are cleaned on success/error, and startup sweeps at most 2,048 entries to depth four under the Windows program/config/data/cache root. Only the known staging layout is removable; an exclusive lease protects live writers. The updater's JSON install record uses this shared helper, while executable swap/backup/recovery remains the separate updater platform implementation.

`crates/vosu-sys/src/platform.rs::Paths` resolves program, launch, config, data, and cache roots and creates the latter three. On Linux, `crates/vosu-core/src/migration/tosu_import.rs` then copies settings and overlays from tosu's XDG roots once, if a release root has no state of its own. It only reads tosu's roots; `<config>/tosu-import.json` records the progress, so an interrupted copy is finished and a finished one never repeats. Default static content is under the data root; custom relative static paths are relative to the launch directory. `crates/vosu-core/src/server/files.rs` owns percent decoding, containment checks, platform-secure opens, directory indexes, media ranges, and content types. Invalid, malformed, and escaping public paths collapse to not-found rather than exposing host filesystem details.

`ReloadableCounterService` replaces only root-specific filesystem selection on reload. Install admission (four jobs), the install gate, cancellation and active-job join accounting remain shared across all generations; detached jobs remain shutdown-owned after HTTP cancellation. No retired-generation registry is needed.

`crates/vosu-core/src/updater.rs` and its `release`, `prepare`, `transaction`, `startup`, `helper`, and `platform` modules form a crash-recoverable transactional, single-flight update boundary. Release validation precedes preparation; a durable `.vosu-update.json` install record drives candidate/rollback recovery on the next start. Update handoff is owned by the application lifecycle so the listener and other services shut down before replacement. Release archive entry and expanded-byte limits are enforced in this boundary.

Candidate/rollback readiness uses a one-use secret delivered only through the exact child's piped stdin, not process-visible arguments or the durable record. The public transaction token still selects the transaction but cannot substitute for that readiness secret.

## Deployment variants

- The workspace builds one `vosu` binary across the production crates: `vosu-core`, `vosu-net`, `vosu-sys`, `vosu-plugin-api` (published SDK), `vosu-plugin-internal`, `vosu-surface`, `vosu-osu`, `vosu-osu-model`, `vosu-osu-calc`, `vosu-osu-reader`, `vosu-osu-state`, `vosu-adapter-support`, `vosu-adapter-upstream`, `vosu-adapter-gosumemory`, `vosu-adapter-streamcompanion`, `vosu-dashboard`, `vosu-overlay-host`, `vosu-tool-host`, and the internal `vosu-pp` facade plus its `rosu-map-api` and `rosu-pp-api` members; plus the test/dev-only `vosu-plugin-testkit`, `vosu-test-harness`, `vosu-proptest`, and `vosu-release-smoke` packages (`Cargo.toml`). The harness, testkit, proptest, and release-smoke crates are test support, not production daemon components.
- Windows supports stable and lazer discovery/memory access. Linux supports native lazer and stable through Wine. For Wine installs, `crates/vosu-osu-reader/src/discovery/linux.rs::resolve_osu_path` resolves the game root from `VOSU_OSU_PATH`, `${XDG_DATA_HOME:-$HOME/.local/share}/osuconfig/osupath`, or the target command line. The formal `tools/live-parity/live_parity.py::SUPPORTED_MATRIX` currently lists Linux/lazer but not Linux/stable; that tooling matrix is narrower than runtime support.
- Native backends are selected with `cfg(windows)` and `cfg(target_os = "linux")`; there is no generic production process provider for other operating systems.
- Release builds use thin LTO, one codegen unit, stripped symbols, and abort-on-panic (`Cargo.toml`). Panic therefore terminates the daemon rather than unwinding production resources.

## Concurrency and failure behavior

- Process generations own cancellation tokens. Resolver tasks and state workers are cancelled and joined before their generation is released; the supervisor aborts only after its bounded shutdown wait.
- Blocking memory capture and live-state calculation run outside Tokio worker threads. The legacy calculation endpoint currently calls `LegacyRosuEngine` synchronously from its request provider. The binary bounds Tokio shutdown because an already-running `spawn_blocking` live calculation cannot be aborted.
- Configuration persistence/reload and ordered console/file writing each have one blocking owner. Counter-page discovery admits at most two blocking scans at once; report generation has a separate single-operation admission gate and bounded retained log content. Admission happens before spawning; cancellation does not free a running worker's slot prematurely.
- V1/V2 encoders borrow large graph/hit-error vectors through defaulted generic DTO storage, while public owned builders retain `Vec` defaults and the same wire schema. Precise encoding also borrows arrays, and V2 encoding uses the existing serialized graph cache without cloning its backing vectors.
- Live full-map and progressive calculations share prepared immutable map storage and full difficulty/maximum-score results. Stable mania replay snapshots share retained frame backing across unchanged polls; append/acknowledgement/rewind/score replacement preserve reset semantics.
- Latest-only precise capture, per-PID worker-to-supervisor publication slots, and atomic snapshots bound queue growth and prevent mixed publications. A late publication from an older process generation cannot replace a newer pending generation.
- Read errors are retained/reported according to method-specific policies in `crates/vosu-osu-reader/src/memory.rs::ErrorReportCounters`; transient target races need not erase last-good state. Corrupt lengths and address arithmetic fail explicitly at the process boundary.
- A failed listener reload leaves the previous listener effective. Listener shutdown stops accepts, waits up to `crates/vosu-core/src/server/runtime.rs::DRAIN_TIMEOUT`, then cancels survivors.
- Configuration, logging, startup recovery, initial binding, required embedded offsets, required `vosu.osu` load/create, and missing production discovery can fail startup. A quarantined update recovery is logged and startup continues; active-owner conflicts receive the dedicated exit status.
- Shutdown is dependency ordered in `ProductionRuntime::shutdown`, and WebSockets close before their backing snapshot provider can be dropped.

## Quality risks and change hotspots

1. **Compatibility drift.** Four schemas, two calculator contracts, and stable/lazer sentinel behavior are intentionally distinct. Changes should start at the owning builder/reader, then be checked with targeted compatibility tests rather than normalized in a shared convenience layer. `tools/live-parity` is an optional diagnostic for suspected upstream divergence.
2. **Target-process races.** Addresses can become stale between discovery and reads. Keep native reads all-or-error, validate lengths/addresses, preserve generation and context checks, and never move decoding into platform syscall code.
3. **High-frequency work.** Precise polling can be much faster than regular polling. Avoid allocations, blocking Tokio tasks, or unbounded fan-out on `MemoryReader`, reducer, projection, and WebSocket hot paths. Use the measured evidence in [benchmarks](../testing/benchmarks.md), not assumed throughput.
4. **Atomicity regressions.** Capture one resolved session/roster and immutable cross-namespace selection, then decode an adapter-owned view; never loop independent focused reads.
5. **Calculator revision coupling.** `vosu-pp` records exact `rosu-pp`, `rosu-map`, and osu! framework revisions in workspace metadata and provenance inputs. Upgrading those sources or sharing the legacy endpoint engine with live calculation changes observable results and requires an explicit decision record.
6. **Filesystem and updater safety.** Path containment, canonicalization, atomic replacement, durable install phases, and startup recovery are security/reliability boundaries. Do not bypass them from route handlers or ad-hoc update code.
7. **Platform asymmetry.** Focus, module enumeration, process opening, secure file opening, paths, and executable replacement differ by OS. A change verified on one backend is not evidence for the other.
8. **Abort-on-panic.** Release panic strategy makes unchecked assumptions process-fatal. Treat `expect` sites on runtime data and poisoned synchronization recovery as architecture-sensitive.

When a change alters one of these boundaries, record why in [design decisions](../decisions/index.md); when it claims a hot-path improvement, attach machine-specific evidence in [benchmarks](../testing/benchmarks.md).

For a directory-level ownership view, see the [source map](source-map.md).

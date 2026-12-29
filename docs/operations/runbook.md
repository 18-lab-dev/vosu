---
type: Runbook
title: vosu operations runbook
description: Practical operator notes for building, launching, diagnosing platform access, protecting the local API, handling updates, and understanding release constraints.
resource: docs/configuration.md
tags: [operations, runbook, security, release, troubleshooting]
---

# Operations runbook

## Documentation maintenance

Update ordinary Markdown in `docs/` in the PR that changes the documented behavior. Review affected contracts and architecture; preserve dated benchmark and experiment evidence rather than rewriting historical results. Documentation maintenance requires no recurring inference or whole-tree generation.

Documentation-only changes still run the documentation-link, provenance, and release-license checks and publish `CI required`; they do not alone require Rust compilation or native Windows verification. Code, package metadata, and workflow changes retain the applicable native gates.

## Launch checklist

- Set up a development checkout with [CONTRIBUTING.md](../../CONTRIBUTING.md); source builds use Rust 1.96.1 and `--locked`.
- Run `cargo run --locked` for local development; Linux process-event backends remain enabled by default.
- Run the daemon as the same desktop user as osu!.
- Confirm `127.0.0.1:24050` is reachable before investigating API readiness.
- Check that the client process is supported and that stable/lazer path and exact-instance offset resolution can complete.
- Keep `OPEN_DASHBOARD_ON_STARTUP` and `ENABLE_AUTOUPDATE` aligned with the intended environment in `vosu.toml`.

A state endpoint returning `500 {"error":"osu is not ready/running"}` means no focused ready instance is currently published; it is not by itself evidence that the server failed.

### Background daemon and logs

Graphical launches use the tray rather than an always-open console. **Show logs**
runs `vosu logs --follow` in a visible terminal; Ctrl-C closes only that viewer.
`vosu logs -n 100` reads the channel-aware data root's `logs/latest.log` and
retained archives without needing a working daemon or a network connection.
Following survives truncation and rotation. Windows retains the console
subsystem so terminal launches and CLI actions still print, wait and propagate
exit codes normally. Its embedded detached-allocation policy applies on Windows
11 24H2/Server 2025 and newer; older Windows detaches daemon-only private consoles
after startup (a brief flash is possible). Linux terminal selection is
`xdg-terminal-exec`, then `$TERMINAL`, then common installed terminals; the
last-resort default file handler is reported in the daemon log.

The internal `logs --window` switch is for the Windows tray: it explicitly
allocates a visible window despite the detached manifest. No HTTP log endpoint
or second executable is installed. See [ADR 0024](../decisions/0024-background-daemon-console.md).

## Configuration

Edit the platform config root's `vosu.toml`; it is a flat, typed TOML file with 13 uppercase core binding names. For example:

```toml
ENABLE_AUTOUPDATE = true
ENABLE_DASHBOARD = true
OPEN_DASHBOARD_ON_STARTUP = true
API_V1_SUBSCRIPTION_DEBOUNCE = 1.0
SERVER_IP = "127.0.0.1"
SERVER_PORT = 24050.0
DASHBOARD_IP = "127.0.0.1"
DASHBOARD_PORT = 24051.0
DEV_TOOL_ORIGINS = []
MAX_PACKAGE_MIB = 512.0
```

Plugin-owned settings (`vosu.osu`'s `CALCULATE_PP`, `POLL_RATE`, `PRECISE_DATA_POLL_RATE`, `SHOW_MP_COMMANDS`, `READ_MANIA_SCROLL_SPEED`, and `vosu.overlayhost`'s `static_folder_path`) live in `<config>/plugins/settings.json` and are edited in the dashboard on the **Plugins** page (`/plugins`, `GET`/`POST /api/plugins/<id>/settings`).

Open the trusted dashboard on port **24051**; overlay URLs remain on **24050** so OBS sources and browser storage do not move. `GET /api/dashboard` on the overlay origin discovers the effective dashboard origin. Wildcard dashboard binds map to loopback for local discovery. Startup and successful rebind logs print full clickable `http://` URLs for both listeners. Redirected old dashboard bookmarks preserve path and query and do not trust arbitrary Host headers.

Network changes in the dashboard require **Apply network settings**, then **Keep network settings** on the new dashboard origin within 30 seconds. The daemon itself rolls back unconfirmed changes, including after a closed page or an unreachable port typo such as `2405`. Only one change may be pending. File edits rebind both listeners independently as before. CIDR entries are supported: Tailscale uses `100.64.0.0/10`, not the public-space-covering legacy `100.*.*.*`. IPv6 CIDRs work too. The legacy `absolute` token matches only that literal hostname/raw browser header, never arbitrary remote peers.

Startup precedence is `vosu.toml > vosu.env > tosu.env > defaults`. On Linux, a release without state of its own first copies `tosu.env`, `settings/` and the overlays from tosu's folders. An unfinished copy is reported in the log and on the dashboard, leaves `pending` or `copied` in `<config>/tosu-import.json`, and is continued at the next start; deleting that file ends it. On normal (stable) 2.0 roots, first startup runs the crash-recoverable offline migration tracked in `<config>/migration-v2-journal.json` (prerelease roots skip it): it snapshots legacy inputs, imports missing `vosu.osu` and `vosu.overlayhost` overrides into `<config>/plugins/settings.json`, writes canonical stripped `vosu.toml` atomically, and only then removes readable legacy `.env` files. A malformed TOML file leaves the prior runtime configuration active during watch reload; at startup, malformed input leaves all sources untouched.

On Windows filesystems with hard links (including NTFS), concurrent readers of config/settings almost always see the old or new file throughout saves: metadata is merged privately and the public name is replaced by a single rename. Measured evidence (see `vosu_sys::platform::atomic_replace`'s doc comment) found 0 missing-name observations across 320k+ concurrent reads at normal load, but under extreme CPU contention (16 build jobs plus a second concurrent full build) 1 run in 10 showed transient `NotFound`s, each within 0.8-40ms of the rename call; this is not a reliability guarantee. vosu's own readers of files published through `atomic_replace` (not files published through tempfile `persist`, such as tool settings, `state.json`, or catalog sources, which this guarantee does not cover) go through a retrying read helper (`vosu_sys::platform::read_published`/`read_published_async`, up to 3 reads total — 2 retries — over roughly 50ms) to absorb that window, except a documented same-task read strictly after that task's own publish, where no other writer of that path can exist. Existing ACLs, creation time and alternate streams are preserved. Readers that deny share-delete can delay a save; access-denied/sharing failures are retried for at most two seconds. FAT/exFAT and remote filesystems without hard links retain the older replacement path, which can briefly hide the filename from concurrent readers. At startup vosu performs a bounded cleanup of inactive `.vosu-atomic-*` staging directories under its program directory; live leases, unrelated names/layouts and directory symlinks are not removed.

The dashboard’s installed cards persist pin state in browser local storage, keep pinned cards first, and reorder pins with **Move pin earlier/later** in each card's **⋯** menu. Shift-click a counter URL to open it in a new window, or press `/` outside an editable control to focus search. If catalog retrieval fails, the Available page can show an error while retaining the locally discovered installed count.

## Platform access

Linux stable uses Wine process discovery and native reads; lazer requires an exposed `osu!.deps.json` layout. A process that is only named like osu! is [not treated as a client](../architecture/overview.md#which-processes-count-as-osu); the log has one line saying what was missing. `VOSU_OSU_PATH` can override path discovery. If ptrace policy blocks same-user reads, use the distribution-appropriate configuration or narrowly grant `cap_sys_ptrace`; do not run the dashboard as root. Windows requires supported native process combinations and MSVC-built releases.

Offset resolution is automatic per discovered process: a valid versioned
`<version>.json` cache entry wins, then matching embedded offsets, then local
generation from that exact PID and version. Generation never downloads offsets,
scans another process, or uses a local-source override. The extracted helper
cache is separately keyed by platform/runtime and embedded bundle checksum.
The offsets cache lives under the bundled osu! plugin's data directory:
`${XDG_DATA_HOME:-$HOME/.local/share}/vosu/plugins/vosu.osu/offsets` on Linux
and `<data>\plugins\vosu.osu\offsets` under the selected Windows data root
(with the sibling `offset-generator` directory for the extracted helper
payload; prereleases use their `prerelease/` data root). Release binaries carry
the platform-matching self-contained generator; debug builds without a prepared
payload fail explicitly. End users do not install .NET.

Offset/signature resolution may remain pending and retry while a process is alive. A pending resolver alone does not confirm that a game build is supported.

## Security boundaries

Keep both listeners loopback-only unless remote access is deliberate and protected. Read authorization combines allowed peer IPs/CIDRs/legacy wildcard octets with allowed `Origin`/`Referer` tokens; a hostname token never authorizes an arbitrary remote peer. Management mutations run only on the dashboard listener with exact dashboard-origin provenance and `X-Vosu-CSRF`. The overlay listener rejects browser management mutations. Scoped API keys retain their explicit settings/profile exceptions, and overlay settings sockets keep their existing overlay-origin provenance or native broker credential. Preserve request/frame limits, root-confined files, escaped reports, HTTPS-only downloads, private/reserved destination rejection, ZIP safety checks, and same-filesystem replacement.

User-managed [API keys](../v2/api-keys.md) are a scoped alternative for
trusted sandboxed/remote/web clients, alongside the per-start loopback file
token. `settings:write` grants command writes and overlay value POSTs, not schema
saves; `profiles:manage` grants profile mutations. Neither grants updates,
install/delete, daemon settings, reports or key management. Peer `ALLOWED_IPS`
still applies. Use a TLS reverse proxy for remote access: HTTP/WS on a LAN leaks
credentials to observers. Browsers authenticate via the documented WebSocket
subprotocol; query strings never authenticate and CORS Authorization is not enabled.
Manage keys only from the same-origin dashboard. The config-root `api-keys.toml`
contains hashes and metadata, not secrets; keep Windows inherited ACLs private.
A malformed registry disables keys with a warning and remains untouched until
explicit management changes. Back it up before recovery. Revocation actively closes
associated command sockets with 1008, even while idle; pending HTTP POSTs re-check
authority after body receipt. Rename does not change scopes. On Unix, non-owner
registry ownership or group/world permissions warn but do not disable valid keys.


Native brokers may instead present the per-start `broker.json` token on loopback
`/websocket/commands` upgrades and overlay-origin HTTP value saves and profile
actions. It grants no schema or management authority. POST authorization is
rechecked after reading the body. Invalid credentials return 401; absent credentials keep
the prior behavior. See the [broker contract](../v2/native-brokers.md)
for paths, origin matching, one reread/retry, and inbound broker authorization.
Processes running as the same account that can read the file can write counter
settings; native clients could already forge Origin. Linux directory/file modes
are 0700/0600. Windows inherits ACLs: protect `%LOCALAPPDATA%\vosu` and its
parents, especially pre-existing directories with broad inheritable ACEs.
The file remains after shutdown, but its credential is invalid after restart.


### Security hardening and remaining trust

The October 2026 hardening preserves existing dashboard/counter URLs and settings protocols. It is not a claim that every finding in the partial security scan is resolved.

- **Native processes:** Linux discovery and opening require the daemon's real UID; Windows opening compares primary-token user SIDs. Linux checks the captured process generation after every native read and rejects the bytes on a mismatch; a PID is reused only after its process has exited and been reaped, so a generation that still matches after the read proves the read reached the same process. Dependency-file inspection is bounded and nonblocking for Linux FIFOs. This is not a sandbox for same-account game installations or the assemblies used by automatic offset generation.
- **Memory decoding:** mod expansion, tournament/chat/leaderboard collections and retained text have explicit budgets. Resource hashes must be empty or ASCII hexadecimal MD5/SHA-256 digests; hashes are validated before filesystem path slicing. Corrupt or excessive samples are rejected rather than silently trusting advertised collection lengths.
- **Counter installation:** the four-job admission budget, cancellation and join accounting are shared across root generations. Root reloads do not retain an ever-growing list of retired services. Metadata reads validate a regular opened file, reject Unix symlinks/FIFOs and cap content at 64 KiB. ZIP64 preflight rejects mismatched record/locator placement before the decoder can apply its shifted-record fallback.
- **Runtime limits:** intervals are capped at 60 seconds; oversized settings updates reject the entire update. Calculator input is capped at 64 MiB and graph output at 1,000,000 aggregate bins. Catch banana generation stops when f32 timestamp addition cannot advance and caps each object's output at 100,000. Ordinary spacing is retained; unusually long objects may be truncated. This local guard is documented separately from pinned external oracle evidence.
- **Transport and tools:** relay/control queues are bounded, slow relay recipients do not stall the shared worker, and filter depth/node budgets bound projection amplification. Offline comparison validates Git filter/attribute configuration before worktree status can execute it; dense alignment fails explicitly above 1,000,000 retained candidates instead of approximating its ordering semantics.
- **Bounded progress and delivery:** stable hit-error backlogs advance in chunks of at most 4,096 events per capture. Filter node/depth limits retain ordered last-write projection semantics. One-shot settings replies use bounded control handles independent of the receive mutex, so contention cannot drop a refresh or stall healthy recipients.
- **Updater readiness:** only the exact spawned candidate/rollback process receives the one-use readiness secret through its private stdin pipe. The secret is no longer passed in process-visible arguments; the transaction token alone cannot authorize readiness. Native helper replacement/rollback coverage remains required on each supported OS.
  This private readiness protocol is a clean cutover for the first daemon release; the only currently published release asset is the offset-generator bundle. Development binaries built with the older argument-token protocol must be replaced manually rather than relying on an old helper to update across this boundary.

**Still unresolved:** native same-account clients can read dashboard pages and forge browser provenance. The new dashboard port isolates installed overlay code from management APIs ([ADR 0016](../decisions/0016-separate-dashboard-origin.md)), not malicious local programs. Memory-derived file roots and automatic generation still rely on a trusted same-account game installation. Counter settings/schema files and total rendered output do not have a complete aggregate budget. Per-input and per-queue caps do not bound all concurrent calculations/connections. Legacy curve/slider expansion, other calculator hot-path complexity and some hit-error classification costs remain outside this patch. Keep loopback binding, normal-user execution and trusted counter/game installations; do not describe these mitigations as full isolation.


## Updates and releases

Startup updates verify the selected platform ZIP's published SHA-256 digest, stage exactly one root executable, and use a crash-recoverable helper/rollback flow. Set `ENABLE_AUTOUPDATE = false` in `vosu.toml` or pass `--update=false` to disable startup installation; release builds on self-updating installs still check for releases at startup. Use same-origin `POST /api/runUpdates` for the explicit route. On Windows, running directly from an archive stops startup; running from OneDrive skips the updater. A per-user installer copy still takes the same ZIP update in place.

Release packaging requires the two-entry platform ZIPs (executable and `LICENSE`), the Windows installer, the standalone `vosu_plugin.h` C ABI header, and the three Linux distribution packages. The release job writes `SHA256SUMS` for the final files. Windows verifies the daemon and installer resources and, when enabled, their Authenticode signatures; see the [code signing policy](../../CODE_SIGNING_POLICY.md). The updater reads release metadata from `18-lab-dev/vosu`, never selects the Setup EXE, and verifies GitHub's digest for the selected ZIP.

For vosu 2.0, the three public official default catalog sources are `18-lab-dev/vosu-tools`, `18-lab-dev/vosulay`, and `18-lab-dev/vosu-overlays` (each serving `catalog-v2.json` alongside a frozen 1.x `catalog.json`), while the Available page continues to list third-party overlays from the upstream tosu community catalog below catalog-source overlays. Before any stable `>= 2.0.0` release can be built or published, the fail-closed day-0 gate (`scripts/check-day0.py` and `scripts/day0_evidence.py`) verifies unauthenticated latest releases for those three catalog repositories plus `18-lab-dev/vosu-overlay-quickstart` (SemVer major 2), strictly checks `tests/fixtures/upstream/DIVERGENCES.md` for zero `temporary` or malformed rows, and verifies the candidate-bound format-1 release evidence manifest against the tag, candidate commit SHA, and draft release asset digests.

Official tools, overlays and plugins are released separately ([vosu-tools](https://github.com/18-lab-dev/vosu-tools), [vosulay](https://github.com/18-lab-dev/vosulay) and [vosu-overlays](https://github.com/18-lab-dev/vosu-overlays)), not embedded in vosu or added to the daemon ZIP. vosu 2.0 installs, updates and uninstalls them only through dashboard install plans: choose an entry on the Tools or Available page, review the plan (packages, dependencies and any plugin approvals) and confirm; uninstall from the package's Details. Catalog jobs show progress, and every package is checked against its catalog's SHA-256 and exact size before extraction. The former `vosux --install`, `--update`, `--uninstall` and `--sources` options are removed. Package installation does not change the daemon updater's archive layout.

Manage catalog development and production sources in **Settings / Catalog sources**: GitHub `owner/repo[@tag]`, a repository URL on GitHub, GitLab, Codeberg or a self-hosted GitLab/Gitea/Forgejo, or an HTTPS URL ending in `/catalog-v2.json`; add, remove, disable or reorder them. A 2.0 source resolves to its `catalog-v2.json`; the frozen 1.x `catalog.json` that official repositories keep publishing is ignored ([1.x coexistence](../v2/catalog-v2.md#1x-coexistence)). Fetch errors are shown per source and do not remove installed packages. The source list with its trust and private-network flags is stored atomically in the config root's `catalog-source-settings.json`, and credentials separately and write-only. The 1.x `tools/catalog-sources.json` is not read as a 2.0 source list; its one-time move is the [first-start migration](../v2/catalog-v2.md#first-start-migration-from-1x). HTTPS and public-destination checks (except a source's explicit private-network host), redirect limits, archive size/digest checks, and hostile ZIP rejection apply to every source. See [catalog sources and installation](../tools/protocol.md#catalog-sources-and-installation).

The release workflow creates a **draft** release (running `scripts/check-day0.py` on stable `>= 2.0.0` tags). Sign every file locally — including the two daemon ZIPs, the three Linux packages, and standalone `vosu_plugin.h` — with the OpenPGP release key (`6F0F 0D30 C09D 3A03 6246  A810 2CB6 524B B54B 2CDA`, public key in [`packaging/release-signing-key.asc`](../../packaging/release-signing-key.asc)) and publish in one step: `python scripts/sign-release.py --tag v<version> --publish` (adding `--evidence <manifest.json>` for stable `>= 2.0.0` releases, where `sign-release.py` re-runs the full day-0 gate and binds the manifest against the candidate commit and draft asset SHA-256 digests immediately before publication). The script checks each asset against GitHub's recorded SHA-256 digest, uploads `<asset>.sig`, re-verifies signatures that already exist (so a rerun fails on an asset replaced after signing), and publishes the draft only once every asset is signed. The repository has immutable releases enabled, so a published release accepts no new files: never publish the draft by hand before signing. v1.0.2 was published by the earlier workflow before signing and has no `.sig` files; its assets verify with `gh release verify-asset v1.0.2 <file> --repo 18-lab-dev/vosu`. The key never goes to CI; the same key signs commits and tags. For a semver prerelease tag (`v2.0.0-alpha.2`, `v2.0.0-rc.1`), `sign-release.py --publish` skips the stable day-0 gate, marks the release `prerelease`, and does not set it `make_latest`, so it never becomes the repository's advertised "Latest release" or a stable-update target; a stable tag publishes once day-0 and evidence verification pass.

For a stable candidate, include the Windows installer and `SHA256SUMS` in the
evidence manifest's release assets (`x86_64-pc-windows-msvc` and `any`,
respectively). The local publication gate binds both to their draft digests.

Release tags are `v<major>.<minor>.<patch>[-<prerelease>]` SemVer without leading zeros or build metadata, and must equal the root `Cargo.toml` package version exactly; `package-release.py validate-tag` enforces both before any build, and `sign-release.py` applies the same grammar before it signs. A prerelease must be an alphabetic label with optional numeric counters (`alpha`, `alpha.1`, `rc.2`) so that dpkg, rpm and pacman order it like SemVer. For a prerelease tag the workflow creates the draft as a GitHub prerelease with `make_latest=false` (`package-release.py release-flags`), so even a draft published by hand never becomes latest. A prerelease build runs on its own `prerelease/` storage roots, and the updater follows the build's channel. A stable build sees only stable releases. A prerelease build takes the highest newer version among the ten latest releases, so an alpha updates to a later alpha or to `2.0.0`, never to an older release such as `1.2.5`.

### SignPath signing setup

Signing is off until the repository variable `SIGNPATH_ORGANIZATION_ID` exists. Without it, both the daemon and installer are unsigned and are still checked for version resources. With it, the Windows job submits `vosu.exe` to SignPath project `vosu` under policy `release-signing`, builds the installer around the signed daemon, and submits the outer installer under the same policy. The default configuration is for the daemon; `windows-installer` is for the installer. The previously configured organization ID is `5b025426-9c79-4f04-87e8-64cf64131d0b`. Prerequisites outside this repository:

1. The repository must be public; SignPath Foundation signs open-source projects only.
2. The SignPath project `vosu` must be connected to `18-lab-dev/vosu` as a trusted GitHub build system, so SignPath verifies that each request comes from a run of this repository's workflow (origin verification). After the organization rename, check this registration; keep the existing project/policy slugs, organization ID, variable, and secret names unchanged.
3. The `release-signing` policy must require manual approval by an approver listed in the code signing policy.
4. The default artifact configuration must sign only `vosu.exe` and restrict its product name. The uploaded GitHub artifact is a ZIP with `vosu.exe` at its root:

   ```xml
   <artifact-configuration xmlns="http://signpath.io/artifact-configuration/v1">
     <zip-file>
       <pe-file path="vosu.exe" product-name="vosu">
         <authenticode-sign />
       </pe-file>
     </zip-file>
   </artifact-configuration>
   ```

   `build.rs` sets `ProductName` to `vosu` and `FileVersion` and `ProductVersion` to the package version's numeric `<major>.<minor>.<patch>.0`. For example, `2.0.0-alpha.3` carries `2.0.0.0`, while `vosu --version` reports `2.0.0-alpha.3`. `scripts/verify-windows-release.ps1` checks the resources against the tag after signing. A static configuration cannot pin a per-release version, so the version check stays in the workflow.

   Add an artifact configuration with slug `windows-installer` for the second
   submission. Use the same XML structure with `path="vosu-setup.exe"` and
   omit `product-name` because Inno Setup space-pads that resource. The workflow
   checks the trimmed product name and version, then publishes the signed
   file as `vosu-<version>-x86_64-pc-windows-msvc-setup.exe`.
5. The repository secret `SIGNPATH_API_TOKEN` must belong to a SignPath CI user that can submit to this project, and the variable `SIGNPATH_ORGANIZATION_ID` is added only after everything else here is in place. Once the variable exists, a missing or invalid token fails the tagged release at the signing step rather than publishing an unsigned archive.
6. Every team member must use MFA for GitHub and SignPath.

Before enabling signing, and after any change to the SignPath project, an approver confirms items 2–4 and 6 in SignPath. As of 2026-10-17 none of these SignPath-side settings has been verified from this repository, and v1.0.0, v1.0.1, and v1.0.2 are released unsigned; GitHub 2FA is enabled for both organization members but is not required by the organization. With `-RequireSignature`, `scripts/verify-windows-release.ps1` requires a valid Authenticode signature issued to `SignPath Foundation` with a timestamp countersignature.

### Linux distribution releases

The Linux release and unsigned-development build jobs use Ubuntu 22.04.
`python scripts/package-linux.py check-glibc --binary <vosu>` inspects
`objdump -T` and rejects requirements newer than glibc 2.35. Tagged release jobs
restore no Cargo caches: they build in a clean target directory from freshly
downloaded, `Cargo.lock`-verified crates, so no output from another run can reach
a published or signed binary. Development build caches include the runner
baseline so newer-host objects cannot leak into those artifacts.
Python 3.12 is installed explicitly because the runner defaults to Python 3.10.

After the exact two-entry ZIP passes smoke testing, release CI installs nfpm
2.47.0 from its SHA-256-pinned upstream archive and runs:

```sh
python scripts/package-linux.py build --tag v1.0.0 \
  --binary target/x86_64-unknown-linux-gnu/release/vosu --output dist
```

This stages the 256px PNG outside checksum-covered assets and builds and
inspects Debian, RPM, and Arch packages. The published set is exactly the two
ZIPs, `vosu_<version>_amd64.deb`, `vosu-<version>-1.x86_64.rpm`,
`vosu-<version>-1-x86_64.pkg.tar.zst`, and the standalone `vosu_plugin.h` C ABI
header (`include/vosu_plugin.h`). `package-release.py verify-set` rejects
missing, mismatched, or extra assets. Asset names always spell the SemVer `<version>`
(`vosu_2.0.0-alpha.1_amd64.deb`); GitHub would rename a `~`. The package
metadata carries each format's native version from
`package-release.py`'s `distribution_packages`: a prerelease is
`2.0.0~alpha.1-1` for Debian and RPM (`~` sorts before the release) and
`2.0.0alpha.1-1` for Arch, where a hyphen is invalid. `nfpm.yaml` sets
`version_schema: none` because nfpm's own SemVer split drops the prerelease
from Arch `.PKGINFO`.

The AUR package is `vosu-git`, which builds `main` from source with
[`packaging/aur/PKGBUILD`](../../packaging/aur/PKGBUILD) and `vosu.install`.
Releases do not render it because its version comes from `git describe`. After
changing it, build it in a clean Arch container, run `namcap` on the PKGBUILD
and package, regenerate `.SRCINFO` with `makepkg --printsrcinfo`, and publish
the recipe through the AUR maintainer account.

Before publication, clean Debian 12, Ubuntu 22.04/24.04, Fedora and Arch
containers install the corresponding local package with dependency resolution,
check launcher/icons, and run `vosu --help`. Debian also starts an isolated,
unprivileged daemon and checks HTTP 200. Capability setup is deliberately
nonfatal: post-install and post-upgrade run `/usr/bin/vosu --setup` as root,
printing `/usr/bin/vosu --setup` recovery guidance on failure. `getcap` records
whether the container could grant capabilities. The daemon never runs as root.
The smoke records file capabilities before clearing them only inside the
disposable container: rootless containers can set a capability outside their
bounding set, then refuse to execute that file. A second restricted Debian
install drops `CAP_SETFCAP` and requires the recovery hint without transaction
failure.

Packages do not ship or enable systemd units. Start at login is a per-user
dashboard option. Packaged executables in non-user-writable directories skip
self-updates and must be upgraded with the package manager. The unsigned
development workflow continues to produce ZIPs only, not distro packages.
See [ADR 0010](../decisions/0010-linux-distribution-packages.md).


### Unsigned development artifacts

`.github/workflows/version-build.yml` is independent of required `ci.yml` validation
and tagged `release.yml` publication. It uses only `contents: read`, no secrets,
signing, tags, releases, or updater publication. SignPath remains deferred for
this development path. A successful development build does not imply required CI
has passed.

- **Gate:** pushes to `main` are path-filtered to root `Cargo.toml`. Python 3.11+
  `tomllib` compares actual `[package].version` at the checked-out push tip against
  `github.event.before`, not `HEAD^`, so multi-commit pushes compare net changes.
  Dependency/comment-only changes and version changes reverted within the push
  skip both native jobs. A missing/zero base, failed depth-one base fetch, missing
  manifest, or invalid TOML fails the gate closed; manual `workflow_dispatch`
  explicitly builds the selected ref's current version without a base.
  GitHub's push path-filter limits still apply (including its 300-file diff limit);
  manual dispatch is the recovery path for a missed automatic run.
- **Scheduling:** one parallel Linux/Windows matrix, independent platform failures,
  45-minute build timeouts, and cancellation of obsolete runs on the same ref.
  Gate timeout is five minutes. A newer qualifying push with an unchanged version
  can cancel an older build and then skip; manually dispatch if that artifact is needed.
- **Build/cache:** pinned Rust 1.96.1 and action SHAs; native x86_64 GNU with exactly
  `--no-default-features --features linux-process-events`, native x86_64 MSVC with
  `--no-default-features`, both `--release --locked`. Before Cargo, the workflow
  uses the .NET 8 SDK to prepare the matching embedded helper bundle, including
  after cache restoration. Cargo always runs, including on exact cache hits.
  Download caches share the existing OS/lockfile namespace.
  Compilation caches are separate from CI/tag builds and partitioned by OS,
  architecture, toolchain, target, and feature/profile mode. Weekly plus
  lockfile/manifest generations bound snapshots; same-mode fallback reuses older
  versions without crossing platforms or features. Incremental compilation is off.
  Only the isolated release smoke crate is tested here; required CI owns full suites.
- **Payload:** each Actions artifact contains
  `vosu-unsigned-dev-v<VERSION>-<FULL_SHA>-<TARGET>.zip`, retained for 14 days with
  upload compression disabled (the inner ZIP is already compressed).
  The ZIP carries the root binary, `BUILD-INFO.json` (unsigned status, version,
  commit, target, toolchain, features), root `LICENSE`, `LICENSE-MIT`,
  `LICENSE-APACHE`, `THIRD_PARTY_NOTICES.md`, calculator license texts including
  `crates/vosu-pp/THIRD_PARTY_LICENSES.txt` and both local fork licenses, and the
  historical oracle license referenced by the notices. License paths retain their
  repository layout. `Cargo.lock`, `assets/SHA256SUMS`, and the provenance audit
  accompany them; the manifest describes repository inputs, not archive members.
  The historical oracle executable is not shipped. This is the retained repository
  attribution bundle, not a newly generated license audit of every registry dependency.
- **Smoke:** `scripts/version-build.py package` checks the exact ZIP member set
  and CRCs and extracts it into a fresh `version-smoke/<platform>` directory,
  restoring Linux executable permissions. Nonempty destinations are rejected.
  The existing smoke harness launches that extracted binary with `--update=false`
  and isolated state; on Windows its configuration is beside the extracted binary.
  Upload happens only after the platform's smoke succeeds. Keep development
  binaries outside existing installations and use `--update=false` manually too.

The tagged/updater ZIP remains exactly executable plus root `LICENSE`; the
generator bundle is embedded inside the executable rather than added as an
archive member. The bundle carries its own `LICENSE`, `LICENSE-MIT`,
`LICENSE-APACHE`, `THIRD_PARTY_NOTICES.md`, and manifest. `scripts/package-release.py`
and the tag workflow retain the exact two-entry archive contract.
Windows development binaries have no Authenticode guarantee. Hosted Linux GNU
builds are not portable-musl artifacts: system glibc/libelf/zlib compatibility
still applies. Artifact smoke is not live osu! parity or privileged process-backend
verification on either platform.

Small local gate probes from the repository root (no compilation):

```sh
python scripts/version-build.py detect --event workflow_dispatch
python scripts/version-build.py detect --event push --before "$(git rev-parse HEAD)"
python scripts/version-build.py detect --event push --before 0000000000000000000000000000000000000000
# Supply the actual pre-push SHA to exercise a multi-commit version change:
python scripts/version-build.py detect --event push --before <PRE_PUSH_SHA>
```

Expected results: dispatch `build=true`; same commit `build=false`; zero base
nonzero exit/no builds; pre-push comparison true only for different parsed
versions. A local base object avoids any network fetch.

For dependency-only, multi-commit, and reverted-version push cases without touching
the working checkout, this disposable fixture needs only Python 3.11+ and Git:

```sh
python - <<'PY'
import os
from pathlib import Path
import subprocess
import sys
import tempfile

script = Path("scripts/version-build.py").resolve()
env = dict(os.environ)
env.pop("GITHUB_OUTPUT", None)
with tempfile.TemporaryDirectory() as directory:
    def git(*args):
        return subprocess.check_output(
            ["git", "-c", "user.name=Version fixture",
             "-c", "user.email=fixture@example.invalid", *args],
            cwd=directory, text=True)
    def commit(version, dependency):
        Path(directory, "Cargo.toml").write_text(
            f'[package]\nname="fixture"\nversion="{version}"\n'
            f'[dependencies]\nexample="{dependency}"\n')
        git("add", "Cargo.toml")
        git("commit", "-qm", "fixture")
        return git("rev-parse", "HEAD").strip()
    def detect(base, expected):
        output = subprocess.check_output(
            [sys.executable, str(script), "detect", "--event", "push",
             "--before", base], cwd=directory, env=env, text=True)
        assert f"build={expected}\n" in output, output
        print(output, end="")
    git("init", "-q")
    base = commit("0.3.0", "1")
    commit("0.3.0", "2")
    detect(base, "false")  # Dependency-only root manifest edit.
    commit("0.4.0", "2")
    commit("0.4.0", "3")
    detect(base, "true")   # Version changed before the tip commit.
    commit("0.3.0", "3")
    detect(base, "false")  # Net version change was reverted.
PY
```

After building the native release binary, reproduce packaging and artifact smoke
on Linux (use a fresh destination; Windows uses `--platform windows` and the
extracted `vosu.exe` path in `VOSU_RELEASE_SMOKE_BINARY`):

```sh
python scripts/version-build.py package --platform linux --sha "$(git rev-parse HEAD)" \
  --destination version-smoke/linux
VOSU_RELEASE_SMOKE_BINARY="$PWD/version-smoke/linux/vosu" \
  cargo test --locked --package vosu-release-smoke --test release_smoke -- --ignored --nocapture
```

## Diagnostics

1. Check logs and the effective platform config root's `vosu.toml` path.
2. Confirm listener binding and authorization before debugging memory access.
3. Confirm process discovery, permissions, client architecture, and offset resolution.
4. Use focused compatibility/native tests for code changes rather than relying on compilation.
5. For precise input issues, dry-run navigation and autoplay before real injection; interpret capture artifacts using count deltas and receive-gap fields, not event-list presence alone.

The source implementation and [runtime/configuration workflow](../workflows/runtime-and-config.md) are authoritative for recovery ordering. Security-sensitive changes require the [testing guide](../testing/verification.md) and relevant native platform evidence.

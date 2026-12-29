# Privacy policy

Effective 2026-12-29. This policy covers the vosu daemon and its built-in dashboard as published from [18-lab-dev/vosu](https://github.com/18-lab-dev/vosu): the portable archives, Linux packages, and builds from this source.

vosu runs on your computer. It has no accounts, telemetry, analytics, advertising, or crash reporting, and the vosu maintainers run no servers that receive data from it. vosu makes the network requests to third-party services listed below, and each of those services sees your IP address. Installed overlays, tools and plugins can make requests of their own, which this policy does not cover.

## What vosu reads on your computer

- **Game state** from the memory of a running osu! client: menus and game mode, the selected beatmap, gameplay statistics and inputs, player and leaderboard names, multiplayer and tournament details, and tournament chat where the client exposes it.
- **Game files** such as beatmaps, backgrounds, audio, and skin files, when a request to the local API asks for them.
- **Running processes**: names, command lines and install paths, to find osu! clients.
- **Installed overlays, tools and plugins**, and their settings.

The requests listed below contain none of this. vosu publishes the data through its local API and passes it to the plugins and tools you install.

## The local API and dashboard

vosu listens on two addresses, both plain HTTP and WebSocket without encryption or a login:

| Address | Default | Serves |
| --- | --- | --- |
| `SERVER_IP`:`SERVER_PORT` | `127.0.0.1:24050` | Game state, game files, overlays, tool pages |
| `DASHBOARD_IP`:`DASHBOARD_PORT` | `127.0.0.1:24051` | The dashboard: settings, installing, approving and removing packages, the diagnostics report |

- With the defaults only programs on this computer can connect. Any of them, including other user accounts on it, can read the game state and open the dashboard.
- Requests that carry the `Origin` or `Referer` of another website are refused unless `ALLOWED_IPS` lists its host. The first address makes an exception for `Origin: null`, which browsers send for local files and for sandboxed frames: a website that uses such a frame can read the game state, the files of your overlays and their settings while vosu runs. So can a website that makes its own name lead to your computer. Neither gets the values of settings with the type password. A key or password that an overlay stores as ordinary text, or in its own files, is not protected this way.
- If you set `SERVER_IP` to a network address and add devices to `ALLOWED_IPS`, those devices can read everything on the first address. The dashboard stays on this computer unless you also change `DASHBOARD_IP`; then the same devices can use it to change settings and install packages. Never expose either address to the internet.
- `ENABLE_DASHBOARD = false` turns the second address off.
- Overlays run their authors' JavaScript. They can read everything on the first address and read and change overlay settings, but cannot use the dashboard. See [Using overlays](docs/overlays/using.md).
- An [API key](docs/v2/api-keys.md) that you create lets its holder change overlay settings or profiles. It is sent unencrypted, so other devices on the network path can read it.
- Plugins, and tools with their own native code, run as programs under your account, with access to your files and the network. See [Security](docs/security.md#native-plugin-execution).

## Network requests vosu makes

| Purpose | When | Destination | User-Agent |
| --- | --- | --- | --- |
| Update check | At every start of a copy that can write to its own folder, whether or not `ENABLE_AUTOUPDATE` is on, and when you click **Check for updates** | `api.github.com`: the latest `18-lab-dev/vosu` release for a stable build, the ten newest releases for an alpha or other pre-release | `vosu/<version>` |
| Update download | At startup if `ENABLE_AUTOUPDATE` is on, or when you install an update from the dashboard | GitHub's release download hosts | `vosu/<version>` |
| Community overlay catalog | When you open **Overlays** or **Available**, and when you search on **Available** | `https://tosu.app/api.json`, operated by the tosu project | `vosu/<version> (+https://github.com/18-lab-dev/vosu)` |
| Community overlay download | When you install or update one of these overlays | The link in that catalog. As of 2026-12-29 every link starts at `osuck.link` and redirects to `files.osuck.link`. | The same |
| Package catalogs | The first time you open **Available**, **Tools** or **Plugins** after a start, and when you refresh the catalogs | Every enabled source under **Settings**. The defaults are `18-lab-dev/vosu-tools`, `18-lab-dev/vosulay` and `18-lab-dev/vosu-overlays`: `api.github.com` and GitHub's release download hosts. For a source on an unknown host, vosu also asks that host which software it runs. | `vosu` |
| Package download | When you confirm an install or update of a tool, plugin or overlay, including the packages it requires | The HTTPS link in the source's catalog | `vosu-catalog` |
| Package pictures | When the dashboard shows a package from a source | The HTTPS picture link in the source's catalog | `vosu-catalog-art` |

Every request is an HTTP GET. It contains no game data, settings or list of installed packages; vosu compares versions on your computer. The address itself shows what you download. If you save a token or a password for a source, vosu sends it to that source's host with the catalog request, not with package or picture downloads.

Copies that cannot write to their own folder, such as Linux packages, never check for updates. Debug builds check only when you click the button.

Host names are resolved through your system's DNS resolver. Requests connect directly and ignore system proxy settings. They must use HTTPS and may not lead to loopback, private or reserved addresses. You can lift the address rule for the catalog of a single source with its private network setting.

osu!lazer memory layouts are measured on your computer. Nothing is downloaded for that.

## Requests your browser makes from the dashboard

- **Preview images of community overlays** on the **Available** page load directly from the links in the catalog, which as of 2026-12-29 are all on `raw.githubusercontent.com` (GitHub). Your browser sends its normal request headers, including your IP address and User-Agent. The dashboard asks it not to send a `Referer`, and previews load as they scroll into view.
- **Links** open only when you click them.
- **Installed overlays and tool pages** are web pages by their authors, who decide whether they load fonts, scripts or images from the internet or send data elsewhere. The **Overlays** page shows live previews, so it runs the overlays it lists. vosu does not review community overlays.

## Data stored on your computer

[Configuration](docs/configuration.md#files) lists the platform paths. Pre-releases use a separate `prerelease/` folder in each.

In the configuration folder:

- `vosu.toml`, plugin and tool settings under `plugins/` and `tools/`, and overlay settings, names and profiles. Settings that a tool or plugin marks as a password are stored as plain text.
- `api-keys.toml`: the names, permissions and SHA-256 hashes of your API keys, not the keys.
- `catalog-source-settings.json`: your sources and which of them you trust. `catalog-credentials.toml`: tokens and passwords for sources, as plain text.
- `plugins/approvals.json`: the native code you approved while developing plugins.
- After an update from 1.x, `migration-v2-journal.json`: what was converted.
- After switching from tosu on Linux: copies of tosu's settings, here, and of its overlays, in the data folder. `tosu-import.json` records that they were copied.

In the data folder:

- Overlays (or in the folder set as `static_folder_path`), tools and plugins, the record of installed packages with your approvals under `catalog/`, and the data that tools and plugins save. **Uninstall** keeps saved data unless you choose to remove it.
- `plugins/vosu.osu/`: measured osu!lazer memory layouts and the helper program that measures them.
- `resource-secret`: a random key that vosu uses to make links to game files.
- `logs/`: log files. They can contain file paths, and with them your account name. The oldest are removed once the folder exceeds 100 MiB.

Elsewhere:

- The cache folder holds downloads in progress and what tools cache.
- `broker.json`, in the runtime folder on Linux (`$XDG_RUNTIME_DIR/vosu/`, or the configuration folder without one) and in `%LOCALAPPDATA%\vosu` on Windows: a token, new at every start, with which programs under your account can change overlay settings and run tool actions. On Linux, `control.sock` beside it lets `vosu --setup` reach the running vosu.
- Beside the executable, while an update is checked or installed: `.vosu-update.json` and the files of that update.
- With **Start at login**: a systemd user unit on Linux, or a `Run` entry in your Windows registry.
- In your browser, for the dashboard's address: the theme, pinned overlays, the sorting and view of each page, and the notices you dismissed.

**Diagnostics report** on the dashboard builds an HTML file and hands it to your browser as a download. It contains the operating system, processor and graphics cards, the settings in `vosu.toml`, running osu! clients, the list of installed overlays, and the ten newest logs. vosu does not upload it. Read it before you share it.

## Third-party services

- **GitHub** hosts vosu releases, the default package sources and the preview images of community overlays. See the [GitHub General Privacy Statement](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement).
- **tosu.app** is the tosu project's catalog service. vosu does not operate or control it. Its handling of requests is governed by the tosu project.
- **osuck.link** and **files.osuck.link** are operated by cyperdark, a tosu contributor, and serve the overlay archives that the tosu catalog currently links to. vosu does not operate or control them.
- If a catalog lists other download or image hosts, or you add a source, those hosts receive the requests described above.

## Limiting network use

- `ENABLE_AUTOUPDATE = false` or `--update=false` stops vosu from installing updates, not from checking at startup. To prevent the check as well, block `api.github.com` for vosu in your firewall, or install vosu where your account cannot write.
- The catalogs are requested only by the dashboard pages listed above. With `ENABLE_DASHBOARD = false`, vosu requests none.
- Turn off sources you do not use under **Settings**.

## Changes and contact

Changes to this policy are recorded in this file's history in the repository. For questions, open an issue at <https://github.com/18-lab-dev/vosu/issues>.

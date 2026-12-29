# Configuration

Most settings are on the dashboard's **Settings** and **Plugins** pages. This page lists the files behind them, the settings that need explaining, and the command line.

## Files

Linux follows the XDG directories:

| Root | Path |
| --- | --- |
| Configuration | `${XDG_CONFIG_HOME:-$HOME/.config}/vosu/` |
| Data | `${XDG_DATA_HOME:-$HOME/.local/share}/vosu/` |
| Cache | `${XDG_CACHE_HOME:-$HOME/.cache}/vosu/` |

Windows uses one of two layouts ([which one](install.md#where-windows-keeps-the-data)):

| Root | Portable | Profile |
| --- | --- | --- |
| Configuration | Folder of `vosu.exe` | `%APPDATA%\vosu` |
| Data | Folder of `vosu.exe` | `%LOCALAPPDATA%\vosu` |
| Cache | `.cache\` beside `vosu.exe` | `%LOCALAPPDATA%\vosu\cache` |

Alphas and other pre-releases add `prerelease/` to each root ([table](migration/2.0.md#try-an-alpha-without-moving-1x-data)).

| What | Path |
| --- | --- |
| Core settings | `<config>/vosu.toml` |
| Plugin settings | `<config>/plugins/settings.json` |
| Overlay setting values | `<config>/settings/<overlay>.settings.values.toml` |
| Overlay nicknames and URL aliases | `<config>/overlay-names.json` |
| API keys | `<config>/api-keys.toml` |
| Overlays | `<data>/static/` |
| Tools | `<data>/tools/<id>/` |
| Logs | `<data>/logs/` |
| osu!lazer memory offsets | `<data>/plugins/vosu.osu/offsets/` |

For what the first start takes over from an older install, see [Migrating from 1.x](migration/2.0.md) and [Coming from tosu](migration/from-tosu.md).

## vosu.toml

A flat TOML file with 13 uppercase keys. vosu watches it and applies changes without a restart, except where noted. Unknown keys and tables survive saves. If the file is malformed at startup, vosu leaves every file alone and stops; if it becomes malformed later, the last good settings stay active.

```toml
DEBUG_LOG = false
ENABLE_AUTOUPDATE = true
ENABLE_DASHBOARD = true
OPEN_DASHBOARD_ON_STARTUP = true
START_AT_LOGIN = false

API_V1_SUBSCRIPTION_DEBOUNCE = 1.0

SERVER_IP = "127.0.0.1"
SERVER_PORT = 24050.0
DASHBOARD_IP = "127.0.0.1"
DASHBOARD_PORT = 24051.0
ALLOWED_IPS = "127.0.0.1,localhost,absolute"
DEV_TOOL_ORIGINS = []

MAX_PACKAGE_MIB = 512
```

| Key | Default | Meaning |
| --- | ---: | --- |
| `ENABLE_AUTOUPDATE` | `true` | Install new releases at startup. [Checking](install.md#updates) happens either way. |
| `ENABLE_DASHBOARD` | `true` | Run the [dashboard](#run-without-the-dashboard). Read at startup only. |
| `OPEN_DASHBOARD_ON_STARTUP` | `true` | Open the dashboard in the browser after startup. |
| `START_AT_LOGIN` | `false` | [Start vosu at login](#tray-second-start-and-start-at-login). |
| `DEBUG_LOG` | `false` | Add debug messages to the log and console. |
| `API_V1_SUBSCRIPTION_DEBOUNCE` | `1` | Minimum time between API v1 subscription updates, `1`–`60000` ms; fractions allowed. |
| `SERVER_IP`, `SERVER_PORT` | `127.0.0.1`, `24050` | Address for overlays and game data. |
| `DASHBOARD_IP`, `DASHBOARD_PORT` | `127.0.0.1`, `24051` | Address of the dashboard. |
| `ALLOWED_IPS` | `127.0.0.1,localhost,absolute` | Who may [connect](#network-access). |
| `DEV_TOOL_ORIGINS` | `[]` | Exact HTTP(S) origins of [tool development servers](tools/protocol.md#external-development-servers), for example `["http://localhost:5173"]`. Not on the dashboard. Gives no dashboard or catalog access. |
| `MAX_PACKAGE_MIB` | `512` | Largest catalog package, compressed or expanded; integer `1`–`4096`. |

An out-of-range interval in the file is clamped with a warning. The dashboard and its API reject one, and then save nothing from that request.

## Plugin settings

Change these on the **Plugins** page.

| Plugin | Setting | Default | Meaning |
| --- | --- | ---: | --- |
| `vosu.osu` | `CALCULATE_PP` | `true` | Calculate live pp |
| `vosu.osu` | `POLL_RATE` | `150` | Regular state interval, `100`–`60000` ms |
| `vosu.osu` | `PRECISE_DATA_POLL_RATE` | `10` | Precise state interval, `1`–`60000` ms |
| `vosu.osu` | `SHOW_MP_COMMANDS` | `false` | Include multiplayer commands where supported |
| `vosu.osu` | `READ_MANIA_SCROLL_SPEED` | `true` | Read the mania scroll speed |
| `vosu.overlayhost` | `static_folder_path` | empty | Overlay folder. Empty means `<data>/static`; a relative path starts at the launch directory. |

The 1.x keys `ENABLE_KEY_OVERLAY`, `ENABLE_MANIA_KEY_HIT_ERRORS`, `ENABLE_HIT_OFFSETS` and `V2_SUBSCRIPTION_DEBOUNCE` are ignored. API v1 collects that data when a client subscribes to it.

## Network access

By default only programs on this computer can connect. The connection is unencrypted and has no login, so keep it that way unless you need remote access and have protected it.

A request must come from an allowed address and, if it carries an `Origin` or `Referer`, from an allowed host. `ALLOWED_IPS` holds both, separated by commas:

- IP addresses and CIDR ranges, for example `100.64.0.0/10` (Tailscale) or `fd00::/8`. Wildcards such as `192.168.1.*` still work, but `100.*.*.*` covers public addresses too.
- Host names: the names under which vosu's own pages may be opened, which match the `Host`, `Origin` or `Referer`. They never let in a remote address. `absolute` is the name OBS gives to pages opened from a local file, not a wildcard.

To open overlays by a LAN name such as `http://stream-pc.lan:24050/…`, add `stream-pc.lan` to `ALLOWED_IPS`, besides the addresses of the devices. IP addresses, `localhost` and the name in `SERVER_IP` always work. Under any other name overlays do not load properly: the page opens, but vosu refuses its sockets and most of its requests and keeps passwords from it, because a website can make its own name lead to your computer. The log then names the unknown name once.

Loopback addresses are always allowed. Sharing overlays on a LAN does not share the dashboard, which has its own address.

When you change an address, a port or `ALLOWED_IPS` on the dashboard, choose **Apply network settings** and then **Keep network settings** at the new address within 30 seconds. Otherwise vosu goes back to the old settings, even if the browser is closed. Changes made in the file take effect without that step.

## Tray, second start and Start at login

vosu runs in the background with a tray icon: **Open dashboard**, **Show logs** and **Quit**. Without a tray host it runs without an icon. Starting vosu again opens the dashboard of the running instance and exits. If another program has the port, vosu reports the error.

**Settings → General → Start at login** takes effect at the next sign-in. On Linux it writes the systemd user unit `${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/vosu.service`; on Windows, a `Run` entry for the current user. vosu does not overwrite a unit it did not write, and turning the setting off removes the Windows entry only if it points at this copy.

## Run without the dashboard

Set `ENABLE_DASHBOARD = false`, or start vosu with `VOSU_DASHBOARD=off`. Any other value of the variable, even an empty one, stops startup with an error. Then:

- there is no dashboard listener, no browser at startup, and the tray has only **Show logs** and **Quit**;
- a second start fails because the port is in use;
- on the overlay address, `/api/dashboard` and the redirects from `/`, `/settings`, `/available`, `/tools` and `/plugins` return 404.

Overlays, tools and all APIs keep working. Restart vosu after changing the setting; the dashboard cannot turn itself off.

## Command line

```text
vosu                     start vosu
vosu --help              print usage (-h)
vosu --version           print the version (-V)
vosu --setup             grant memory access on Linux (-s)
vosu logs [-n N] [--follow]
                         print the last N log lines (default 50), or follow them
vosu x …                 run a plugin action, also available as vosux
```

`--help`, `--version` and `--setup` must be the only argument. When starting vosu you can add `--update=true|false`, `--no-update`, `--onedrive`, `--tool <directory>` and `--plugin <directory>`. The last two load [packages in development](tools/using.md#packages-in-development) and can be repeated. [`vosu x`](tools/using.md#command-line) runs plugin actions.

Started from a terminal, vosu keeps printing there and Ctrl-C stops it. Older Windows versions than Windows 11 24H2 may flash a console window when you start it from the desktop.

## Logs and reports

`vosu logs` and **Show logs** read the log files directly, so they also work after a crash. On Linux, **Show logs** opens `xdg-terminal-exec`, `$TERMINAL` or another installed terminal; without one it opens the file. If logging falls behind, the newest messages are dropped.

Useful lines: `Initial process discovery completed: N osu! process candidate(s)` after startup, and `Found osu! process PID N (CLIENT); probing memory` when a candidate appears, which does not yet mean that vosu can read it. If a bundled plugin such as `vosu.osu` cannot load, vosu stops with `Plugin startup failed: …`.

The dashboard's **Diagnostics report** collects hardware names, settings, the overlay list and the ten newest log files, up to 1 MiB and 10,000 lines each and 8 MiB and 100,000 lines together. The report marks what it left out. vosu never uploads it.

## osu!lazer offsets

Every osu!lazer version has its own memory layout. For each running client, vosu uses a saved offsets file for that version, then the one built into vosu, then measures the version locally with a bundled helper on the game's own .NET runtime. Nothing is downloaded and the game files are not changed. A failed run keeps the existing file. Debug builds without the helper report a missing bundle.

The files are `<version>.json` in `<data>/plugins/vosu.osu/offsets/`; the helper is unpacked next to them in `offset-generator/`. Offsets that 1.x saved in the cache folder are not used.

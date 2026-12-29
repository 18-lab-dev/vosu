# HTTP and WebSocket routes

These are the routes beside [API v1](api-v1.md): the tosu-compatible feeds, game files, overlay settings and dashboard management. Use API v1 for new overlays and tools; it is the only one with selected-field subscriptions and osu!lazer skin files.

The overlay listener is `http://127.0.0.1:24050` and the dashboard `http://127.0.0.1:24051` by default ([settings](../configuration.md#vosutoml)). `GET /api/dashboard` on the overlay listener returns the current dashboard address as `{"origin":"http://127.0.0.1:24051"}`.

Methods and paths are exact; anything else is `404`. Routes that vosu 2.0 removed are in the [removed-route table](migration-from-1x.md#overlays-that-used-removed-apis).

## Access

Every request needs an allowed address and, if it sends one, an allowed `Origin` or `Referer` ([rules](../configuration.md#network-access)). Otherwise the answer is `403`. Reading JSON, files, overlay settings and state feeds needs nothing else, also without an `Origin` or with an opaque one.

vosu cannot tell two kinds of requests from those of any website:

- `Origin: null`, which overlays opened from a file send, and
- a `Host` that is neither an IP address nor `localhost` nor listed in `SERVER_IP` or [`ALLOWED_IPS`](../configuration.md#network-access). The same goes for a repeated or malformed `Host`, and for such a name in an absolute request target. Forwarded headers are ignored. A request without `Host` is not affected.

The second kind is refused with `403` if it also sends that name as its `Origin` or `Referer`, as pages opened under it do. Otherwise both read the same as others, except:

- `password` settings are `""`, as before the user enters one. This applies to `GET /api/counters/settings/…` and to every message on a command socket, in every profile.
- Saved values that the overlay's schema does not declare are left out, and so is text in a schema that vosu only guessed from an old `settings.toml`.
- If the settings or the list of profiles cannot be read, the error is always `settings are not available`.
- `settings.schema.toml`, `settings.json`, `settings.toml` and `settings.values.json` in overlay folders are `404`, under every spelling of their address.

A command socket opened with an [API key](api-keys.md) or the [native broker token](native-brokers.md) gets everything, whatever its `Origin` or `Host`.

Dashboard management (every `POST` below unless noted, and `GET /api/keys`) works only on the dashboard listener and needs both:

- the exact dashboard origin in `Origin`, or in `Referer` when `Origin` is absent. A missing, `null`, malformed or repeated value is refused, and forwarded headers are ignored.
- the `X-Vosu-CSRF` token, which is new on every start and only present in dashboard pages.

A refused change is `403`. The origin is compared with the request's `Host`, so `localhost` and `127.0.0.1` both work but cannot be mixed. Dashboard pages cannot be framed ([ADR 0016](../decisions/0016-separate-dashboard-origin.md)).

Three things may be changed without the dashboard: overlay setting values and profiles, with an [API key](api-keys.md) or the [native broker token](native-brokers.md), and an overlay's own settings through [`/websocket/commands`](#websocket-commands).

## Limits

| What | Limit |
| --- | --- |
| `POST` body | 1 MiB (`413`) |
| `Origin`, `Referer` | 1 KiB, 8 KiB (`431`, for allowed addresses) |
| JSON nesting | 128 levels |
| WebSocket frame or message | 1 MiB |
| WebSocket filter | 256 nodes, 8 levels |

## State

| Snapshot | WebSocket | Payload |
| --- | --- | --- |
| `GET /json` | `/ws` | gosuMemory |
| `GET /json/sc` | `/tokens` | streamCompanion |
| `GET /json/v2` | `/websocket/v2` | tosu v2 |
| `GET /json/v2/precise` | `/websocket/v2/precise` | tosu v2 precise |

They describe the focused game. Without one, the HTTP routes return `500 {"error":"osu is not ready/running"}`. The [upstream wiki](https://github.com/tosuapp/tosu/wiki) documents the payloads and filters; [API field differences](field-differences.md) lists every value that differs.

`beatmap.stats.hitWindow` in v2 holds the largest timing error in milliseconds for `miss`, `meh`, `ok`, `good`, `great` and `perfect`, after the clock rate. Judgements the mode does not have are left out, and the object is empty until the map is parsed. Catch reports six zeros and no `stars.hitWindow`.

A slow client gets the latest state instead of a backlog.

## WebSocket commands

`/websocket/commands?l=<overlay>` carries `getSettings`, `saveSettings`, `updateSettings` and `applyFilters`. Everything except `saveSettings` is open to read. `saveSettings` needs a page served by vosu (checked when the socket opens), an API key or the broker token; otherwise the socket closes with `1008` and nothing is saved.

At most 16 control messages wait per client. A client that does not read them is disconnected.

## pp calculation

`GET /api/calculate/pp` calculates pp for the current map. All parameters are optional:

| Parameter | Value |
| --- | --- |
| `path` | Another `.osu` file. A relative path starts in the songs folder (osu!lazer: the files store); an absolute one must be inside a folder of the focused game. |
| `mode` | `0` osu!, `1` taiko, `2` catch, `3` mania |
| `mods` | Bitmask, acronyms such as `HDDT`, or a JSON mod object or array of at most 8 KiB |
| `lazer` | `false` for stable scoring; default `true` |
| `ar`, `cs`, `hp`, `od`, `clockRate` | Map settings; `clockRate` is `0.01`–`100` |
| `acc`, `combo`, `passedObjects` | Accuracy, combo, number of objects played |
| `n300`, `n100`, `n50`, `nGeki`, `nKatu`, `nMisses` | Hit counts |
| `sliderEndHits`, `smallTickHits`, `largeTickHits` | osu!lazer slider hits |
| `hitresultPriority` | How missing hit counts are filled in |

Invalid values return `400 {"error": "…"}`. A map file may be at most 64 MiB. Live pp also needs at most 250,000 objects that start within ±10,000,000 ms, and a graph has at most 1,000,000 points; with too much audio padding it is empty.

## Game files

| Route | Content |
| --- | --- |
| `GET /backgroundImage` | Background of the current map |
| `GET`, `HEAD /files/beatmap/background`, `/files/beatmap/audio`, `/files/beatmap/file` | Files of the current map |
| `GET`, `HEAD /files/beatmap/{path}` | Any file in the current map's folder |
| `GET /Songs/{path}` | Songs folder |
| `GET`, `HEAD /files/skin/{path}` | Current osu!stable skin; case-insensitive if there is no exact match |

`/files/skin/` itself and osu!lazer skin files return `404`. osu!lazer has no skin folder; use the `vosu.skin.tree` reference from [API v1](api-v1.md#resources-and-trees).

- Files outside the game's folders are never served, also not through symlinks.
- Every response carries `Content-Security-Policy: sandbox`, so a page or SVG from a map or skin runs no script when it is opened directly. Embedding is unaffected.
- `GET` supports a single byte range; `HEAD` ignores ranges.
- Skin files and `/files/beatmap/*` have a strong `ETag`, `Cache-Control: no-cache` and, where possible, `Last-Modified`. `If-None-Match` wins over `If-Modified-Since`, and a match is a `304`.
- A folder listing shows at most 131,072 entries or 16 MiB of names and says when it is cut off.

## Overlay settings and profiles

[Using overlays](../overlays/using.md#settings-and-profiles) explains profiles and their naming rules. Errors on these routes are HTTP 200 with `{"error":"…"}`.

| Route | Result |
| --- | --- |
| `GET /api/counters/settings/{overlay}` | `{"settings":[…],"values":{…}}` |
| `POST /api/counters/settings/{overlay}` with `[{"uniqueID":"field","value":…}]` | `{"result":"success"}` |
| `GET /api/counters/profiles` | `{"active":"default","profiles":["default"]}`; `active` is the default profile |
| `POST /api/counters/profiles` with an action | The same object after the change |

`?profile=<name>` selects a profile for the settings routes; without it they use the default one. `?update=yes` on the `POST` replaces the shared schema instead of the values and is reserved for the dashboard.

Profile actions:

```json
{"action":"create","name":"stream","copyFrom":"default"}
{"action":"rename","name":"stream","target":"live"}
{"action":"delete","name":"live"}
{"action":"activate","name":"stream"}
{"action":"copyOverlay","name":"overlay-folder","source":"default","target":"stream"}
```

`copyFrom` is optional. `activate` sets the default profile. Deleting the default profile makes `default` the default again.

The dashboard can open one overlay's settings at `/settings?overlay=<name>[&profile=<profile>]`.

### Pinned pages

A page opened with `?vosuProfile=stream` gets `window.COUNTER_PATH = "/@vosu-profile/stream/<overlay>"` and `window.VOSU_PROFILE = "stream"`. Overlays pass `COUNTER_PATH` as `l` and in their command frames, so unmodified tosu overlays use the pinned profile. `COUNTER_PATH` is then not a URL: an overlay that builds file addresses from it must use its page address instead. Without the parameter the page is unchanged.

Saving values refreshes the overlays pinned to that profile and, if it is the default, all unpinned ones. Changing the default refreshes the unpinned ones. An open page pinned to a renamed or deleted profile has to be reloaded ([ADR 0014](../decisions/0014-overlay-settings-profiles.md)).

## Dashboard management

Pages: `GET /`, `/available`, `/tools`, `/plugins`, `/settings`. On the overlay listener these redirect to the dashboard with path and query kept. `GET /favicon.ico` carries `X-Vosu-Identity: vosu`.

| Route | Result |
| --- | --- |
| `POST /api/settingsSave` | Saves `vosu.toml` keys; `{"status":"updated"}`. See below. |
| `GET`, `POST /api/plugins/<id>/settings` | [Plugin settings](../configuration.md#plugin-settings) |
| `POST /api/runUpdates` | `status` is `updated`, `latest`, `noFiles` or `majorAvailable`; errors are HTTP 200 `{"error"}` |
| `POST /api/setup/capabilities` | Linux: runs `vosu --setup`; `{"status","message","report"}` or `{"error"}`. `status` is `restarting`, `already_effective`, `not_granted`, `blocked` or `shutting_down`. |
| `POST /api/generateReport` | The [diagnostics report](../configuration.md#logs-and-reports) as HTML, with all data escaped |
| `GET /api/counters/search/{query}[?source=installed\|available]` | Overlay cards as HTML. Every word must match the name, author or compatible clients. An unknown `source` is `400`; a failed lookup is `502` with an escaped `Error:` body. |
| `GET /api/counters/details/{overlay}` | [Folder size](../quickstart.md#dashboard-connection-and-attachment-indicators) and [plugin dependencies](catalog-v2.md#dashboard-dependencies) |
| `POST /api/counters/download/{url}?name=<overlay>&update=<value>` | Installs from the community catalog; `{"status":"Finished"}`, or `429` while four installs run |
| `POST /api/counters/names/{overlay}` with `{"nickname","alias"}` | Sets or, with `null`, clears the names; `400 {"error"}` if refused |
| `POST /api/counters/open/{overlay}`, `/api/counters/open-root` | Opens the folder |
| `POST /api/counters/delete/{overlay}` | `{"status":"deleted"}` |

Overlay names in these paths are a single folder name. Tool routes are in the [tool protocol](../tools/protocol.md#dashboard-listener-core) and catalog routes in [catalog v2](catalog-v2.md#api-placement). For `/api/keys`, see [API keys](api-keys.md#management).

`POST /api/settingsSave` refuses the whole request if a number is out of range: `API_V1_SUBSCRIPTION_DEBOUNCE` 1–60000, `MAX_PACKAGE_MIB` an integer 1–4096, ports integers 1–65535. `ENABLE_DASHBOARD` is refused with `400`. `SERVER_IP`, `SERVER_PORT`, `DASHBOARD_IP`, `DASHBOARD_PORT` and `ALLOWED_IPS` need `"_network_action":"apply"`, followed by a second request with `"_network_action":"confirm"` from the new address within 30 seconds.

`POST /api/runUpdates` never installs a new major version by itself. It answers `{"status":"majorAvailable","version":"…","releaseUrl":"…"}` until the body is `{"consent":true}`. If a package manager owns the installation, the answer is `{"error":"vosu is managed by your package manager; update it there"}`.

# API keys

An API key lets a program you trust change overlay settings or profiles without the dashboard, also from another computer. Create one under **Settings → API keys** and copy it at once; vosu shows it only once. You can rename or revoke a key later. To change its permissions, revoke it and create a new one.

| Scope | Allows |
| --- | --- |
| `settings:write` | `saveSettings` on `/websocket/commands` and `POST /api/counters/settings/<overlay>` for values, never `?update=yes` |
| `profiles:manage` | Every `POST /api/counters/profiles` action |

No key allows updates, installing or deleting, reports, vosu's own settings, key management or plugin actions.

## Use a key

Send it as a bearer token:

```sh
curl -H "Authorization: Bearer $VOSU_API_KEY" -H 'Content-Type: application/json' \
  --data '[{"uniqueID":"title","value":"My overlay"}]' \
  http://127.0.0.1:24050/api/counters/settings/my-overlay
```

Native WebSocket clients set the same header on the `/websocket/commands` upgrade. Browsers cannot, so they offer two subprotocols:

```js
const socket = new WebSocket("ws://127.0.0.1:24050/websocket/commands?l=my-overlay",
  ["vosu.key", "vosu.key." + key]);
// socket.protocol is "vosu.key"; vosu never sends the key back.
```

A key looks like `vosu_k_` followed by 64 lowercase hex characters. It is never read from the URL, and browser pages on another origin cannot send it over HTTP because CORS does not allow `Authorization`. An invalid or revoked key, or one without the scope, gets `401` (with a JSON body for `POST`).

The address of the caller must still be in [`ALLOWED_IPS`](../configuration.md#network-access). Keys survive restarts. Revoking one closes its open command sockets with `1008` and stops requests that are still uploading.

## Keep keys safe

Treat a key like a password. HTTP and WebSocket connections are not encrypted, so anyone on the network can read it: use loopback, or a TLS reverse proxy you trust. Do not put keys in URLs, logs, public pages or overlays you do not trust.

vosu stores keys in `<config>/api-keys.toml` as SHA-256 hashes, with the name, scopes, a short prefix, and the creation and last-use times. Last use is written at most once a minute per key. On Linux the file has mode 0600, and vosu warns if other users can read it or own it, but keeps the keys working. On Windows it inherits the folder's permissions. If the file is malformed or unreadable, vosu warns, disables all keys and leaves the file alone until you change a key on the dashboard, which replaces it.

## Management

These routes work only [from the dashboard](http-api.md#access).

| Request | Result |
| --- | --- |
| `GET /api/keys` | `{"keys":[…]}` without keys or hashes |
| `POST /api/keys` `{"action":"create","name","scopes"}` | `{"key","entry"}`, once |
| `POST /api/keys` `{"action":"rename","id","name"}` | Renames the key |
| `POST /api/keys` `{"action":"revoke","id"}` | Revokes the key |

A name has 1–64 printable characters and no Unicode bidirectional controls. There can be 64 keys. The reasons behind this design are in [ADR 0015](../decisions/0015-user-managed-api-keys.md).

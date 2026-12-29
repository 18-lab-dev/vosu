# Native overlay brokers

A native program on the same computer, such as vosulay, can save overlay settings without an API key by using a token that vosu writes to a private file on every start:

```json
{"version":1,"origin":"http://127.0.0.1:24050","token":"<64 lowercase hex characters>"}
```

| System | File |
| --- | --- |
| Linux | `$XDG_RUNTIME_DIR/vosu/broker.json`, or `${XDG_CONFIG_HOME:-$HOME/.config}/vosu/broker.json` if `XDG_RUNTIME_DIR` is unset or empty. The path must be absolute. |
| Windows | `%LOCALAPPDATA%\vosu\broker.json` |

Pre-releases use a `prerelease` folder below `vosu`. `origin` is an address you can connect to: `0.0.0.0` becomes `127.0.0.1` and `::` becomes `[::1]`. vosu replaces the file atomically at every start and whenever its address changes. It does not delete it on exit; the old token just stops working.

## Use the token

Send `Authorization: Bearer <token>` to that origin (`localhost` and `127.0.0.1` are equivalent). It allows:

- `/websocket/commands`, including `saveSettings`;
- `POST /api/counters/settings/<overlay>[?profile=<name>]` for values, never `?update=yes`;
- `POST /api/counters/profiles`;
- API v1 [actions and jobs](api-v1.md#authorization) for actions marked `cli = true`.

It works only from loopback addresses. A wrong, old or insufficient token gets `401`, even if the request would have been allowed without one. Authorization schemes other than Bearer, such as Basic from a reverse proxy, are ignored.

The token changes with every start, so do not cache it. On `401`, read the file again and retry once. If that fails too, connect without the token; reading still works.

If vosu cannot write the file, it logs a warning and runs with broker access off.

## Keep it private

- Never log the token or give it to page JavaScript.
- A broker acts for the pages it hosts. Before it forwards a request with this token, it must check the request itself, using the `Origin` and `Host` of its own frames and a session secret.
- Every program that runs as the same user and can read the file has this access. The file does not protect against such programs.
- On Linux the directory has mode 0700 and the file 0600. On Windows the file inherits its folder's permissions, and vosu does not change them: make sure `%LOCALAPPDATA%\vosu` and its parents are not readable by other users.

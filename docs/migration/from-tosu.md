# Coming from tosu

vosu serves the same overlay address (`http://127.0.0.1:24050`), routes and payloads as [tosu](https://github.com/tosuapp/tosu), so overlays and OBS scenes keep working. Quit tosu before you start vosu, because both use port 24050. Where values differ, see [API field differences](../v2/field-differences.md).

## What vosu takes over

On Linux, the first start of a stable release moves everything in the `tosu` folders under the XDG configuration, data and cache directories into the `vosu` folders. If a file exists in both, vosu keeps its own and deletes the tosu one. Copy the folders first if you want to go back to tosu.

On Windows, vosu does not look for a tosu folder. Use the vosu ZIP and copy `tosu.env`, `settings` and `static` from the tosu folder next to `vosu.exe` before the first start.

Settings from `tosu.env` become `vosu.toml` and plugin settings. If several files exist, `vosu.toml` wins over `vosu.env`, which wins over `tosu.env`. The `.env` files are deleted once `vosu.toml` is written; if one of the files is malformed, nothing is changed. [Overlay settings](../overlays/using.md#settings-files) are converted when an overlay is first used.

Alphas move nothing and leave `.env` files in place. Copy your overlays into the alpha's own [`static` folder](2.0.md#try-an-alpha-without-moving-1x-data).

## What is different

- The dashboard is at <http://127.0.0.1:24051>. Opening the old address still redirects there.
- vosu has no built-in in-game overlay, and `/api/ingame` returns 404. Use [vosulay](../tools/using.md#in-game-overlays).
- Overlays can save their settings only from a page that vosu serves. A page opened from a file can read settings but needs an [API key](../v2/api-keys.md) to change them.
- The tosu overlay catalog is on the **Available** page, below the 18-LAB overlays.

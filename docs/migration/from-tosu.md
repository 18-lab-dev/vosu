# Coming from tosu

vosu serves the same overlay address (`http://127.0.0.1:24050`), routes and payloads as [tosu](https://github.com/tosuapp/tosu), so overlays and OBS scenes keep working. Quit tosu before you start vosu, because both use port 24050. Where values differ, see [API field differences](../v2/field-differences.md).

## What vosu takes over

On Linux, the first start of a stable release copies `tosu.env`, the overlay settings and the overlays from tosu's folders into vosu's. It never changes, moves or deletes anything in tosu's folders, so you can go back to tosu at any time. From then on the two are separate: what you change in one does not reach the other.

- The copy runs once, and only if vosu has no settings or overlays yet. Nothing you delete in vosu comes back.
- If the copy fails, for example because the disk is full, vosu starts without the missing part and tries again at the next start. The log and the dashboard say what failed. To stop it from trying, delete `tosu-import.json` in vosu's configuration folder.
- If `STATIC_FOLDER_PATH` names a folder outside tosu's own, nothing is copied and vosu uses that folder too. Both programs then share it: an overlay you install, change or delete there changes for both. To separate them, copy the folder and enter the copy as **Overlay folder** in the settings of `vosu.overlayhost` on the **Plugins** page.
- Links in the overlay folder stay links, for example to an overlay you are working on. Links to other tosu folders are left out, and so are tosu's logs and cache.

On Windows, vosu does not look for a tosu folder. Use the vosu ZIP and copy `tosu.env`, `settings` and `static` from the tosu folder next to `vosu.exe` before the first start. Do not put `vosu.exe` into tosu's own folder: vosu would use and convert the files there.

Settings from `tosu.env` become `vosu.toml` and plugin settings. If several files exist, `vosu.toml` wins over `vosu.env`, which wins over `tosu.env`. The `.env` files in vosu's own folder are deleted once `vosu.toml` is written. If vosu cannot read a copied `tosu.env`, it starts with default settings and says so; any other malformed file stops the start without changes. [Overlay settings](../overlays/using.md#settings-files) are converted when an overlay is first used.

Alphas copy nothing and leave `.env` files in place. Copy your overlays into the alpha's own [`static` folder](2.0.md#try-an-alpha-without-moving-1x-data).

## What is different

- The dashboard is at <http://127.0.0.1:24051>. Opening the old address still redirects there.
- vosu has no built-in in-game overlay, and `/api/ingame` returns 404. Use [vosulay](../tools/using.md#in-game-overlays).
- Overlays can save their settings only from a page that vosu serves. A page opened from a file can read settings but needs an [API key](../v2/api-keys.md) to change them.
- The tosu overlay catalog is on the **Available** page, below the 18-LAB overlays.

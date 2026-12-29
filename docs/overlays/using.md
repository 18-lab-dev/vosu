# Using overlays

An overlay is a folder with an `index.html` that vosu serves at `http://127.0.0.1:24050/<folder>/`. To write one, see [Overlay authoring](authoring.md).

## Add an overlay

- Install one from the **Available** page. It lists overlays from your [catalog sources](../tools/using.md#catalog-sources) first and the community catalog below.
- Choose **Import .zip** on **Overlays**, or drop the archive on the page. Package ZIPs and GitHub source ZIPs with one enclosing folder work. A ZIP with only an `index.html` takes its name from the file. You can replace a local copy after confirming, but not one that a catalog manages.
- Put the folder into the overlay directory, `<data>/static/` unless [changed](../configuration.md#plugin-settings).

The community catalog comes from the tosu project (`https://tosu.app/api.json`). Its overlays belong to their authors, who set the license of each one; vosu does not review, mirror or redistribute them. vosu is not affiliated with the tosu project. Report catalog or download outages [there](https://github.com/tosuapp/tosu/issues). The [privacy policy](../../PRIVACY.md) lists the requests this page makes.

Downloads must use HTTPS and may not redirect to HTTP or to loopback, private or reserved addresses. vosu checks the archive's paths, symlinks, entry count and expanded size before it replaces anything, and rejects ZIP files with data after the archive or a mismatched directory. If the download host caused a failure, the message names it. Some hosts answer rate limits with a text page instead of a ZIP.

## Use it in OBS

Each card on **Overlays** shows the overlay's address. Click it to copy it, and paste it into a browser source. **Copy resolution** in the **⋯** menu gives the size to enter. Shift-click opens the address in a browser.

**Nickname and URL…** in the same menu sets a name for the dashboard and a short address. With the alias `acc`, `http://127.0.0.1:24050/acc/` redirects (`302`) to the overlay's folder and keeps the rest of the path and the query. An alias is 1–48 lowercase letters, digits, `-` or `_`, starting with a letter or digit. It cannot be a path vosu uses, an existing folder or another alias. A folder created later with that name wins. The names are dropped when the overlay is deleted or its folder is renamed outside vosu.

Pinned cards stay on top. The browser stores pins per address, so `localhost` and `127.0.0.1` have separate ones.

## Settings and profiles

**Settings** on a card edits the overlay's own settings, for example colors. A profile is a second set of values for all overlays, such as one per stream setup. You can create, copy, rename and delete profiles in the settings dialog. **Set as default** picks the profile that overlays use. The built-in profile is called `default`; it cannot be renamed or deleted.

To pin one browser source to a profile, add `?vosuProfile=<name>` to its address. An unknown name uses the default profile. After renaming or deleting a profile, reload sources that are pinned to it.

Names contain ASCII letters, digits, `_` and `-`, are 1–48 characters long, and must differ by more than case. There can be 32 profiles. An overlay without saved values in a profile uses its own defaults. Programs can manage profiles through the [HTTP API](../v2/http-api.md#overlay-settings-and-profiles).

## Overlay folders

vosu searches the overlay directory recursively, skips `node_modules`, and skips a folder that contains `ignore.txt`. It reads at most 4096 metadata and index files.

A package describes itself in [`manifest.toml`](authoring.md#declare-a-static-package). Without one, vosu reads `Name`, `Author`, `AuthorLinks` (comma-separated), `Version` and `Resolution` (`WxH`) from `metadata.txt`, a regular file of at most 64 KiB.

A symlink directly in the overlay directory may point to a folder elsewhere. vosu serves files from that folder only, and does not follow symlinked folders inside it. **Open folder** opens the target; **Delete** removes the link and leaves the target alone.

### Settings files

| File | Content |
| --- | --- |
| `<overlay>/settings.schema.toml` | The list of settings. Shared by all profiles. |
| `<config>/settings/<overlay>.settings.values.toml` | Values of the `default` profile |
| `<config>/settings/profiles/<profile>/<overlay>.settings.values.toml` | Values of another profile |
| `<config>/settings/profiles.json` | Profile names and the default |

A setting has the type `text`, `color`, `number`, `checkbox`, `button`, `options`, `commands`, `textarea`, `password` or `header`.

If `settings.schema.toml` is missing, vosu creates it from the first of these that exists: the overlay's `settings.json`, its `settings.toml`, then `<config>/settings/<overlay>.settings.toml` or `.settings.json` from older versions. It never changes those files. In a `settings.toml` with plain values, strings become `text`, numbers `number` and booleans `checkbox`; the key is the setting's ID and title. Arrays, nested tables and dates are rejected. If both `settings.json` and `settings.toml` exist, the first defines the settings and the second may supply values.

Settings files may not be symlinks.

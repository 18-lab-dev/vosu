# Tool catalog and identity updates

See the [tool protocol](protocol.md#catalog-sources-and-installation) for sources, install plans and the package format, and [Create a tool](create-a-tool.md) for packaging a tool.

**Match the format to the daemon.** A 2.0 release lists its web tools and
native plugin dependencies in `catalog-v2.json`. During official 1.x
coexistence, the same release also carries an unchanged `catalog.json`
pointing to the independently built, immutable 1.x release artifacts.
Never list a 2.0 ZIP in that frozen catalog. A direct source URL must name
the matching catalog file; each daemon reads only its own format.

## `replaces`

A tool's `manifest.toml` and its `catalog-v2.json` entry may both declare an optional array of former tool ids, and the two must agree:

```toml
replaces = ["mania-ratings"]
```

`replaces` defaults to `[]`. Ids follow the tool id rule (1–32 lowercase ASCII letters, digits or hyphens, beginning with a letter or digit). Within one source and kind, an entry cannot replace itself, claim an id twice, share a claim with another entry, or name another current id; a tool can never replace a plugin or an overlay. The full rule is [catalog v2](../v2/catalog-v2.md#catalog-v2json).

An ordinary 2.0 add never migrates a predecessor. If `replaces` names an
installed package or a legacy package directory, the add fails without
changing it. Uninstall the former tool before installing an unrelated
third-party replacement; the new package has its own settings, trust and
enabled state. Stable users with an official 1.x package should instead
use the [migration banner](../migration/2.0.md#install-official-replacements)
to review its resolved successor.

## 1.x migrations in progress

A crash-interrupted 1.x `replaces` migration still completes at startup
from its existing journal before discovery. The package, `tool-data/<id>/`,
settings file and cache move by no-overwrite renames along with saved trust
and enabled state. A conflicting destination fails recovery rather than
discarding data.

2.0 does not start that legacy package transaction. Only a confirmed plan
from a resolved official migration intent can carry the old web tool's
presentation preferences and trust/enabled state to its successor. For
tools split into a plugin and a UI, the closed AF.2 map copies allowlisted
settings and durable data; `replaces` does not move native data or secrets.

Use only current ids in links and documentation: no route or alias is created for a former id.

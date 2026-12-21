# Give tools a private backend and keep plugins for extending vosu

- Status: Accepted (vosu 2.0); the host does not run tool backends yet
- Date: 2026-12-21
- Supersedes in part: [ADR 0019](0019-plugin-runtime-and-trust.md) ("A tool is web code only", "Native code runs only in plugins") and [ADR 0022](0022-install-resolver-and-2-0-transition.md) (a 1.x service tool becomes a plugin plus a web tool)

## Context

ADR 0019 moved every 1.x tool service into a plugin. A tool with native work
therefore became two packages, with two versions, two settings pages and two
dashboard rows. Most of those plugins have exactly one user: their own tool's
page.

The pair costs users and authors more than it gives them. Updating one half
does not update the other. After an incompatible change, neither half can be
updated alone. Removing a tool with its data leaves the plugin's data behind.
Every internal call between page and native code is a public action that any
other trusted tool may declare and use.

The owner's rule for plugins:

> plugins were only meant to extend the vosu api, not used as a tool backend.
> plugins are for extending vosu's functionality, not tools functionality.

## Decision

**A plugin extends vosu itself.** It adds game support, an API adapter, or data
or actions that something other than one tool uses.

**A tool may have its own backend.** The backend is native code inside the
tool's package. It is private to that tool, always.

There is no way to export part of a backend. If anything else needs what a
backend offers, that part extends vosu and belongs in a plugin.

The rule is about the package, not about each action. A plugin with users
outside one tool may also have actions that only one caller uses today.

In the manifest, the documentation and the dashboard, this part is a tool's
**backend**. It is never called a plugin.

The [tool backend contract](../v2/tool-backends.md) defines the format and the
host's duties. In short:

- One `kind = "tool"` package with an optional `[backend]` section: one
  version, one install, one update, one dashboard row.
- A backend always runs in its own `vosu plugin-host` process, through the
  existing ABI v1, confinement and supervision. It cannot ask to run inside
  vosu.
- It has no id of its own. Core derives `tool.<tool id>`, and no manifest of
  any kind may name something in that namespace.
- It publishes no state, resources or game support. Only its own page and,
  where an action allows it, the command line can call it.
- The page and the backend have separate permission lists and separate
  settings stores.
- Approval covers a digest of the backend alone, so a release that changes only
  the page does not ask for native approval again.
- Its settings and data belong to the tool id and its exact source. Another
  source, or a local build, gets them only when the user hands them over.

### Official packages

| Package | Kind | Why |
| --- | --- | --- |
| `lazer-library` | plugin | Several tools read the lazer library through it. |
| `map-analysis` | plugin, plus the `map-analysis-v2` web tool | Downloader, practice and the `ratings-timeline-v2` overlay use its ratings. |
| `server-pp-v2`, `downloader-v2`, `practice-v2`, `replay-renderer-v2`, `skin-studio-v2` | tool with a backend | Only their own pages use the native code. |
| `map-preview-v2` | web tool | It has no native code. |
| `vosu.vosulay` and `vosulay-editor` | plugin and web tool, unchanged for 2.0 | The plugin runs in-game overlays without the editor. It also runs inside vosu, which a backend cannot. |

## Consequences

- Official packages go from 16 to 11: eight tools and three plugins.
- **Server pp loses its public state.** `/vosu.tools.server-pp/current` and
  `/pp` go away, so no overlay can show live private-server pp. vosu 1.x
  offered the same values at `/tools/server-pp/api/v1/current`. No official
  overlay used them. If one is wanted later, that part becomes a plugin.
- The server pp page is itself a reader of that state: **Live play** subscribes
  to `/current`. State cannot be private, because every overlay can read
  API v1. The page must get live results through a backend action instead.
- **Map analysis moves nothing into a tool backend.** Only its page uses
  `chart.open` and `chart.upload.*`, and only its page and the command line use
  `sections.query`. They fill and read the chart store that the shared
  `calculate` action rates from. A separate backend would have to send each
  chart, up to 1 MiB before encoding, through a 1 MiB plugin call.
- The vosulay editor's actions stay callable by any trusted tool that declares
  them, as every plugin action is.
- "Private" means private from other pages, overlays and declared capabilities.
  It does not protect a backend from native code already running as the user.
- Tool ids are not reserved for official sources as `vosu.` plugin ids are.
  That is why data ownership includes the source.
- A page-only release still stops and restarts the backend, because both
  halves live in one package directory.
- Merging the packages does not make native code simpler to write. Actions,
  schemas, the 30-second limit and staged uploads stay as they are.

## Alternatives considered

- **Keep the pairs and hide them on the dashboard.** This fixes most of what
  users see. Authors would still write two manifests, and internal actions
  would stay public.
- **Make every tool a plugin with a page.** Harmless web-only tools would then
  look like native code, and adding native code to a web tool would change its
  kind and id.
- **Let a backend export chosen actions or state.** This blurs the rule: a tool
  would become a dependency of other tools. A plugin already does that job.
- **More general core services**, such as file writes, network requests or
  process launching for pages. Tool pages share an origin with every overlay,
  so these would put strong authority within reach of overlay code. Most
  backends would still be needed.

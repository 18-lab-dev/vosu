---
type: Design Note
title: Dashboard at scale
description: How the dashboard keeps tens of overlays, tools and plugins scannable. It covers the attention strip, list toolbars, the row anatomy and the rendering rules, and the seed that reproduces a heavy setup.
tags: [dashboard, ux, performance]
---

# Dashboard at scale

A dashboard with forty overlays, twenty-five tools and twenty plugins must still answer two
questions at a glance: *does anything need me?* and *where is the thing I want?* Everything that
needs the user rises to the top. Inventory recedes into compact, searchable lists.

## Attention strip

A single region (`#attention`) under the header replaces the stacked banners. It is titled
**Needs attention** with a count, and it shows one line per item:

| Row | When | Actions |
| --- | --- | --- |
| Plugins (`#plugin-attention`) | A plugin awaits approval, failed, is restarting or was refused | **Review in Plugins**; on Plugins, **Show** applies the page's *Needs attention* filter |
| Tools (`#tool-attention`) | A tool's native code awaits approval, stopped or is restarting; stored data awaits a decision; a tool is invalid, untrusted or has an update | **Review in Tools**; on Tools, **Show them** applies the filter |
| Memory permission (`#capability-warning`) | Core reports a capability warning | **Copy command** |
| Failed update (`#updater-warning`) | An update was quarantined | **Clear failed update** |
| Restart pending (`#catalog-restart`) | Revoked or removed native code is still loaded, or the catalog is unavailable | none (information) |
| Import from tosu (`#import-warning`) | Linux: the import failed or left something out at this start | none (information) |
| Migration (`#migration-summary`) | 1.x import receipt or 2.0 replacement intents | **Details** (intents, **Check catalogs**, **Install …**), **Dismiss** when dismissable |

The strip collapses to its title line, and that choice lasts for the browser session. It is
hidden when there is nothing to say. Rows keep their own live-region semantics (`role="status"`),
and identical poll results never rewrite them.

## Lists

Overlays, Tools and Plugins share one toolbar (`dashboard-list.js`). Search stays in the page head.

- **Filter chips** with counts: *All*, *Needs attention* and the states present. Chips with
  nothing to show are hidden. The active chip is `aria-pressed`, and a "Showing n of m" line
  appears while a filter narrows the list.
- **Sort**: *Needs attention first* (default) or *Name*. Overlays also offer *Pinned order* and
  *Author*.
- **View** (Overlays and Tools): *Grid* or *List*, remembered per page (`vosu.view.<page>.v1`).
  Overlays default to Grid, because previews matter. Tools default to List.

## Row anatomy

A row is one line: status badge, name, version, source, and a one-line reason only when something
is wrong. Plugin rows also name where the code runs (Inside vosu or Separate process) and, for a
catalog plugin, its source's trust, because both are trust signals. It has **one primary
action**, chosen by state (Review…, Choose…, Start, Restart, Reinstall…, Open, Trust…, Enable,
Review in Plugins), and a
**⋯ menu** (`role="menu"`, arrow keys, Escape returns focus) for
everything else. Destructive actions (Revoke…, Uninstall…, Delete) live only in menus. Details
(runtime, trust, provenance, full failure text, dependencies) open in one side drawer per item:
**›** on Plugins, the name on Tools.

Plugin dependencies take at most one quiet line under a row or card
(`dashboard-list.js` `dependencySummary`). One provider or user is named; more are counted
(`Used by 34 (9 plugins, 9 tools, 16 overlays)`). A required plugin that is missing or disabled
stays on that line as an amber warning, so a problem is never only inside the drawer. A row with
no dependencies and no users has no line. The line is a button that opens the same drawer (on
Overlays, a drawer with only the dependency sections), whose sections list Requires and Optional
(state, linked name, id, folded capabilities) and Used by, grouped by kind with counts. The
drawer is a labelled modal dialog: Escape, ✕ or the backdrop close it and focus returns to its
opener. A link to an item on the current page closes the drawer and focuses that row; other
links navigate.

## Tools with a native backend

A tool is one thing, whatever it is made of ([tool backends](../v2/tool-backends.md)). It has one
card, one version, one approval, one settings dialog and one uninstall. It never appears on
Plugins, and no text calls its native code a plugin.

- **State.** The card shows the backend only when it stops the tool from being used
  (`backendCard` in `dashboard-tool-backend.js`). A crash that is over is only in Details.
- **Words.** Cards and dialogs say "its native code". "Backend" is only the title of the Details
  section, where the two halves are told apart.
- **Review.** Install, update, approval and local replacement use the same parts in the same order:
  what changes, the page, the native code, what the page can tell it to do, stored data, approval.
  A review opens with the focus on the dialog, not on a button, and Escape never answers it.
- **Stored data.** The question names both versions, the folders, their size and whether passwords
  may be included. No answer is selected, and the button names the chosen one.
- **Settings.** The page's and the native code's settings are one form with one **Save**. Only the
  half that changed is sent. The native half is marked as readable by this tool alone.

`tests/dashboard_tool_backend_browser.mjs` covers every state against mocked routes.

## Rendering rules

- Rows are keyed. A poll rebuilds a row only when its own data changed, keeps focus on the same
  control, and leaves every other node alone.
- Filtering and sorting move or hide existing nodes. They never re-render.
- Overlay previews get their frame address only when the card first comes near the viewport. List
  view never loads them.
- Server and catalog strings reach the page only through `textContent` and attributes.

## Reproducing a heavy setup

`tests/dashboard_scale_seed.py` starts an isolated test-harness daemon on private ports. It seeds
40 overlays, 26 web tools in every state, 20 plugins (approval-required, running, stopped,
folder-trusted, failing, catalog and bundled) and a catalog source. Then
`tests/dashboard_scale_screens.mjs` screenshots every page at 1280×800 and 1920×1080 in both
themes, plus the dialogs. The script docstring lists its arguments.

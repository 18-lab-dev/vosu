# Using tools and plugins

A tool is a web page that vosu serves, listed under **Tools**. A plugin is native code that vosu loads, listed under **Plugins**. Neither comes with vosu, apart from the plugins it needs itself; the official ones are in [vosu-tools](https://github.com/18-lab-dev/vosu-tools).

## Install

Pick a package under **Available** on the **Tools** or **Plugins** page. The install plan lists every package it adds, where it comes from, whether it contains native code, and whether it wants to see the paths of your osu! installation. Read it and confirm once. vosu downloads over HTTPS, checks each file's size and SHA-256 against the catalog, and installs all of them or none.

**Import .zip** installs a local package. You then trust the tool on **Tools** or approve the plugin on **Plugins**, even if it replaces a trusted copy. A plugin ZIP must contain the library built for your system.

**Uninstall…** shows which unused dependencies go too, and refuses while another package needs this one. Data and settings stay unless you select them; leftovers are listed at the end of the **Tools** page. A plugin that runs inside vosu is only gone after a restart.

If a catalog has a plugin for a game that is running, vosu offers **Add support for …**.

## Trust

Native code runs with your account's rights and is not sandboxed, also when it runs in a separate process. Only approve code you trust.

- A plugin, or a tool with native code, from an untrusted source runs only after you approve it. On Linux that also applies to any plugin that wants to create user namespaces. If the native code changes, vosu asks again.
- A tool from an untrusted source is not served until you trust it.
- **Revoke…** withdraws an approval and stops the native code. A plugin that runs inside vosu keeps running until the next start.
- A plugin process that crashes is restarted. After repeated crashes it stays stopped until you choose **Restart**.

Use **Open** on the dashboard to start a tool. Only that tab may run the actions the tool declares; the same address opened directly, reloaded or bookmarked is read-only.

If a different version wants to use the data that a tool stored, for example one from another source or a local build, vosu asks whether it may use the data or should delete it. Saved passwords are never shown: leave the field blank to keep one, or choose **Clear**.

Details: [security](../security.md#native-plugin-execution), [tool backends](../v2/tool-backends.md).

## Catalog sources

**Settings → Catalog sources** lists where packages come from. A source is a GitHub `owner/repo[@tag]`, a repository URL on GitHub, GitLab, Codeberg or a self-hosted GitLab, Gitea or Forgejo, or an HTTPS URL ending in `/catalog-v2.json`. You can add, remove, disable and reorder them.

The defaults are `18-lab-dev/vosu-tools`, `18-lab-dev/vosulay` and `18-lab-dev/vosu-overlays`. They are always trusted, but only in exactly this spelling. Other sources start untrusted. **Trusted** lets a source's plugins run inside vosu, with the same access as vosu.

**Credential…** stores a token for a private source, or a user name and password for a plain URL. It is never shown again. **Private network** lets that one host resolve to a private address.

## In-game overlays

vosu does not draw inside the game ([ADR 0008](../decisions/0008-external-in-game-overlays.md)). [vosulay](https://github.com/18-lab-dev/vosulay) does, and works in two ways:

- Standalone, installed from its own releases.
- As part of vosu, by installing `vosulay-editor` from **Tools → Available** once the catalog lists it. The plan adds the `vosu.vosulay` plugin, which you start, stop and restart on **Plugins**. Leave its **vosu overlay origin** setting blank to follow vosu's own address.

## Command line

`vosux` runs an action of a plugin or tool in the running vosu, if its author allows that (`cli = true`). Linux packages install the command; elsewhere, use `vosu x` in its place.

```sh
vosux --list
vosux <plugin-id|tool-id> <action> [json-args] [--detach] [--session <id>]
```

Arguments default to `{}`. An action that needs a game uses the focused one unless you pass `--session`; an action that takes none rejects that option. Progress goes to stderr and the JSON result to stdout. Ctrl-C asks the action to stop, and `--detach` prints the job ID and returns at once.

| Exit code | Meaning |
| ---: | --- |
| `1` | The action failed |
| `2` | Wrong usage |
| `69` | vosu is not running or cannot be reached |
| `77` | Not allowed |
| `127` | Unknown action |
| `130` | Cancelled |

## Packages in development

`vosu --tool <directory>` serves a tool from its folder, trusted for that run. `vosu --plugin <directory>`, or a folder in `<data>/local-plugins/`, loads a plugin after you approve it on **Plugins**. Only debug builds load a development plugin into vosu itself; others accept `runtime = "process"` only. A changed library needs a new approval unless you choose **Trust this local folder across rebuilds**.

To write your own, start with [Create a tool](create-a-tool.md) or the [plugin guide](../plugins/authoring.md). Examples: [Hello web](../../examples/tools/hello-web/), [Hello backend](../../examples/tools/hello-backend/), [Hello plugin](../../examples/plugins/hello-plugin/).

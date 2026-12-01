# Hello plugin

This native process plugin uses the `vosu-plugin-api` 1.0.0-alpha.3 SDK to expose
one sessionless action. `greet` returns the current **Greeting** setting. The
workspace path pins the same SDK version published on crates.io; replace it
with `vosu-plugin-api = "=1.0.0-alpha.3"` when starting a standalone project.

From the repository root on x86_64 Linux (Python 3.11+):

```sh
cargo build --locked -p vosu-hello-plugin
python examples/plugins/hello-plugin/package.py \
  --library "${CARGO_TARGET_DIR:-target}/debug/libvosu_hello_plugin.so" \
  --out "${CARGO_TARGET_DIR:-target}/hello-plugin"
vosu --plugin "${CARGO_TARGET_DIR:-target}/hello-plugin/extracted/plugins/example.hello/x86_64-unknown-linux-gnu"
```

On x86_64 Windows with the MSVC toolchain, use `vosu_hello_plugin.dll` and
`x86_64-pc-windows-msvc` instead. If Cargo uses a different target directory,
point `--library` to the actual build output. Start vosu 2.0.0-alpha.2 or later;
stop an existing vosu daemon before starting this one.

On the dashboard's **Plugins** page, review **Hello plugin**, approve it and
start it. Run `vosu x example.hello greet` to see the greeting, then change
**Greeting** under **Settings** on the plugin's card and run it again. You can
opt in to **Trust this local folder across rebuilds** in the review dialog.
After editing the source, rebuild, rerun `package.py` with the same `--out`, and
select **Restart**. On Windows, stop the plugin before replacing its DLL.

## Check the package

The staging script also creates a ZIP, an offline catalog and a registry context
for the SDK checker. Point `out` to the absolute `--out` directory you used:

```sh
out="$(realpath "${CARGO_TARGET_DIR:-target}/hello-plugin")"
cargo run --locked -p vosu-plugin-api --example vosu-package-check -- \
  --catalog "$out/catalog-v2.json" --packages-root "$out/extracted" \
  --host-version 2.0.0-alpha.2 --source example/hello-plugin \
  --registry-context "$out/registry-context.json"
```

The example catalog's URLs are for offline validation, not publishing. Read the
[plugin authoring guide](../../../docs/plugins/authoring.md) before distributing
a package.

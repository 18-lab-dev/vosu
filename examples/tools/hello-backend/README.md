# Hello backend

A tool with its own native code. The page asks for a name, calls the `greet`
action of its **backend** and shows the answer. Copy this folder when your page
needs something a browser cannot do and nothing else will use it. If other
tools, overlays or plugins need it too, write a
[plugin](../../plugins/hello-plugin/) instead:
[Plugin or backend?](../../../docs/tools/authoring.md#plugin-or-backend)

vosu may not run backends yet: see the status line of the
[contract](../../../docs/v2/tool-backends.md).

| Path | What it is |
| --- | --- |
| `manifest.toml` | Names the page, the library and the action |
| `web/` | The page. vosu serves these files |
| `backend/` | What the native code needs. vosu never serves these files |
| `src/lib.rs` | The native code |
| `package.py` | Puts the built library into the package and writes the catalog |

## Build and check it

From the repository root on x86_64 Linux (Python 3.11+):

```sh
build="${CARGO_TARGET_DIR:-$PWD/target}/release"
out="$build/hello-backend"
cargo build --release --locked -p vosu-hello-backend
cargo build --release --locked -p vosu-plugin-api --example vosu-package-check
python examples/tools/hello-backend/package.py --out "$out" \
  --library "$build/libvosu_hello_backend.so" \
  --checker "$build/examples/vosu-package-check"
"$build/examples/vosu-package-check" \
  --catalog "$out/catalog-v2.json" --packages-root "$out/extracted" \
  --host-version 2.0.0-alpha.3 --source example/hello-backend \
  --registry-context "$out/registry-context.json"
```

On x86_64 Windows with the MSVC toolchain, the library is
`vosu_hello_backend.dll` and the checker is `vosu-package-check.exe`. To
publish for both systems, build on each and pass both libraries to one
`package.py` run: `--library path/to/the.so path/to/the.dll`.

## Try it

Stop vosu, then start it with the extracted package:

```sh
vosu --tool "$out/extracted/tools/hello-backend/x86_64-unknown-linux-gnu"
```

On the dashboard's **Tools** page, review and approve the backend, then choose
**Open**. After you change the source, stop vosu, build and package again.
vosu asks for approval again whenever the backend changed, but not when only
the page did.

## Make it yours

1. Change `id` and `name` in `manifest.toml`. The action id contains the tool
   id, so change `tool.hello-backend.greet` in `web/index.html` and
   `src/lib.rs` too.
2. Rename the crate in `Cargo.toml` and both `library` paths. Outside this
   repository, also replace the `workspace = true` lines with your own values
   and the SDK path with a published
   [`vosu-plugin-api`](https://crates.io/crates/vosu-plugin-api) version.
3. Pass `--base-url` with the HTTPS folder your release files will be in.

Then read [Give a tool its own backend](../../../docs/tools/authoring.md#give-a-tool-its-own-backend).

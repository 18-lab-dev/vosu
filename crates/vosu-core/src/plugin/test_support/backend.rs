//! A tool package with a private backend, for tests of the code that loads,
//! checks and starts one.
use std::path::Path;

use super::process::{host_target_triple, write_file};

/// Writes the tool `tool_id` into `dir`: a page in `web`, and in `backend`
/// `library` as `lib/<library_name>`, a settings schema and two actions. The
/// page may call `run`; `admin` is for the command line only. `backend_extra`
/// ends the manifest, so it may hold more `[backend.…]` tables.
pub fn write_backend_package(
    dir: &Path,
    tool_id: &str,
    library_name: &str,
    library: &[u8],
    backend_extra: &str,
) -> std::io::Result<()> {
    let action = |name: &str, access: &str| {
        format!(
            "[[backend.actions]]\nname='{name}'\ntitle='{name}'\nargs_schema='schemas/args.json'\nresult_schema='schemas/result.json'\nsession='none'\n{access}\n"
        )
    };
    let manifest = format!(
        "manifest_version=1\nkind='tool'\nid='{tool_id}'\nname='{tool_id}'\nversion='1.0.0'\nhost='>=2.0.0-alpha.3, <3.0.0'\n[ui]\nroot='web'\n[backend]\nroot='backend'\nabi_version=1\nsettings_schema='settings.schema.json'\n[backend.targets.{target}]\nlibrary='lib/{library_name}'\n{run}{admin}{backend_extra}\n",
        target = host_target_triple(),
        run = action("run", ""),
        admin = action("admin", "cli=true\npage=false"),
    );
    let backend = dir.join("backend");
    std::fs::create_dir_all(dir.join("web"))?;
    std::fs::create_dir_all(backend.join("lib"))?;
    std::fs::create_dir_all(backend.join("schemas"))?;
    write_file(&dir.join("manifest.toml"), manifest.as_bytes())?;
    write_file(&dir.join("web/index.html"), b"<!doctype html>")?;
    write_file(&backend.join("schemas/args.json"), br#"{"type":"object"}"#)?;
    write_file(&backend.join("schemas/result.json"), b"true")?;
    write_file(
        &backend.join("settings.schema.json"),
        br#"[{"uniqueID":"rate","type":"number","value":1.0}]"#,
    )?;
    write_file(&backend.join("lib").join(library_name), library)
}

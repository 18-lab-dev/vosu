//! Authors copy `examples/tools/hello-backend`, so it must stay a package that
//! the SDK and this vosu version accept.
use std::path::Path;
use vosu_plugin_api::manifest::{
    HostSupport, PackageManifest, action_schema::CompiledActionSchema,
};

#[test]
fn the_example_backend_is_valid_and_admits_this_vosu() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/tools/hello-backend");
    let text = std::fs::read_to_string(root.join("manifest.toml")).unwrap();
    let manifest = PackageManifest::parse_with_backends(&text).unwrap();
    let vosu = env!("CARGO_PKG_VERSION").parse().unwrap();
    assert_eq!(manifest.host_support(&vosu), Ok(HostSupport::Supported));

    let PackageManifest::Tool(tool) = &manifest else {
        panic!("not a tool");
    };
    let backend_root = root.join(&tool.backend.as_ref().unwrap().root);
    let backend = tool.backend_host().unwrap();
    assert!(backend.page_actions.contains("tool.hello-backend.greet"));
    for action in &backend.manifest.actions {
        for path in [&action.args_schema, &action.result_schema] {
            let schema = std::fs::read_to_string(backend_root.join(path)).unwrap();
            CompiledActionSchema::compile(schema).unwrap_or_else(|e| panic!("{path}: {e}"));
        }
    }
}

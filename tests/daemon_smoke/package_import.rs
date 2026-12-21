//! Dashboard uploads go through real listener admission, storage, discovery,
//! and the plugin approval gate on each supported platform.
use super::*;
use serde_json::{Value, json};
use std::io::{self, Cursor, Write};
use vosu_core::runtime::catalog_target;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

#[derive(Clone, Copy)]
enum Kind {
    Overlay,
    Tool,
    Plugin,
}

impl Kind {
    fn spec(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            Self::Overlay => ("counters", "overlay", "static", "index.html"),
            Self::Tool => ("tools", "tool", "tools", "web/index.html"),
            Self::Plugin => ("plugins", "plugin", "local-plugins", "lib/fixture.dll"),
        }
    }

    fn id(self, base: &str) -> String {
        match self {
            Self::Plugin => format!("test.import.{base}"),
            _ => format!("import-{base}"),
        }
    }

    fn manifest(self, id: &str) -> String {
        let (_, kind, _, entry) = self.spec();
        let mut manifest = format!(
            "manifest_version=1\nkind='{kind}'\nid='{id}'\nname='Import fixture'\nversion='1.0.0'\nhost='={}'\n",
            vosu::BUNDLE.version
        );
        match self {
            Self::Overlay => {}
            Self::Tool => manifest.push_str("[ui]\nroot='web'\n"),
            Self::Plugin => manifest.push_str(&format!(
                "abi_version=1\nruntime='process'\n[targets.{}]\nlibrary='{entry}'\n",
                catalog_target()
            )),
        }
        manifest
    }

    fn archive(self, id: &str, wrap: bool, asset: &[u8]) -> Vec<u8> {
        let (_, _, _, entry) = self.spec();
        let manifest = self.manifest(id);
        let prefix = if wrap { "arbitrary-repo-main/" } else { "" };
        zip_files(&[
            (&format!("{prefix}manifest.toml"), manifest.as_bytes()),
            (&format!("{prefix}{entry}"), asset),
        ])
    }
}

fn zip_files(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, bytes) in files {
        zip.start_file(*name, options).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn symlink_zip() -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.add_symlink("archive-root/link", "outside", SimpleFileOptions::default())
        .unwrap();
    zip.finish().unwrap().into_inner()
}

#[tokio::test]
async fn package_import_routes_publish_only_valid_local_packages() {
    let root = TempDir::new().unwrap();
    let (mut command, config) = isolated_daemon(root.path());
    let data = if cfg!(windows) {
        config.clone()
    } else {
        smoke_channel().root(root.path().join("data/vosu"))
    };
    let overlay_port = available_port();
    let dashboard_port = available_port();
    let overlay = format!("http://127.0.0.1:{overlay_port}");
    let dashboard = format!("http://127.0.0.1:{dashboard_port}");
    fs::create_dir_all(&config).unwrap();
    let mut text = toml_config(overlay_port, &data.join("static")).replace(
        "DASHBOARD_PORT = 0",
        &format!("DASHBOARD_PORT = {dashboard_port}"),
    );
    text.push_str("MAX_PACKAGE_MIB = 1\n");
    fs::write(config.join("vosu.toml"), text).unwrap();

    let source = "https://packages.example/catalog-v2.json";
    let records = [Kind::Overlay, Kind::Tool, Kind::Plugin].map(|kind| {
        let (_, record_kind, _, _) = kind.spec();
        let id = kind.id("managed");
        let artifact = matches!(kind, Kind::Plugin).then(|| json!({
            "id": id, "source": source, "version": "1.0.0", "sha256": vec![0; 32], "runtime": "process",
        }));
        json!({
            "kind": record_kind, "id": id, "source": source, "version": "1.0.0",
            "target": "any", "sha256": "0".repeat(64), "artifact": artifact, "installed_for": "requested",
        })
    });
    fs::create_dir_all(data.join("catalog")).unwrap();
    fs::write(
        data.join("catalog/catalog-installed.json"),
        serde_json::to_vec(&json!({
            "format": 1, "generation": 1, "records": records,
        }))
        .unwrap(),
    )
    .unwrap();
    let legacy_tool = Kind::Tool.id("local");
    fs::create_dir_all(config.join("tools")).unwrap();
    fs::write(
        config.join("tools/state.json"),
        json!({legacy_tool: {"trusted": false, "official": true}}).to_string(),
    )
    .unwrap();

    let displaced_tool = Kind::Tool.id("displaced");
    let other_tool = Kind::Tool.id("other");
    let displaced_folder = data.join("tools").join(&other_tool);
    fs::create_dir_all(displaced_folder.join("web")).unwrap();
    fs::write(
        displaced_folder.join("manifest.toml"),
        Kind::Tool.manifest(&displaced_tool),
    )
    .unwrap();
    fs::write(displaced_folder.join("web/index.html"), b"displaced").unwrap();

    let log = fs::File::create_new(root.path().join("daemon.log")).unwrap();
    command.stdout(log.try_clone().unwrap()).stderr(log);
    let _guard = ChildGuard(Some(command.spawn().unwrap()));
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let page = bounded!(wait_get(&client, &format!("{dashboard}/")));
    let page = bounded!(page.text()).unwrap();
    let csrf = page
        .split("\"csrf\":\"")
        .nth(1)
        .expect("page CSRF context")
        .split('"')
        .next()
        .unwrap();
    let post = |path: &str| {
        client
            .post(format!("{dashboard}{path}"))
            .header("Origin", &dashboard)
            .header("X-Vosu-CSRF", csrf)
    };
    let tool = |id: &str| {
        let request = client.get(format!("{dashboard}/api/tools/{id}"));
        async move { bounded!(bounded!(request.send()).unwrap().json::<Value>()).unwrap() }
    };

    for kind in [Kind::Overlay, Kind::Tool, Kind::Plugin] {
        let (route, _, folder, entry) = kind.spec();
        let url = |origin: &str, replace: bool| {
            format!("{origin}/api/{route}/import?filename=archive.zip&replace={replace}")
        };
        let id = kind.id("local");
        let bytes = kind.archive(&id, false, b"first package");
        let send = |origin: &str, replace: bool, body: Vec<u8>| {
            client
                .post(url(origin, replace))
                .header("Origin", &dashboard)
                .header("X-Vosu-CSRF", csrf)
                .body(body)
                .send()
        };
        let installed = data.join(folder).join(&id);
        let response = bounded!(send(&overlay, false, bytes.clone())).unwrap();
        assert_eq!(response.status(), 404, "{route}: wrong listener");
        let response = bounded!(
            client
                .post(url(&dashboard, false))
                .header("Origin", &dashboard)
                .body(bytes.clone())
                .send()
        )
        .unwrap();
        assert_eq!(response.status(), 403, "{route}: missing CSRF");
        let response = bounded!(
            client
                .post(url(&dashboard, false))
                .header("Origin", &overlay)
                .header("X-Vosu-CSRF", csrf)
                .body(bytes.clone())
                .send()
        )
        .unwrap();
        assert_eq!(response.status(), 403, "{route}: wrong Origin");
        assert!(
            !installed.exists(),
            "{route}: a refused request published a package"
        );
        for unsafe_zip in [zip_files(&[("../outside", b"bad")]), symlink_zip()] {
            assert_error(
                bounded!(send(&dashboard, false, unsafe_zip)).unwrap(),
                400,
                "invalid_zip",
            )
            .await;
        }
        let chunks = futures_util::stream::iter([
            Ok::<_, io::Error>(vec![0; 700_000]),
            Ok(vec![0; 700_000]),
        ]);
        let oversized = bounded!(
            client
                .post(url(&dashboard, false))
                .header("Origin", &dashboard)
                .header("X-Vosu-CSRF", csrf)
                .body(reqwest::Body::wrap_stream(chunks))
                .send()
        )
        .unwrap();
        assert_error(oversized, 413, "package_too_large").await;
        let expanded = kind.archive(&id, false, &vec![0; 1_048_577]);
        assert_error(
            bounded!(send(&dashboard, false, expanded)).unwrap(),
            413,
            "package_too_large",
        )
        .await;
        assert!(
            !installed.exists(),
            "{route}: a rejected archive published a package"
        );

        let managed_id = kind.id("managed");
        let managed = kind.archive(&managed_id, true, b"not a catalog artifact");
        assert_error(
            bounded!(send(&dashboard, true, managed)).unwrap(),
            409,
            "catalog_managed",
        )
        .await;
        let response = bounded!(send(&dashboard, false, bytes)).unwrap();
        assert_imported(response, &id).await;
        assert_eq!(fs::read(installed.join(entry)).unwrap(), b"first package");
        if matches!(kind, Kind::Tool) {
            let view = tool(&id).await;
            assert_eq!(view["source"], "user", "{view}");
            assert_eq!(view["status"], "untrusted", "{view}");
            let trusted = bounded!(post(&format!("/api/tools/{id}/trust")).send()).unwrap();
            assert_eq!(trusted.status(), 200);
            let view = tool(&id).await;
            assert_eq!(view["status"], "running", "{view}");
        }
        let replacement = kind.archive(&id, true, b"second package");
        assert_error(
            bounded!(send(&dashboard, false, replacement.clone())).unwrap(),
            409,
            "package_exists",
        )
        .await;
        assert_eq!(fs::read(installed.join(entry)).unwrap(), b"first package");
        let response = bounded!(send(&dashboard, true, replacement)).unwrap();
        assert_imported(response, &id).await;
        assert_eq!(fs::read(installed.join(entry)).unwrap(), b"second package");
        assert!(!installed.join("arbitrary-repo-main").exists());

        match kind {
            Kind::Overlay => {
                let served = bounded!(client.get(format!("{overlay}/{id}/")).send()).unwrap();
                assert_eq!(served.status(), 200);
                assert!(bounded!(served.text()).unwrap().contains("second package"));
            }
            Kind::Tool => {
                let tools = bounded!(client.get(format!("{dashboard}/api/tools")).send()).unwrap();
                let payload: Value = bounded!(tools.json()).unwrap();
                assert!(
                    payload["tools"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|tool| tool["id"] == id),
                    "{payload}"
                );
                let view = tool(&id).await;
                assert_eq!(view["source"], "user", "{view}");
                assert_eq!(view["status"], "untrusted", "{view}");
            }
            Kind::Plugin => {
                let plugins =
                    bounded!(client.get(format!("{dashboard}/api/plugins")).send()).unwrap();
                let payload: Value = bounded!(plugins.json()).unwrap();
                let plugin = payload["plugins"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|plugin| plugin["id"] == id)
                    .expect("imported plugin is discoverable");
                assert_eq!(plugin["state"], "approval_required", "{plugin}");
                assert!(plugin["approval"]["library_sha256"].is_string(), "{plugin}");
            }
        }
    }

    let trusted = bounded!(post(&format!("/api/tools/{displaced_tool}/trust")).send()).unwrap();
    assert_eq!(trusted.status(), 200);
    let result = bounded!(
        post("/api/tools/import?filename=other.zip&replace=true")
            .body(Kind::Tool.archive(&other_tool, false, b"different tool"))
            .send()
    )
    .unwrap();
    assert_imported(result, &other_tool).await;
    let absent = bounded!(
        client
            .get(format!("{dashboard}/api/tools/{displaced_tool}"))
            .send()
    )
    .unwrap();
    assert_eq!(absent.status(), 400);
    let saved: Value =
        serde_json::from_slice(&fs::read(config.join("tools/state.json")).unwrap()).unwrap();
    assert_eq!(saved[&displaced_tool]["trusted"], false);
    let result = bounded!(
        post("/api/tools/import?filename=displaced.zip")
            .body(Kind::Tool.archive(&displaced_tool, false, b"reimported tool"))
            .send()
    )
    .unwrap();
    assert_imported(result, &displaced_tool).await;
    let view = tool(&displaced_tool).await;
    assert_eq!(view["status"], "untrusted", "{view}");

    // A tool with a native backend is imported, but nothing runs or is served
    // before the user approves it.
    let id = Kind::Tool.id("native");
    let native = Kind::Tool.manifest(&id)
        + "[backend]\nroot='backend'\nabi_version=1\n[backend.targets.TARGET]\nlibrary='l.so'\n";
    let native = native.replace("TARGET", catalog_target());
    let native = native.replace("host='=", "host='>=");
    let result = bounded!(
        post("/api/tools/import?filename=native.zip")
            .body(zip_files(&[
                ("manifest.toml", native.as_bytes()),
                ("web/index.html", b"page"),
                ("backend/l.so", b"library"),
            ]))
            .send()
    )
    .unwrap();
    assert_imported(result, &id).await;
    let view = tool(&id).await;
    assert_eq!(view["status"], "untrusted", "{view}");
    assert_eq!(view["backend"]["state"], "approval_required", "{view}");
    assert_eq!(view["backend"]["generation"], 0, "{view}");

    let legacy_url = format!("{dashboard}/api/counters/import?filename=legacy.zip");
    let legacy = |bytes| {
        client
            .post(&legacy_url)
            .header("Origin", &dashboard)
            .header("X-Vosu-CSRF", csrf)
            .body(bytes)
            .send()
    };
    let mixed = zip_files(&[
        ("wrapper/index.html", b"nested"),
        ("README.md", b"root file"),
    ]);
    assert_error(bounded!(legacy(mixed)).unwrap(), 400, "invalid_manifest").await;
    let malformed = zip_files(&[
        ("manifest.toml", b"kind = [unterminated\n"),
        ("index.html", b"no fallback"),
    ]);
    let error = assert_error(
        bounded!(legacy(malformed)).unwrap(),
        400,
        "invalid_manifest",
    )
    .await;
    assert!(
        error["error"].as_str().unwrap().contains("line 1, col"),
        "{error}"
    );
    assert!(!data.join("static/legacy").exists());
    assert_imported(
        bounded!(legacy(zip_files(&[(
            "wrapper/index.html",
            b"legacy overlay"
        )])))
        .unwrap(),
        "legacy",
    )
    .await;

    // The effective overlay root can change independently of the catalog's
    // startup layout. An import must not replace the database's parent.
    let settings = bounded!(
        client
            .post(format!("{dashboard}/api/plugins/vosu.overlayhost/settings"))
            .header("Origin", &dashboard)
            .header("X-Vosu-CSRF", csrf)
            .json(&json!([{"uniqueID": "static_folder_path", "value": data}]))
            .send()
    )
    .unwrap();
    assert_eq!(settings.status(), 200);
    let database = bounded!(
        client
            .post(format!(
                "{dashboard}/api/counters/import?filename=catalog.zip&replace=true"
            ))
            .header("Origin", &dashboard)
            .header("X-Vosu-CSRF", csrf)
            .body(zip_files(&[("index.html", b"not catalog storage")]))
            .send()
    )
    .unwrap();
    assert_error(database, 409, "catalog_managed").await;
    assert!(data.join("catalog/catalog-installed.json").is_file());
}

/// A build with `local-official-builds` replaces a tool installed from the
/// official catalog source with an uploaded local build, in place. The one
/// confirmation trusts the build, and the record vouches for it no more; any
/// other build
/// refuses the upload as catalog-managed and leaves the catalog copy alone.
#[tokio::test]
async fn a_local_build_of_an_official_catalog_tool_replaces_it_only_with_the_feature() {
    let local_official = cfg!(feature = "local-official-builds");
    let root = TempDir::new().unwrap();
    let (mut command, config) = isolated_daemon(root.path());
    let data = if cfg!(windows) {
        config.clone()
    } else {
        smoke_channel().root(root.path().join("data/vosu"))
    };
    let overlay_port = available_port();
    let dashboard_port = available_port();
    let dashboard = format!("http://127.0.0.1:{dashboard_port}");
    fs::create_dir_all(&config).unwrap();
    let text = toml_config(overlay_port, &data.join("static")).replace(
        "DASHBOARD_PORT = 0",
        &format!("DASHBOARD_PORT = {dashboard_port}"),
    );
    fs::write(config.join("vosu.toml"), text).unwrap();

    let id = Kind::Tool.id("official");
    let installed = data.join("tools").join(&id);
    fs::create_dir_all(installed.join("web")).unwrap();
    fs::write(installed.join("manifest.toml"), Kind::Tool.manifest(&id)).unwrap();
    fs::write(installed.join("web/index.html"), b"catalog build").unwrap();
    fs::create_dir_all(data.join("catalog")).unwrap();
    fs::write(
        data.join("catalog/catalog-installed.json"),
        serde_json::to_vec(&json!({"format": 1, "generation": 1, "records": [{
            "kind": "tool", "id": id, "source": "18-lab-dev/vosu-tools", "version": "1.0.0",
            "target": "any", "sha256": "0".repeat(64), "artifact": null, "installed_for": "requested",
        }]}))
        .unwrap(),
    )
    .unwrap();

    let log = fs::File::create_new(root.path().join("daemon.log")).unwrap();
    command.stdout(log.try_clone().unwrap()).stderr(log);
    let _guard = ChildGuard(Some(command.spawn().unwrap()));
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let page = bounded!(wait_get(&client, &format!("{dashboard}/")));
    let page = bounded!(page.text()).unwrap();
    let csrf = page
        .split("\"csrf\":\"")
        .nth(1)
        .expect("page CSRF context")
        .split('"')
        .next()
        .unwrap()
        .to_owned();
    let get = |path: String| {
        let request = client.get(format!("{dashboard}{path}"));
        async move { bounded!(bounded!(request.send()).unwrap().json::<Value>()).unwrap() }
    };
    let view = get(format!("/api/tools/{id}")).await;
    assert_eq!(view["source"], "official", "{view}");
    assert_eq!(view["status"], "running", "{view}");
    let listing = get("/api/tools".into()).await;
    assert_eq!(
        listing.get("local_official_builds").is_some(),
        local_official,
        "{listing}"
    );

    let response = bounded!(
        client
            .post(format!(
                "{dashboard}/api/tools/import?filename=local.zip&replace=true{}",
                if local_official { "&approve=true" } else { "" }
            ))
            .header("Origin", &dashboard)
            .header("X-Vosu-CSRF", &csrf)
            .body(Kind::Tool.archive(&id, false, b"local build"))
            .send()
    )
    .unwrap();
    if !local_official {
        assert_error(response, 409, "catalog_managed").await;
        assert_eq!(
            fs::read(installed.join("web/index.html")).unwrap(),
            b"catalog build"
        );
        return;
    }
    assert_imported(response, &id).await;
    assert_eq!(
        fs::read(installed.join("web/index.html")).unwrap(),
        b"local build"
    );
    let view = get(format!("/api/tools/{id}")).await;
    assert_eq!(view["source"], "user", "{view}");
    assert_eq!(view["local_build"], true, "{view}");
    assert_eq!(view["trusted"], true, "{view}");
    assert_eq!(view["status"], "running", "{view}");
    let served = bounded!(
        client
            .get(format!("http://127.0.0.1:{overlay_port}/tools/{id}/"))
            .send()
    )
    .unwrap();
    assert!(bounded!(served.text()).unwrap().contains("local build"));
    // The catalog record stays.
    let records: Value =
        serde_json::from_slice(&fs::read(data.join("catalog/catalog-installed.json")).unwrap())
            .unwrap();
    assert_eq!(records["records"][0]["id"], id.as_str(), "{records}");
    assert_eq!(records["records"][0]["local_build"], true, "{records}");
}

async fn assert_error(response: reqwest::Response, status: u16, code: &str) -> Value {
    let actual = response.status();
    let body = bounded!(response.text()).unwrap();
    assert_eq!(actual, status, "{body}");
    let payload: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(payload["code"], code, "{payload}");
    payload
}

async fn assert_imported(response: reqwest::Response, id: &str) {
    let status = response.status();
    let body = bounded!(response.text()).unwrap();
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({"id": id, "errors": []})
    );
}

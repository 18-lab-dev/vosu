//! Overlays opened from a file or under a name vosu does not know look the same
//! as pages of any website. They are answered, but without the values of
//! `password` settings. Every seeded secret starts with `SECRET`.
use super::*;
use serde_json::{Value, json};

const SCHEMA: &str = r#"
[[settings]]
uniqueID = "apiKey"
type = "password"
title = "API key"
value = "SECRET-default"

[[settings]]
uniqueID = "color"
type = "text"
title = "Color"
value = "red"
"#;
const SETTINGS: &str = "/api/counters/settings/vault";

/// Fields drop in order: the daemon is killed before its root is removed.
struct Daemon {
    _child: ChildGuard,
    root: TempDir,
    port: u16,
    dashboard_port: u16,
}

struct Socket {
    stream: tokio::net::TcpStream,
    buffered: Vec<u8>,
}

impl Socket {
    async fn send(&mut self, frame: &str) {
        let frame = masked_frame(1, frame.as_bytes());
        self.stream.write_all(&frame).await.unwrap();
    }

    async fn message(&mut self) -> Value {
        let (_, frame) = read_server_frame(&mut self.stream, &mut self.buffered).await;
        serde_json::from_slice::<Value>(&frame).unwrap()["message"].take()
    }

    async fn settings(&mut self, overlay: &str) -> Value {
        self.send(&format!("getSettings:{overlay}")).await;
        self.message().await
    }
}

impl Daemon {
    async fn start() -> Self {
        let root = TempDir::new().unwrap();
        let config = root.path().join("config/vosu");
        let overlays = root.path().join("static");
        let write = |path: PathBuf, content: &str| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        };
        let (port, dashboard_port) = (available_port(), available_port());
        let text = toml_config(port, &overlays)
            .replace(
                "DASHBOARD_PORT = 0",
                &format!("DASHBOARD_PORT = {dashboard_port}"),
            )
            .replace("localhost,absolute", "localhost,absolute,stream-pc.lan");
        write(config.join("vosu.toml"), &text);
        let settings = config.join("settings");
        for (path, content) in [
            ("vault/index.html", "<title>Vault</title>"),
            ("vault/settings.schema.toml", SCHEMA),
            // Files from older versions that still lie in the overlay's folder.
            (
                "vault/settings.json",
                r#"[{"uniqueID":"apiKey","value":"SECRET"}]"#,
            ),
            ("vault/settings.values.json", r#"{"apiKey":"SECRET"}"#),
            ("vault/settings.toml", "apiKey = \"SECRET\"\n"),
            ("broken/index.html", "<title>Broken</title>"),
            // The parse error quotes the line it stops at.
            (
                "broken/settings.schema.toml",
                "[[settings]]\nvalue = \"SECRET\n",
            ),
            // No declared types: any text may be a password.
            ("native/settings.toml", "apiKey = \"SECRET\"\nsize = 3\n"),
        ] {
            write(overlays.join(path), content);
        }
        for (path, color) in [("", "blue"), ("profiles/stream/", "green")] {
            write(
                settings.join(format!("{path}vault.settings.values.toml")),
                &format!("apiKey = \"SECRET-saved\"\ncolor = \"{color}\"\nleftover = \"SECRET\"\n"),
            );
        }
        write(
            settings.join("profiles.json"),
            r#"{"active":"default","profiles":["default","stream"]}"#,
        );
        let log = fs::File::create_new(root.path().join("daemon.log")).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_vosu"))
            .arg("--update=false")
            .env("XDG_CONFIG_HOME", root.path().join("config"))
            .env("XDG_DATA_HOME", root.path().join("data"))
            .env("XDG_CACHE_HOME", root.path().join("cache"))
            .env("XDG_RUNTIME_DIR", root.path().join("runtime"))
            .env("VOSU_PROCESS_EVENTS", "poll")
            .env("HOME", root.path())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        let daemon = Self {
            _child: ChildGuard(Some(child)),
            root,
            port,
            dashboard_port,
        };
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        wait_get(&client, &format!("http://127.0.0.1:{port}/vault/")).await;
        daemon
    }

    /// One raw request, so that `Host` and the request target are exactly these.
    async fn raw(&self, port: u16, line: &str, headers: &str, body: &str) -> (u16, String) {
        let exchange = async {
            let mut stream = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                .await
                .unwrap();
            let length = body.len();
            let request = format!(
                "{line}\r\n{headers}Content-Length: {length}\r\nConnection: close\r\n\r\n{body}"
            );
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut answer = Vec::new();
            stream.read_to_end(&mut answer).await.unwrap();
            String::from_utf8_lossy(&answer).into_owned()
        };
        let answer = tokio::time::timeout(Duration::from_secs(10), exchange)
            .await
            .unwrap();
        (answer.split(' ').nth(1).unwrap().parse().unwrap(), answer)
    }

    async fn get(&self, path: &str, headers: &str) -> (u16, String) {
        self.raw(self.port, &format!("GET {path} HTTP/1.1"), headers, "")
            .await
    }

    async fn socket(&self, overlay: &str, origin: Option<&str>, more: &str) -> Socket {
        let path = format!("/websocket/commands?l={overlay}");
        let (stream, buffered) =
            websocket_connect_with_authorization(self.port, &path, origin, more, 101).await;
        Socket { stream, buffered }
    }

    fn broker_token(&self) -> String {
        let path = self.root.path().join("runtime/vosu/broker.json");
        let credential: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        credential["token"].as_str().unwrap().to_owned()
    }

    /// The warnings about unknown names so far.
    fn warnings(&self) -> Vec<String> {
        fs::read_to_string(self.root.path().join("daemon.log"))
            .unwrap()
            .lines()
            .filter(|line| line.contains("ALLOWED_IPS"))
            .map(str::to_owned)
            .collect()
    }
}

#[tokio::test]
async fn untrusted_reads_get_no_password_values() {
    let daemon = Daemon::start().await;
    let port = daemon.port;
    let own = format!("Host: 127.0.0.1:{port}\r\n");
    let unknown = format!("Host: evil.example:{port}\r\n");
    for headers in [
        format!("{own}Origin: null\r\n"),
        format!("{own}Referer: null\r\n"),
        unknown.clone(),
        format!("Host: EVIL.example.:{port}\r\n"),
        format!("Host: localhost.evil.example:{port}\r\n"),
        format!("Host: evil.example@127.0.0.1:{port}\r\n"),
        "Host: \r\n".to_owned(),
        // Which of two names counts is anybody's guess.
        format!("{own}{unknown}"),
        format!("{unknown}{own}"),
        format!("{unknown}X-Forwarded-Host: 127.0.0.1:{port}\r\n"),
    ] {
        for (query, color) in [("", "blue"), ("?profile=stream", "green")] {
            let (status, answer) = daemon.get(&format!("{SETTINGS}{query}"), &headers).await;
            assert_eq!(status, 200, "{headers}");
            assert!(answer.contains(color), "{headers}: {answer}");
            assert!(!answer.contains("SECRET"), "{headers}: {answer}");
        }
        for overlay in ["broken", "native"] {
            let path = format!("/api/counters/settings/{overlay}");
            let (status, answer) = daemon.get(&path, &headers).await;
            assert_eq!(status, 200, "{headers}");
            assert!(!answer.contains("SECRET"), "{headers}: {answer}");
        }
        for file in [
            "settings.json",
            "settings.toml",
            "settings.values.json",
            "settings.schema.toml",
            "SETTINGS.toml",
            "%73ettings.toml",
        ] {
            let (status, _) = daemon.get(&format!("/vault/{file}"), &headers).await;
            assert_eq!(status, 404, "{headers}{file}");
        }
        // No error may quote a file: the cards of `/api/counters/search/` do.
        for path in [
            "/api/counters/search/",
            "/api/counters/search/broken",
            "/api/counters/search/?source=available",
            "/api/counters/details/broken",
            "/api/counters/profiles",
            "/broken/",
            "/broken/missing",
            "/tools/_host/v1/overlays",
        ] {
            let (_, answer) = daemon.get(path, &headers).await;
            assert!(!answer.contains("SECRET"), "{headers}{path}: {answer}");
        }
        // Overlays themselves still open.
        assert_eq!(daemon.get("/vault/", &headers).await.0, 200, "{headers}");
    }
    // Another name of the same file, as Windows' short names are.
    let folder = daemon.root.path().join("static/vault");
    std::os::unix::fs::symlink("settings.toml", folder.join("other.txt")).unwrap();
    assert_eq!(daemon.get("/vault/other.txt", &unknown).await.0, 404);
    // The request line may name a host as well.
    let target = format!("http://evil.example:{port}{SETTINGS}");
    let (status, answer) = daemon.get(&target, &own).await;
    assert_eq!(status, 200);
    assert!(!answer.contains("SECRET"), "{answer}");

    let search = "/api/counters/search/broken";
    assert_eq!(daemon.get(search, &unknown).await.0, 404);
    let (status, answer) = daemon.get(search, &own).await;
    assert_eq!(status, 200);
    assert!(answer.contains("read this overlay"), "{answer}");
    // A damaged list of profiles is quoted by its parser, too.
    let profiles = daemon
        .root
        .path()
        .join("config/vosu/settings/profiles.json");
    let saved = fs::read(&profiles).unwrap();
    fs::write(&profiles, r#"{"active":"default","profiles":"SECRET"}"#).unwrap();
    for path in ["/api/counters/profiles", SETTINGS] {
        let (_, answer) = daemon.get(path, &unknown).await;
        assert!(answer.contains("error"), "{path}: {answer}");
        assert!(!answer.contains("SECRET"), "{path}: {answer}");
    }
    fs::write(&profiles, saved).unwrap();

    let named = daemon.warnings();
    let evil = named
        .iter()
        .filter(|line| line.contains("\"evil.example\""));
    assert_eq!(evil.count(), 1, "{named:?}");
    for index in 0..40 {
        let host = format!("Host: name-{index}.example\r\n");
        daemon.get(SETTINGS, &host).await;
    }
    assert_eq!(daemon.warnings().len(), 16);
}

#[tokio::test]
async fn untrusted_sockets_get_no_password_values_in_replies_or_pushes() {
    let daemon = Daemon::start().await;
    let base = format!("http://127.0.0.1:{}", daemon.port);
    let mut opaque = daemon.socket("vault", Some("null"), "").await;
    let mut unknown = daemon.socket("vault", None, "Host: evil.example\r\n").await;
    let mut served = daemon.socket("vault", Some(&base), "").await;
    served
        .send(r#"saveSettings:vault:[{"uniqueID":"apiKey","value":"SECRET-new"},{"uniqueID":"color","value":"pink"}]"#)
        .await;
    for socket in [&mut opaque, &mut unknown] {
        // At once as it was sent, then as it was saved.
        assert_eq!(
            socket.message().await,
            json!([{"uniqueID": "apiKey", "value": ""}, {"uniqueID": "color", "value": "pink"}])
        );
        let saved = json!({"apiKey": "", "color": "pink"});
        assert_eq!(socket.message().await, saved);
        assert_eq!(socket.settings("vault").await, saved);
    }
}

#[tokio::test]
async fn a_page_under_an_unknown_name_writes_nothing_and_reaches_no_dashboard() {
    let daemon = Daemon::start().await;
    let (port, dashboard) = (daemon.port, daemon.dashboard_port);
    let body = r#"[{"uniqueID":"color","value":"stolen"}]"#;
    for origin in [
        format!("Origin: http://evil.example:{port}\r\n"),
        format!("Referer: http://evil.example:{port}/\r\n"),
        "Origin: null\r\n".to_owned(),
        String::new(),
    ] {
        let headers = format!("Host: evil.example:{port}\r\n{origin}");
        for path in [
            SETTINGS,
            "/api/counters/profiles",
            "/api/settingsSave",
            "/api/generateReport",
            "/api/keys",
        ] {
            let line = format!("POST {path} HTTP/1.1");
            let (status, answer) = daemon.raw(port, &line, &headers, body).await;
            assert_eq!(status, 403, "{headers}{path}: {answer}");
        }
        for host in ["evil.example", "localhost.evil.example"] {
            for path in ["/", "/settings", SETTINGS] {
                let line = format!("GET {path} HTTP/1.1");
                let headers = format!("Host: {host}:{dashboard}\r\n{origin}");
                let (status, answer) = daemon.raw(dashboard, &line, &headers, "").await;
                assert_eq!(status, 403, "{headers}{path}: {answer}");
            }
        }
    }
    let same = format!("http://evil.example:{port}");
    websocket_connect_with_authorization(port, "/websocket/commands?l=vault", Some(&same), "", 403)
        .await;
    let own = format!("Host: 127.0.0.1:{port}\r\n");
    assert!(daemon.get(SETTINGS, &own).await.1.contains("blue"));
}

#[tokio::test]
async fn known_pages_and_clients_still_get_password_values() {
    let daemon = Daemon::start().await;
    let port = daemon.port;
    let own = format!("Host: 127.0.0.1:{port}\r\n");
    for headers in [
        own.clone(),
        format!("{own}Origin: http://127.0.0.1:{port}\r\n"),
        format!("{own}Referer: http://127.0.0.1:{port}/vault/\r\n"),
        format!("Host: LocalHost:{port}\r\n"),
        format!("Host: [::1]:{port}\r\n"),
        format!("Host: 192.0.2.7:{port}\r\n"),
        format!("Host: Stream-PC.lan.:{port}\r\n"),
        format!("{own}X-Forwarded-Host: evil.example\r\n"),
    ] {
        let (status, answer) = daemon.get(SETTINGS, &headers).await;
        assert_eq!(status, 200, "{headers}");
        assert!(answer.contains("SECRET-saved"), "{headers}: {answer}");
        // A website that embeds an overlay may share the browser's cache with it.
        assert!(answer.contains("cache-control: no-store"), "{answer}");
    }
    // No browser leaves `Host` out; old programs may.
    let line = format!("GET {SETTINGS} HTTP/1.0");
    let (_, answer) = daemon.raw(port, &line, "", "").await;
    assert!(answer.contains("SECRET-saved"), "{answer}");
    // TOML can be valid JavaScript, which any website may load as a script.
    let (status, answer) = daemon.get("/vault/settings.toml", &own).await;
    assert_eq!(status, 200);
    assert!(
        answer.contains("x-content-type-options: nosniff"),
        "{answer}"
    );
    assert!(answer.contains("cache-control: no-store"), "{answer}");

    let dashboard = format!("http://127.0.0.1:{}", daemon.dashboard_port);
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let page = client.get(&dashboard).send().await.unwrap();
    let page = page.text().await.unwrap();
    let csrf = page.split("\"csrf\":\"").nth(1).unwrap();
    let created: Value = client
        .post(format!("{dashboard}/api/keys"))
        .header("Origin", &dashboard)
        .header("X-Vosu-CSRF", csrf.split('"').next().unwrap())
        .json(&json!({"action": "create", "name": "File", "scopes": ["settings:write"]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let key = created["key"].as_str().unwrap();
    let key = format!("Sec-WebSocket-Protocol: vosu.key, vosu.key.{key}\r\n");
    let token = format!("Authorization: Bearer {}\r\n", daemon.broker_token());
    for (origin, credential) in [
        (None, ""),
        (Some("null"), key.as_str()),
        (Some("null"), token.as_str()),
    ] {
        let mut socket = daemon.socket("vault", origin, credential).await;
        let read = socket.settings("vault").await;
        assert_eq!(read["apiKey"], "SECRET-saved", "{origin:?} {read}");
    }
    assert!(daemon.warnings().is_empty());
}

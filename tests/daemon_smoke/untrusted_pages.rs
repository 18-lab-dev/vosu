//! Any website can send `Origin: null` from a sandboxed frame, or let its own
//! name lead to this computer. Overlays opened from a file or under an unlisted
//! LAN name look the same, so all of these are answered, but without the values
//! of `password` settings. Every seeded secret starts with `SECRET`.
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

/// Fields drop in order: the daemon is killed before its root is removed.
struct Daemon {
    _child: ChildGuard,
    root: TempDir,
    overlays: PathBuf,
    port: u16,
    dashboard_port: u16,
    client: reqwest::Client,
}

/// One command socket and what it has read past the last frame.
struct Socket {
    stream: tokio::net::TcpStream,
    buffered: Vec<u8>,
}

impl Socket {
    async fn send(&mut self, frame: &str) {
        self.stream
            .write_all(&masked_frame(1, frame.as_bytes()))
            .await
            .unwrap();
    }

    async fn reply(&mut self) -> Value {
        let (opcode, frame) = read_server_frame(&mut self.stream, &mut self.buffered).await;
        assert_eq!(opcode, 1, "{}", String::from_utf8_lossy(&frame));
        serde_json::from_slice(&frame).unwrap()
    }

    async fn settings(&mut self, overlay: &str) -> Value {
        self.send(&format!("getSettings:{overlay}")).await;
        let mut reply = self.reply().await;
        assert_eq!(reply["command"], "getSettings");
        reply["message"].take()
    }
}

impl Daemon {
    async fn start() -> Self {
        let root = TempDir::new().unwrap();
        let (mut command, config) = isolated_daemon(root.path());
        let data = if cfg!(windows) {
            config.clone()
        } else {
            smoke_channel().root(root.path().join("data/vosu"))
        };
        let write = |path: PathBuf, content: &str| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        };
        let (port, dashboard_port) = (available_port(), available_port());
        let text = toml_config(port, &data.join("static")).replace(
            "DASHBOARD_PORT = 0",
            &format!("DASHBOARD_PORT = {dashboard_port}"),
        );
        let text = text.replace("localhost,absolute", "localhost,absolute,stream-pc.lan");
        assert!(text.contains("stream-pc.lan"));
        write(config.join("vosu.toml"), &text);

        let overlays = data.join("static");
        let settings = config.join("settings");
        for overlay in ["vault", "broken", "bare", "native"] {
            write(
                overlays.join(overlay).join("index.html"),
                "<title>Overlay</title>",
            );
        }
        let values = |key: &str, color: &str| {
            format!("apiKey = \"{key}\"\ncolor = \"{color}\"\nleftover = \"SECRET-untyped\"\n")
        };
        write(overlays.join("vault/settings.schema.toml"), SCHEMA);
        write(
            settings.join("vault.settings.values.toml"),
            &values("SECRET-saved", "blue"),
        );
        write(
            settings.join("profiles/stream/vault.settings.values.toml"),
            &values("SECRET-stream", "green"),
        );
        write(
            settings.join("profiles.json"),
            r#"{"active":"default","profiles":["default","stream"]}"#,
        );
        // Files from older versions that still lie in the overlay's folder.
        write(
            overlays.join("vault/settings.json"),
            r#"[{"uniqueID":"apiKey","type":"password","value":"SECRET-raw"}]"#,
        );
        write(
            overlays.join("vault/settings.values.json"),
            r#"{"apiKey":"SECRET-raw"}"#,
        );
        write(
            overlays.join("vault/settings.toml"),
            "apiKey = \"SECRET-raw\"\n",
        );
        // The parse error quotes the line it stops at.
        write(
            overlays.join("broken/settings.schema.toml"),
            "[[settings]]\nuniqueID = \"apiKey\"\ntype = \"password\"\nvalue = \"SECRET-broken\n",
        );
        for overlay in ["broken", "bare"] {
            write(
                settings.join(format!("{overlay}.settings.values.toml")),
                "apiKey = \"SECRET-saved\"\n",
            );
        }
        write(
            overlays.join("native/settings.toml"),
            "apiKey = \"SECRET-native\"\nsize = 3\n",
        );

        let log = fs::File::create_new(root.path().join("daemon.log")).unwrap();
        command.stdout(log.try_clone().unwrap()).stderr(log);
        let child = ChildGuard(Some(command.spawn().unwrap()));
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        let daemon = Self {
            _child: child,
            root,
            overlays,
            port,
            dashboard_port,
            client,
        };
        bounded!(wait_get(
            &daemon.client,
            &format!("{}/vault/", daemon.base())
        ));
        daemon
    }

    fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn broker_token(&self) -> String {
        let parent = if cfg!(windows) {
            "local/vosu"
        } else {
            "runtime/vosu"
        };
        let path = smoke_channel()
            .root(self.root.path().join(parent))
            .join("broker.json");
        let credential: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        credential["token"].as_str().unwrap().to_owned()
    }

    async fn get(&self, path: &str, header: Option<(&str, &str)>) -> reqwest::Response {
        let mut request = self.client.get(format!("{}{path}", self.base()));
        if let Some((name, value)) = header {
            request = request.header(name, value);
        }
        bounded!(request.send()).unwrap()
    }

    async fn settings(&self, path: &str, header: Option<(&str, &str)>) -> Value {
        let response = self
            .get(&format!("/api/counters/settings/{path}"), header)
            .await;
        assert_eq!(response.status(), 200);
        // A website that embeds an overlay may share the browser's cache with it.
        assert_eq!(response.headers()["cache-control"], "no-store");
        bounded!(response.json()).unwrap()
    }

    /// One raw request, so that `Host` and the request target are exactly these.
    async fn raw(&self, port: u16, head: &str) -> (u16, String) {
        let mut stream = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        stream
            .write_all(format!("{head}Connection: close\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut answer = Vec::new();
        bounded!(stream.read_to_end(&mut answer)).unwrap();
        let answer = String::from_utf8(answer).unwrap();
        let status = answer.split(' ').nth(1).unwrap().parse().unwrap();
        (status, answer)
    }

    /// `GET /api/counters/settings/vault` with these header lines. Whether the
    /// saved password is in the answer.
    async fn reads_password(&self, headers: &str) -> bool {
        const PATH: &str = "/api/counters/settings/vault";
        let head = format!("GET {PATH} HTTP/1.1\r\n{headers}");
        let (status, answer) = self.raw(self.port, &head).await;
        assert_eq!(status, 200, "{headers}: {answer}");
        assert!(answer.contains("blue"), "{headers}: {answer}");
        answer.contains("SECRET")
    }

    async fn socket(&self, overlay: &str, origin: Option<&str>, authorization: &str) -> Socket {
        let (stream, buffered) = websocket_connect_with_authorization(
            self.port,
            &format!("/websocket/commands?l={overlay}"),
            origin,
            authorization,
            101,
        )
        .await;
        Socket { stream, buffered }
    }
}

const NULL: Option<(&str, &str)> = Some(("Origin", "null"));

#[tokio::test]
async fn opaque_http_reads_get_no_password_values_in_any_profile() {
    let daemon = Daemon::start().await;
    for (path, color) in [
        ("vault", "blue"),
        ("vault?profile=default", "blue"),
        ("vault?profile=stream", "green"),
    ] {
        for header in [NULL, Some(("Referer", "null"))] {
            let read = daemon.settings(path, header).await;
            assert!(!read.to_string().contains("SECRET"), "{path}: {read}");
            // An overlay sees what it sees before the user enters a password.
            assert_eq!(
                read["values"],
                json!({"apiKey": "", "color": color}),
                "{path}"
            );
            assert_eq!(read["settings"][0]["type"], "password");
            assert_eq!(read["settings"][0]["value"], "");
            assert_eq!(read["settings"][1]["value"], "red");
        }
    }
}

#[tokio::test]
async fn opaque_sockets_get_no_password_values_in_replies_or_pushes() {
    let daemon = Daemon::start().await;
    const PINNED: &str = "/@vosu-profile/stream/vault";
    let mut live = daemon.socket("vault", Some("null"), "").await;
    let mut pinned = daemon.socket(PINNED, Some("null"), "").await;
    assert_eq!(
        live.settings("vault").await,
        json!({"apiKey": "", "color": "blue"})
    );
    assert_eq!(
        pinned.settings(PINNED).await,
        json!({"apiKey": "", "color": "green"})
    );

    // An overlay vosu serves saves: the change is pushed at once as it was
    // sent, then as the saved settings.
    let base = daemon.base();
    let mut served = daemon.socket("vault", Some(&base), "").await;
    served
        .send(r#"saveSettings:vault:[{"uniqueID":"apiKey","value":"SECRET-new"},{"uniqueID":"color","value":"pink"}]"#)
        .await;
    let update = live.reply().await;
    assert_eq!(update["command"], "updateSettings", "{update}");
    assert_eq!(
        update["message"],
        json!([{"uniqueID": "apiKey", "value": ""}, {"uniqueID": "color", "value": "pink"}])
    );
    let saved = live.reply().await;
    assert_eq!(
        saved["message"],
        json!({"apiKey": "", "color": "pink"}),
        "{saved}"
    );

    // The same through HTTP, for the pinned profile and for a profile change.
    let token = daemon.broker_token();
    let post = |path: &str, body: Value| {
        daemon
            .client
            .post(format!("{base}{path}"))
            .bearer_auth(&token)
            .json(&body)
            .send()
    };
    let response = bounded!(post(
        "/api/counters/settings/vault?profile=stream",
        json!([{"uniqueID": "apiKey", "value": "SECRET-http"}])
    ))
    .unwrap();
    assert_eq!(response.status(), 200);
    let push = pinned.reply().await;
    assert_eq!(
        push["message"],
        json!({"apiKey": "", "color": "green"}),
        "{push}"
    );
    let response = bounded!(post(
        "/api/counters/profiles",
        json!({"action": "activate", "name": "stream"})
    ))
    .unwrap();
    assert_eq!(response.status(), 200);
    let push = live.reply().await;
    assert_eq!(
        push["message"],
        json!({"apiKey": "", "color": "green"}),
        "{push}"
    );
}

#[tokio::test]
async fn opaque_reads_of_settings_without_a_usable_type_get_no_text() {
    let daemon = Daemon::start().await;
    for overlay in ["broken", "bare", "native"] {
        let read = daemon.settings(overlay, NULL).await;
        assert!(!read.to_string().contains("SECRET"), "{overlay}: {read}");
        let socket = daemon
            .socket(overlay, Some("null"), "")
            .await
            .settings(overlay)
            .await;
        assert!(
            !socket.to_string().contains("SECRET"),
            "{overlay}: {socket}"
        );
    }
    assert_eq!(daemon.settings("bare", NULL).await["values"], json!({}));
    assert_eq!(
        daemon.settings("native", NULL).await["values"],
        json!({"size": 3})
    );
    // Neither do the errors of other routes quote a file.
    let config = smoke_channel().root(daemon.root.path().join("config/vosu"));
    let config = if cfg!(windows) {
        daemon.overlays.parent().unwrap().to_owned()
    } else {
        config
    };
    let profiles = config.join("settings/profiles.json");
    let saved = fs::read(&profiles).unwrap();
    fs::write(&profiles, r#"{"active":"default","profiles":"SECRET"}"#).unwrap();
    for path in ["/api/counters/profiles", "/api/counters/settings/vault"] {
        let read = bounded!(daemon.get(path, NULL).await.text()).unwrap();
        assert!(read.contains("error"), "{path}: {read}");
        assert!(!read.contains("SECRET"), "{path}: {read}");
    }
    fs::write(&profiles, saved).unwrap();
    for path in [
        "/api/counters/search/",
        "/api/counters/search/broken",
        "/broken/",
        "/api/counters/details/broken",
    ] {
        let read = bounded!(daemon.get(path, NULL).await.text()).unwrap();
        assert!(!read.contains("SECRET"), "{path}: {read}");
    }
    // Everybody else still learns what is wrong with the file.
    let error = daemon.settings("broken", None).await;
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("settings.schema.toml")
    );
}

#[tokio::test]
async fn opaque_reads_get_no_settings_files_from_an_overlay_folder() {
    let daemon = Daemon::start().await;
    for file in [
        "settings.json",
        "settings.toml",
        "settings.values.json",
        "settings.schema.toml",
    ] {
        for path in [
            format!("/vault/{file}"),
            format!("/vault//{file}"),
            format!("/vault/%2e/{file}"),
            format!("/vault/{}", file.replace('t', "%74")),
            format!("/vault/{}", file.to_uppercase()),
            format!("/vault/{file}%2f"),
            format!("/vault/{file}%2f."),
            format!("/vault/{file}%2F%2e"),
            format!("/vault/{file}%2f%2f"),
            format!("/vault/{file}/."),
            format!("/vault/{file}%5c"),
            format!("/vault/{file}%5c."),
            format!("/vault/{file}%252f"),
            format!("/vault%2f{file}"),
            format!("/vault%5c{file}"),
            format!("/%2e%2fvault%2f%2e%2f{file}"),
        ] {
            let opaque = daemon.get(&path, NULL).await;
            assert_eq!(opaque.status(), 404, "{path}");
            // A <script> tag on any website needs no Origin.
            let script = daemon.get(&path, None).await;
            let sniffed = script.headers().get("x-content-type-options").is_none();
            let body = bounded!(script.text()).unwrap();
            assert!(!(sniffed && body.contains("SECRET")), "{path}: {body}");
        }
        let path = format!("/vault/{file}");
        let ranged = bounded!(
            daemon
                .client
                .get(format!("{}{path}", daemon.base()))
                .header("Origin", "null")
                .header("Range", "bytes=0-9")
                .send()
        )
        .unwrap();
        assert_eq!(ranged.status(), 404, "{path}");
        let plain = daemon.get(&path, None).await;
        assert_eq!(plain.status(), 200, "{path}");
        assert_eq!(plain.headers()["cache-control"], "no-store", "{path}");
        // TOML can be valid JavaScript, and a <script> tag on any website
        // sends neither an Origin nor, if it wants, a Referer.
        if file.ends_with(".toml") {
            assert_eq!(
                plain.headers()["x-content-type-options"],
                "nosniff",
                "{path}"
            );
        }
        assert!(bounded!(plain.text()).unwrap().contains("SECRET"));
    }
    // Another name of the same file, as Windows' short names are. It must not be
    // one that Windows itself gives to a file here.
    let folder = daemon.overlays.join("vault");
    fs::hard_link(folder.join("settings.toml"), folder.join("LINKED~1.TOM")).unwrap();
    let path = "/vault/LINKED~1.TOM";
    assert_eq!(daemon.get(path, NULL).await.status(), 404);
    let plain = daemon.get(path, None).await;
    assert_eq!(plain.headers()["x-content-type-options"], "nosniff");
    // The rest of the overlay stays readable.
    fs::write(folder.join("data.json"), "{}").unwrap();
    for path in ["/vault/", "/vault/data.json"] {
        assert_eq!(daemon.get(path, NULL).await.status(), 200, "{path}");
    }
}

/// The short name Windows gave to `path`, if the drive has short names.
#[cfg(windows)]
fn short_name(path: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
    let wide = path.as_os_str().encode_wide().chain(Some(0));
    let wide = wide.collect::<Vec<_>>();
    let mut short = [0_u16; 1024];
    // SAFETY: `wide` ends with NUL, and the length is that of `short`.
    let length =
        unsafe { GetShortPathNameW(wide.as_ptr(), short.as_mut_ptr(), short.len() as u32) };
    let short = String::from_utf16(&short[..length as usize]).ok()?;
    let name = short.rsplit('\\').next()?.to_owned();
    (!name.is_empty() && !name.eq_ignore_ascii_case(path.file_name()?.to_str()?)).then_some(name)
}

/// Windows can open one file under many names. The real daemon opens the files
/// here, so this shows on each system which names lead to one.
#[tokio::test]
async fn settings_files_stay_protected_under_every_name_the_filesystem_accepts() {
    let daemon = Daemon::start().await;
    let host = format!("Host: 127.0.0.1:{}\r\n", daemon.port);
    for file in [
        "settings.json",
        "settings.toml",
        "settings.values.json",
        "settings.schema.toml",
    ] {
        let suffixes = [
            "",
            "::$DATA",
            ":x",
            ":$DATA",
            "::$data",
            "%3A%3A$DATA",
            ".",
            "%20",
            "%20.",
            "..",
            "%2f",
            "%2f.",
            "%5c",
            "%5c.",
        ];
        let mut names = suffixes.map(|suffix| format!("{file}{suffix}")).to_vec();
        names.extend([
            file.to_uppercase(),
            format!(".%5c{file}"),
            format!("%2f{file}"),
        ]);
        #[cfg(windows)]
        match short_name(&daemon.overlays.join("vault").join(file)) {
            Some(short) => names.push(short),
            None => eprintln!("{file}: this drive has no 8.3 names, so none was tested"),
        }
        for name in names {
            let line = format!("GET /vault/{name} HTTP/1.1\r\n{host}");
            let opaque = format!("{line}Origin: null\r\n");
            let (status, answer) = daemon.raw(daemon.port, &opaque).await;
            assert_eq!(status, 404, "{name}: {answer}");
            let (_, answer) = daemon.raw(daemon.port, &line).await;
            let served = answer.contains("SECRET");
            let nosniff = answer.contains("x-content-type-options: nosniff");
            assert!(!served || nosniff, "{name}: {answer}");
            assert!(served || name != file, "{name} is not served at all");
        }
    }
}

#[tokio::test]
async fn overlays_native_clients_and_keys_still_get_password_values() {
    let daemon = Daemon::start().await;
    let base = daemon.base();
    let referer = format!("{base}/vault/");
    for header in [
        None,
        Some(("Origin", base.as_str())),
        Some(("Referer", referer.as_str())),
    ] {
        let read = daemon.settings("vault", header).await;
        assert_eq!(read["values"]["apiKey"], "SECRET-saved", "{header:?}");
        assert_eq!(read["values"]["leftover"], "SECRET-untyped", "{header:?}");
        assert_eq!(read["settings"][0]["value"], "SECRET-default", "{header:?}");
    }

    let dashboard = format!("http://127.0.0.1:{}", daemon.dashboard_port);
    let page = bounded!(daemon.client.get(format!("{dashboard}/")).send()).unwrap();
    let page = bounded!(page.text()).unwrap();
    let csrf = page
        .split_once("\"csrf\":\"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .unwrap()
        .0;
    let created = bounded!(
        daemon
            .client
            .post(format!("{dashboard}/api/keys"))
            .header("Origin", &dashboard)
            .header("X-Vosu-CSRF", csrf)
            .json(
                &json!({"action": "create", "name": "File overlay", "scopes": ["settings:write"]})
            )
            .send()
    )
    .unwrap();
    let created: Value = bounded!(created.json()).unwrap();
    let key = created["key"].as_str().unwrap();
    let token = daemon.broker_token();
    for (origin, authorization) in [
        (None, String::new()),
        (Some(base.as_str()), String::new()),
        (
            Some("null"),
            format!("Sec-WebSocket-Protocol: vosu.key, vosu.key.{key}\r\n"),
        ),
        (None, format!("Authorization: Bearer {token}\r\n")),
        (Some("null"), format!("Authorization: Bearer {token}\r\n")),
    ] {
        let mut socket = daemon.socket("vault", origin, &authorization).await;
        let read = socket.settings("vault").await;
        assert_eq!(read["apiKey"], "SECRET-saved", "{origin:?} {read}");
        assert_eq!(read["color"], "blue");
    }
}

/// With DNS rebinding a website's own name leads to this computer. The browser
/// then sends no `Origin` with reads, and `Origin` and `Host` agree on writes.
#[tokio::test]
async fn an_unknown_host_name_reads_no_password_values() {
    let daemon = Daemon::start().await;
    let port = daemon.port;
    for host in [
        format!("evil.example:{port}"),
        "evil.example".to_owned(),
        format!("EVIL.example.:{port}"),
        format!("127.0.0.1.evil.example:{port}"),
        format!("localhost.evil.example:{port}"),
        format!("evil.example@127.0.0.1:{port}"),
        String::new(),
    ] {
        let read = daemon.reads_password(&format!("Host: {host}\r\n")).await;
        assert!(!read, "Host: {host}");
    }
    for headers in [
        // Which of two names counts is anybody's guess.
        format!("Host: 127.0.0.1:{port}\r\nHost: evil.example:{port}\r\n"),
        format!("Host: evil.example:{port}\r\nHost: 127.0.0.1:{port}\r\n"),
        format!("Host: evil.example:{port}\r\nX-Forwarded-Host: 127.0.0.1:{port}\r\n"),
        format!("Host: evil.example:{port}\r\nForwarded: host=127.0.0.1\r\n"),
    ] {
        assert!(!daemon.reads_password(&headers).await, "{headers}");
    }
    let host = format!("Host: 127.0.0.1:{port}\r\n");
    let target = format!("http://evil.example:{port}/api/counters/settings/vault");
    let (status, answer) = daemon
        .raw(port, &format!("GET {target} HTTP/1.1\r\n{host}"))
        .await;
    assert_eq!(status, 200);
    assert!(!answer.contains("SECRET"), "{answer}");
    let (status, _) = daemon
        .raw(
            port,
            &format!("GET /vault/settings.toml HTTP/1.1\r\nHost: evil.example:{port}\r\n"),
        )
        .await;
    assert_eq!(status, 404);
    // Overlays and game data still work under a name nobody listed.
    for (path, expected) in [
        ("/vault/", 200),
        ("/json/v2", 500),
        ("/api/v1/sessions", 200),
    ] {
        let (status, _) = daemon
            .raw(
                port,
                &format!("GET {path} HTTP/1.1\r\nHost: evil.example:{port}\r\n"),
            )
            .await;
        assert_eq!(status, expected, "{path}");
    }

    let log = || fs::read_to_string(daemon.root.path().join("daemon.log")).unwrap();
    let warnings = |name: &str| {
        log()
            .lines()
            .filter(|line| line.contains(&format!("\"{name}\"")) && line.contains("ALLOWED_IPS"))
            .count()
    };
    assert_eq!(warnings("evil.example"), 1, "{}", log());
    for index in 0..40 {
        daemon
            .reads_password(&format!("Host: name-{index}.example\r\n"))
            .await;
    }
    let named = log()
        .lines()
        .filter(|line| line.contains("ALLOWED_IPS"))
        .count();
    assert!(named <= 17, "{named} warnings");
}

#[tokio::test]
async fn an_unknown_host_name_writes_nothing_and_reaches_no_dashboard() {
    let daemon = Daemon::start().await;
    let (port, dashboard) = (daemon.port, daemon.dashboard_port);
    let body = r#"[{"uniqueID":"color","value":"stolen"}]"#;
    let length = body.len();
    let refused = [401, 403, 404];
    // The page's own origin, the one a `no-referrer` page may send, and none.
    for origin in [
        format!("Origin: http://evil.example:{port}\r\n"),
        format!("Referer: http://evil.example:{port}/\r\n"),
        "Origin: null\r\n".to_owned(),
        String::new(),
    ] {
        let headers = format!("Host: evil.example:{port}\r\n{origin}");
        for (method, path) in [
            ("POST", "/api/counters/settings/vault"),
            ("POST", "/api/counters/profiles"),
            ("POST", "/api/settingsSave"),
            ("POST", "/api/generateReport"),
            ("GET", "/api/keys"),
            ("POST", "/api/v1/actions/vosu.osu.anything"),
            ("GET", "/api/v1/jobs/anything"),
            ("DELETE", "/api/v1/jobs/anything"),
        ] {
            for credential in ["", "Authorization: Bearer 0123\r\n"] {
                let head = format!(
                    "{method} {path} HTTP/1.1\r\n{headers}{credential}Content-Length: {length}\r\nX-Vosu-CSRF: 0\r\n"
                );
                let head = format!("{head}Connection: close\r\n\r\n{body}");
                let mut stream = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                    .await
                    .unwrap();
                stream.write_all(head.as_bytes()).await.unwrap();
                let mut answer = Vec::new();
                bounded!(stream.read_to_end(&mut answer)).unwrap();
                let answer = String::from_utf8_lossy(&answer);
                let status: u16 = answer.split(' ').nth(1).unwrap().parse().unwrap();
                assert!(
                    refused.contains(&status),
                    "{headers}{method} {path}: {answer}"
                );
            }
        }
        // A command socket that opens at all must not save.
        let upgrade = "Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n";
        let mut stream = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        let head = format!(
            "GET /websocket/commands?l=vault HTTP/1.1\r\n{headers}Connection: Upgrade\r\n{upgrade}\r\n"
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        stream
            .write_all(&masked_frame(
                1,
                format!("saveSettings:vault:{body}").as_bytes(),
            ))
            .await
            .unwrap();
        let mut answer = [0; 12];
        bounded!(stream.read_exact(&mut answer)).unwrap();
        let expected = if origin.contains("evil") {
            "403"
        } else {
            "101"
        };
        assert_eq!(&answer[9..], expected.as_bytes(), "{origin}");
        // Nothing of the dashboard answers, its page with the token least of all.
        for path in [
            "/",
            "/settings",
            "/api/settings",
            "/api/counters/settings/vault",
            "/api/dashboard",
        ] {
            for host in ["evil.example", "localhost.evil.example", "localhost."] {
                let origin = origin.replace(&port.to_string(), &dashboard.to_string());
                let (status, answer) = daemon
                    .raw(
                        dashboard,
                        &format!("GET {path} HTTP/1.1\r\nHost: {host}:{dashboard}\r\n{origin}"),
                    )
                    .await;
                assert_eq!(status, 403, "{host} {path}: {answer}");
                assert!(!answer.contains("csrf"));
            }
        }
    }
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(
        daemon.settings("vault", None).await["values"]["color"],
        "blue"
    );
}

#[tokio::test]
async fn addresses_localhost_and_listed_names_still_read_password_values() {
    let daemon = Daemon::start().await;
    let port = daemon.port;
    for host in [
        format!("127.0.0.1:{port}"),
        "127.0.0.1".to_owned(),
        format!("LocalHost:{port}"),
        format!("localhost.:{port}"),
        format!("[::1]:{port}"),
        "[::1]".to_owned(),
        format!("192.0.2.7:{port}"),
        format!("stream-pc.lan:{port}"),
        format!("Stream-PC.lan.:{port}"),
    ] {
        let read = daemon.reads_password(&format!("Host: {host}\r\n")).await;
        assert!(read, "Host: {host}");
    }
    // Forwarded names are not looked at, in either direction.
    let headers = format!("Host: 127.0.0.1:{port}\r\nX-Forwarded-Host: evil.example\r\n");
    assert!(daemon.reads_password(&headers).await);
    // No browser leaves `Host` out; old native clients may.
    let path = "/api/counters/settings/vault";
    let (status, answer) = daemon.raw(port, &format!("GET {path} HTTP/1.0\r\n")).await;
    assert_eq!(status, 200);
    assert!(answer.contains("SECRET-saved"), "{answer}");
    let log = fs::read_to_string(daemon.root.path().join("daemon.log")).unwrap();
    assert!(!log.contains("ALLOWED_IPS"), "{log}");
}

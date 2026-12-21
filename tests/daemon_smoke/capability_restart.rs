//! ADR 0028 against the real executable: the apply request `vosu --setup`
//! sends re-executes the running daemon in place. CI cannot grant file
//! capabilities, so the test-harness probe (`VOSU_TEST_CAPABILITIES`)
//! reports a grant this process lacks; everything after that decision (the
//! orderly shutdown, the listener hand-off, the exec and the next image's
//! startup) is the production path. Discovery is isolated, so no real game
//! process is ever read.
use super::*;

async fn control(socket: &Path, command: &str) -> std::io::Result<serde_json::Value> {
    let mut stream = tokio::net::UnixStream::connect(socket).await?;
    stream.write_all(format!("{command}\n").as_bytes()).await?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await?;
    Ok(serde_json::from_str(&answer).unwrap())
}

async fn wait_for_generation(socket: &Path, generation: u64) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(status) = control(socket, "status").await
            && status["generation"] == generation
        {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "control socket never reported generation {generation}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn apply_request_restarts_the_daemon_in_place_without_refusing_connections() {
    let root = TempDir::new().unwrap();
    let (mut command, config_dir) = isolated_daemon(root.path());
    fs::create_dir_all(&config_dir).unwrap();
    let port = available_port();
    let dashboard_port = available_port();
    fs::write(
        config_dir.join("vosu.toml"),
        toml_config(port, &root.path().join("static")).replace(
            "DASHBOARD_PORT = 0",
            &format!("DASHBOARD_PORT = {dashboard_port}"),
        ),
    )
    .unwrap();
    let log_path = root.path().join("daemon.log");
    let log = fs::File::create_new(&log_path).unwrap();
    command
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .env("VOSU_TEST_CAPABILITIES", "grantable");
    let mut child = ChildGuard(Some(command.spawn().unwrap()));
    let pid = child.0.as_ref().unwrap().id();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let base = format!("http://127.0.0.1:{port}");
    let dashboard = format!("http://127.0.0.1:{dashboard_port}");
    bounded!(wait_get(&client, &format!("{base}/json")));
    let socket = smoke_channel()
        .root(root.path().join("runtime/vosu"))
        .join("control.sock");
    let before = bounded!(wait_for_generation(&socket, 0));
    assert_eq!(before["pid"], pid);
    assert_eq!(before["capabilities_effective"], false);
    let (mut websocket, mut buffered) = bounded!(websocket_connect(port, "/websocket/v2", None));

    // Probe both listeners continuously across the restart: a connection
    // attempt may wait in the backlog, but it is never refused.
    let probing = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let probe = {
        let probing = std::sync::Arc::clone(&probing);
        tokio::spawn(async move {
            let mut refused = Vec::new();
            let mut attempts = 0_u32;
            while probing.load(std::sync::atomic::Ordering::Acquire) {
                for target in [port, dashboard_port] {
                    attempts += 1;
                    if let Err(error) =
                        tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, target)).await
                    {
                        refused.push(format!("{target}: {error}"));
                    }
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            (attempts, refused)
        })
    };
    let applied = bounded!(control(&socket, "apply-capabilities")).unwrap();
    assert_eq!(applied["outcome"], "restarting", "{applied}");
    assert_eq!(applied["pid"], pid);

    // The open WebSocket gets an orderly "going away" close to reconnect on.
    let close = loop {
        let (opcode, payload) = read_server_frame(&mut websocket, &mut buffered).await;
        if opcode == 0x8 {
            break payload;
        }
    };
    assert_eq!(&close[..2], &1001_u16.to_be_bytes());

    let after = bounded!(wait_for_generation(&socket, 1));
    probing.store(false, std::sync::atomic::Ordering::Release);
    let (attempts, refused) = bounded!(probe).unwrap();
    assert!(attempts > 2, "the probe ran across the restart");
    assert!(refused.is_empty(), "refused during restart: {refused:?}");
    // Same process (the exec keeps the PID), the same listeners, serving.
    assert_eq!(after["pid"], pid);
    assert!(
        child.0.as_mut().unwrap().try_wait().unwrap().is_none(),
        "the daemon process kept running"
    );
    assert_eq!(
        bounded!(client.get(format!("{base}/api/v1/sessions")).send())
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        bounded!(client.get(format!("{dashboard}/")).send())
            .unwrap()
            .status(),
        200
    );
    let (_reconnected, _) = bounded!(websocket_connect(port, "/websocket/v2", None));
    let log = fs::read_to_string(&log_path).unwrap();
    for line in [
        // The console highlights the product name, so match around it.
        " in place to apply new Linux capabilities\n",
        "Restarted in place to apply new Linux capabilities (restart 1)",
    ] {
        assert!(log.contains(line), "missing {line:?} in:\n{log}");
    }
    assert!(!log.contains("Closed inherited listener"), "{log}");
}

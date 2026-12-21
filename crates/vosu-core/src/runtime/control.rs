//! The running daemon's local control socket (Linux, ADR 0028).
//!
//! `control.sock` sits beside `broker.json` in the user's private runtime
//! directory. It answers exactly two one-line requests from the same user:
//! `status`, and `apply-capabilities`, which `vosu --setup` sends after a
//! grant so the running daemon restarts in place with the new permissions.

use std::{
    io,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

use super::capability_apply::CapabilityApplier;

pub(crate) const APPLY: &str = "apply-capabilities";
pub(crate) const STATUS: &str = "status";
const MAX_REQUEST: u64 = 64;
const MAX_RESPONSE: u64 = 4096;
const IO_TIMEOUT: Duration = Duration::from_secs(2);
/// How long `vosu --setup` waits for an in-place restart to come back.
pub(crate) const RESTART_WAIT: Duration = Duration::from_secs(30);

pub(crate) fn socket_path(paths: &vosu_sys::platform::Paths) -> io::Result<PathBuf> {
    Ok(paths.broker_path()?.with_file_name("control.sock"))
}

pub(crate) struct ControlServer {
    cancel: CancellationToken,
    task: JoinHandle<()>,
    path: PathBuf,
    identity: (u64, u64),
}

impl ControlServer {
    /// Binds `path`, replacing a socket file no live daemon answers on.
    pub(crate) async fn start(
        path: PathBuf,
        applier: Arc<CapabilityApplier>,
        generation: u64,
    ) -> io::Result<Self> {
        let listener = match UnixListener::bind(&path) {
            Ok(listener) => listener,
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                let stale = std::fs::symlink_metadata(&path)?.file_type().is_socket()
                    && UnixStream::connect(&path)
                        .await
                        .is_err_and(|error| error.kind() == io::ErrorKind::ConnectionRefused);
                if !stale {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        format!("{} is in use by another vosu", path.display()),
                    ));
                }
                std::fs::remove_file(&path)?;
                UnixListener::bind(&path)?
            }
            Err(error) => return Err(error),
        };
        let metadata = std::fs::symlink_metadata(&path)?;
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let task = tokio::spawn(async move {
            loop {
                let stream = tokio::select! {
                    _ = stop.cancelled() => break,
                    accepted = listener.accept() => match accepted {
                        Ok((stream, _)) => stream,
                        Err(_) => continue,
                    },
                };
                // One request at a time: each is bounded by IO_TIMEOUT.
                if let Some(trigger) = serve(stream, &applier, generation).await {
                    trigger.fire();
                }
            }
        });
        Ok(Self {
            cancel,
            task,
            path,
            identity: (metadata.dev(), metadata.ino()),
        })
    }

    pub(crate) async fn shutdown(self) {
        self.cancel.cancel();
        let _ = self.task.await;
        // Remove only this server's own socket file, never a successor's.
        if std::fs::symlink_metadata(&self.path)
            .is_ok_and(|metadata| (metadata.dev(), metadata.ino()) == self.identity)
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

async fn serve(
    stream: UnixStream,
    applier: &CapabilityApplier,
    generation: u64,
) -> Option<super::capability_apply::RestartTrigger> {
    let same_user = stream
        .peer_cred()
        .is_ok_and(|peer| peer.uid() == vosu_sys::platform::effective_user_id());
    if !same_user {
        return None;
    }
    let (reader, mut writer) = stream.into_split();
    let mut line = String::new();
    let read = tokio::time::timeout(
        IO_TIMEOUT,
        BufReader::new(tokio::io::AsyncReadExt::take(reader, MAX_REQUEST)).read_line(&mut line),
    )
    .await;
    if !matches!(read, Ok(Ok(_))) {
        return None;
    }
    let pid = std::process::id();
    let (response, trigger) = match line.trim_end() {
        STATUS => (
            json!({
                "pid": pid,
                "generation": generation,
                "capabilities_effective": applier.ptrace_effective(),
            }),
            None,
        ),
        APPLY => {
            let (outcome, trigger) = applier.request();
            (
                json!({
                    "pid": pid,
                    "generation": generation,
                    "outcome": outcome.code(),
                    "message": outcome.message(),
                }),
                trigger,
            )
        }
        _ => (json!({"error": "unknown request"}), None),
    };
    let mut body = response.to_string();
    body.push('\n');
    // The restart starts after the answer is written (or the peer left).
    let _ = tokio::time::timeout(IO_TIMEOUT, writer.write_all(body.as_bytes())).await;
    let _ = writer.shutdown().await;
    trigger
}

/// Sends one request to the daemon listening on `path`.
pub(crate) async fn request(path: &Path, command: &str) -> io::Result<Value> {
    let exchange = async {
        let mut stream = UnixStream::connect(path).await?;
        stream.write_all(format!("{command}\n").as_bytes()).await?;
        let mut line = String::new();
        BufReader::new(tokio::io::AsyncReadExt::take(stream, MAX_RESPONSE))
            .read_line(&mut line)
            .await?;
        serde_json::from_str(&line)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    };
    tokio::time::timeout(IO_TIMEOUT, exchange)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "vosu did not answer"))?
}

/// After `vosu --setup` granted capabilities: asks a running daemon to apply
/// them and describes what happened, one line per step.
pub(crate) async fn apply_to_running_daemon(path: &Path, restart_wait: Duration) -> Vec<String> {
    let response = match request(path, APPLY).await {
        Ok(response) => response,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return vec![
                "No running vosu found. Start vosu (without sudo) to use the new permissions."
                    .into(),
            ];
        }
        Err(error) => {
            return vec![format!(
                "Could not reach the running vosu ({error}); restart vosu to use the new permissions."
            )];
        }
    };
    let pid = response["pid"].as_u64().unwrap_or_default();
    let message = response["message"].as_str().unwrap_or("no answer");
    if response["outcome"] != "restarting" {
        return vec![format!("Running vosu (pid {pid}): {message}.")];
    }
    let generation = response["generation"].as_u64().unwrap_or_default();
    let mut lines = vec![format!(
        "Running vosu (pid {pid}) is restarting in place to use the new permissions."
    )];
    let started = Instant::now();
    while started.elapsed() < restart_wait {
        if let Ok(status) = request(path, STATUS).await
            && status["pid"].as_u64() == Some(pid)
            && status["generation"]
                .as_u64()
                .is_some_and(|next| next > generation)
        {
            let seconds = started.elapsed().as_secs_f64();
            lines.push(if status["capabilities_effective"] == true {
                format!(
                    "vosu (pid {pid}) now reads game memory with the new permissions (restarted in {seconds:.1} s). Overlays and dashboards reconnect on their own."
                )
            } else {
                format!(
                    "vosu (pid {pid}) restarted in {seconds:.1} s but still lacks CAP_SYS_PTRACE; see `vosu logs`."
                )
            });
            return lines;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    lines.push(format!(
        "vosu (pid {pid}) did not come back within {} s; check `vosu logs` or start vosu again.",
        restart_wait.as_secs()
    ));
    lines
}

#[cfg(test)]
mod tests {
    use super::super::capability_apply::{CapabilityProbe, RestartRequest};
    use super::*;
    use vosu_proptest::bounded;
    use vosu_sys::platform::reexec::{
        CAP_SYS_PTRACE, CapabilitySnapshot, FileCapabilities, capability_bit,
    };

    struct Probe {
        effective: u64,
    }

    impl CapabilityProbe for Probe {
        fn snapshot(&self) -> io::Result<CapabilitySnapshot> {
            Ok(CapabilitySnapshot {
                effective: self.effective,
                bounding: u64::MAX,
                file: Some(FileCapabilities {
                    permitted: capability_bit(CAP_SYS_PTRACE),
                    effective: true,
                }),
                ..CapabilitySnapshot::default()
            })
        }
    }

    fn applier(effective: u64, shutdown: &CancellationToken) -> Arc<CapabilityApplier> {
        Arc::new(CapabilityApplier::with_capture(
            Arc::new(Probe { effective }),
            shutdown.clone(),
            Arc::new(RestartRequest::default()),
            Vec::new,
        ))
    }

    #[tokio::test]
    async fn setup_applies_through_an_in_place_restart_and_reports_its_return() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("control.sock");
        let shutdown = CancellationToken::new();
        let first = bounded!(ControlServer::start(path.clone(), applier(0, &shutdown), 0)).unwrap();
        // Stand in for the daemon: once the restart begins, the old image's
        // server goes away and the next image (generation 1, now capable)
        // binds the same path.
        let restarted = {
            let path = path.clone();
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                shutdown.cancelled().await;
                first.shutdown().await;
                tokio::time::sleep(Duration::from_millis(200)).await;
                let next = CancellationToken::new();
                ControlServer::start(path, applier(capability_bit(CAP_SYS_PTRACE), &next), 1)
                    .await
                    .unwrap()
            })
        };
        let lines = bounded!(apply_to_running_daemon(&path, Duration::from_secs(10)));
        let pid = std::process::id();
        assert_eq!(
            lines[0],
            format!("Running vosu (pid {pid}) is restarting in place to use the new permissions.")
        );
        assert!(
            lines[1].starts_with(&format!(
                "vosu (pid {pid}) now reads game memory with the new permissions"
            )),
            "{lines:?}"
        );
        bounded!(bounded!(restarted).unwrap().shutdown());
        assert!(!path.exists(), "the server removes its own socket file");
    }

    #[tokio::test]
    async fn setup_reports_an_absent_or_already_capable_daemon_without_restarting() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("control.sock");
        assert_eq!(
            bounded!(apply_to_running_daemon(&path, Duration::from_secs(1))),
            ["No running vosu found. Start vosu (without sudo) to use the new permissions."]
        );
        let shutdown = CancellationToken::new();
        let capable = applier(capability_bit(CAP_SYS_PTRACE), &shutdown);
        let server = bounded!(ControlServer::start(path.clone(), capable, 3)).unwrap();
        let lines = bounded!(apply_to_running_daemon(&path, Duration::from_secs(1)));
        assert_eq!(
            lines,
            [format!(
                "Running vosu (pid {}): vosu already uses these permissions.",
                std::process::id()
            )]
        );
        assert!(!shutdown.is_cancelled());
        let status = bounded!(request(&path, STATUS)).unwrap();
        assert_eq!(status["generation"], 3);
        assert_eq!(status["capabilities_effective"], true);
        assert_eq!(
            bounded!(request(&path, "reboot")).unwrap()["error"],
            "unknown request"
        );
        bounded!(server.shutdown());
    }

    #[tokio::test]
    async fn a_stale_socket_file_is_replaced_but_a_live_daemon_is_not() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("control.sock");
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
        assert!(path.exists(), "a crashed daemon leaves its socket file");
        let shutdown = CancellationToken::new();
        let server =
            bounded!(ControlServer::start(path.clone(), applier(0, &shutdown), 0)).unwrap();
        let second = bounded!(ControlServer::start(path.clone(), applier(0, &shutdown), 0));
        assert_eq!(
            second.err().map(|error| error.kind()),
            Some(io::ErrorKind::AddrInUse)
        );
        assert!(bounded!(request(&path, STATUS)).is_ok());
        bounded!(server.shutdown());
    }
}

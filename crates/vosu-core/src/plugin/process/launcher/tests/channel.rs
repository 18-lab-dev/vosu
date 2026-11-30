//! A [`ProcessLauncher`] whose children the test plays over a real channel
//! (memfd/eventfd or section/event): core's real supervision, ingress and
//! endpoint, with a scripted process handle, so a real `PluginHost` can be
//! driven frame by frame (M5 B0's host-level broker tests).

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use vosu_plugin_api::{Message, vosu_status};

use super::super::super::channel::Endpoint;
use super::super::super::control::{Create, Ready};
use super::super::super::frame::{FrameHeader, RequestKind, control as op};
use super::super::super::ring::PayloadBuffer;
use super::super::platform::Started;
use super::super::supervision::{self, Start};
use super::{ScriptedProcess, pair};
use crate::plugin::error::HostError;
use crate::plugin::execution::{ProcessEndpoint, ProcessLaunch, ProcessLauncher};

const BOUND: Duration = Duration::from_secs(20);

/// Launches test-played children, each with this `SYNC` budget.
pub(crate) struct ChannelLauncher {
    sync_budget: Duration,
    children: Mutex<VecDeque<ChannelChild>>,
    launched: Condvar,
}

impl ChannelLauncher {
    pub(crate) fn new(sync_budget: Duration) -> Arc<Self> {
        Arc::new(Self {
            sync_budget,
            children: Mutex::new(VecDeque::new()),
            launched: Condvar::new(),
        })
    }

    /// The oldest launched child not yet taken.
    pub(crate) fn take_child(&self) -> ChannelChild {
        let children = self.children.lock().unwrap();
        let (mut children, _) = self
            .launched
            .wait_timeout_while(children, BOUND, |children| children.is_empty())
            .unwrap();
        children
            .pop_front()
            .expect("a child launched within the bound")
    }
}

impl ProcessLauncher for ChannelLauncher {
    fn launch(&self, launch: ProcessLaunch<'_>) -> Result<Arc<dyn ProcessEndpoint>, HostError> {
        let (core, child) = pair();
        let process = Arc::new(ScriptedProcess::default());
        let create = Create {
            generation: 1,
            plugin_id: launch.manifest.id.clone(),
            library: launch.package.library().to_owned(),
            library_sha256: [0; 32],
            concurrent_dispatch: launch.manifest.concurrent_dispatch,
            sync_budget_ms: u32::try_from(self.sync_budget.as_millis()).unwrap(),
            init: vosu_plugin_api::decode(launch.init).unwrap(),
        }
        .encode()
        .unwrap();
        let start = Start {
            generation: 1,
            plugin_id: launch.manifest.id.clone(),
            create,
            deadline: Instant::now() + BOUND,
            ingress: launch.ingress,
            loss: launch.loss,
            sync_budget: self.sync_budget,
            logs: None,
            logger: None,
        };
        let started = Started {
            endpoint: core,
            process: process.clone(),
            stdout: None,
            stderr: None,
        };
        let supervising = std::thread::spawn(move || supervision::start(started, start));
        let mut child = ChannelChild {
            endpoint: child,
            process,
            buffer: PayloadBuffer::new(),
            next_request: 0,
        };
        let (header, _) = child.recv();
        assert_eq!(header.opcode, op::CREATE);
        let ready = Ready {
            generation: 1,
            struct_size: crate::plugin::execution::descriptor::descriptor_minimum() as u32,
            abi_version: 1,
        };
        child
            .endpoint
            .sender
            .send(
                &FrameHeader {
                    opcode: op::READY,
                    flags: 0,
                    correlation: 0,
                },
                &ready.encode(),
            )
            .unwrap();
        let endpoint = supervising
            .join()
            .unwrap()
            .map_err(HostError::ProcessStartupFailed)?;
        self.children.lock().unwrap().push_back(child);
        self.launched.notify_all();
        Ok(endpoint)
    }
}

/// The test's side of one launched child.
pub(crate) struct ChannelChild {
    endpoint: Endpoint,
    process: Arc<ScriptedProcess>,
    buffer: PayloadBuffer,
    next_request: u64,
}

impl ChannelChild {
    /// Sends `payload` as an acknowledged plugin → host frame and returns
    /// its request id, as the child's `send` does.
    pub(crate) fn send_raw(
        &mut self,
        opcode: u32,
        flags: u32,
        correlation: u64,
        payload: &[u8],
    ) -> u64 {
        self.next_request += 1;
        let request = self.next_request;
        let sync = flags & vosu_plugin_api::VOSU_READ_PLAN_SYNC != 0;
        let kind = if sync {
            RequestKind::Sync
        } else {
            RequestKind::Status
        };
        assert!(self.endpoint.ledger.open(request, kind));
        let header = FrameHeader {
            opcode,
            flags,
            correlation,
        };
        self.endpoint
            .sender
            .send_acknowledged(request, &header, payload)
            .unwrap();
        request
    }

    /// [`Self::send_raw`] of `message`'s encoding.
    pub(crate) fn send(&mut self, message: &Message, correlation: u64) -> u64 {
        let payload = message.encode_payload().unwrap();
        self.send_raw(
            message.opcode() as u32,
            message.flags(),
            correlation,
            &payload,
        )
    }

    /// The next frame core wrote, with its payload.
    pub(crate) fn recv(&mut self) -> (FrameHeader, Vec<u8>) {
        let header = self
            .endpoint
            .receiver
            .recv_until(&mut self.buffer, Some(Instant::now() + BOUND))
            .unwrap()
            .expect("core wrote a frame within the bound");
        (header, self.buffer.bytes().to_vec())
    }

    /// The next frame, which must be a `STATUS`: (request, status). The
    /// request is released, as the child's waiter is.
    pub(crate) fn status(&mut self) -> (u64, vosu_status) {
        let (header, payload) = self.recv();
        assert_eq!(
            header.opcode,
            op::STATUS,
            "expected a STATUS, got {header:?}"
        );
        self.endpoint.ledger.close(header.correlation);
        let raw = u32::from_le_bytes(payload[..4].try_into().unwrap());
        (header.correlation, vosu_status::try_from(raw).unwrap())
    }

    /// The next two frames, which must be `REPLY_NEXT` for a request and
    /// its `READ_PLAN_RESULT`: (request, result payload).
    pub(crate) fn sync_reply(&mut self) -> (u64, Vec<u8>) {
        let (header, _) = self.recv();
        assert_eq!(
            header.opcode,
            op::REPLY_NEXT,
            "expected REPLY_NEXT, got {header:?}"
        );
        self.endpoint.ledger.close(header.correlation);
        let (result, payload) = self.recv();
        assert_eq!(
            result.opcode,
            vosu_plugin_api::vosu_opcode::VOSU_OP_READ_PLAN_RESULT as u32
        );
        (header.correlation, payload)
    }

    /// The scripted OS exit of this child.
    pub(crate) fn exit(&self, status: i64) {
        self.process.exit(status);
    }
}

#[cfg(test)]
mod stdio_retire_tests {
    use std::io::Write as _;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::super::super::super::control::Ready;
    use super::super::super::super::frame::{FrameHeader, control as op};
    use super::super::super::super::logs::ProcessLogBuffer;
    use super::super::super::super::ring::PayloadBuffer;
    use super::super::super::platform::Started;
    use super::super::super::supervision::{self, Start};
    use super::super::{ScriptedProcess, pair};
    use crate::identity::PluginInstanceId;
    use crate::plugin::execution::{InstanceLoss, LossState, PluginIngress};
    use crate::plugin::host_services::PluginHostHandler;
    use vosu_plugin_api::{Message, vosu_status};

    struct NoopHandler;
    impl PluginHostHandler for NoopHandler {
        fn handle(
            &self,
            _instance: PluginInstanceId,
            _message: Message,
            _correlation_id: u64,
        ) -> vosu_status {
            vosu_status::VOSU_OK
        }
    }

    fn pipe_file(reader: std::io::PipeReader) -> std::fs::File {
        #[cfg(unix)]
        {
            std::fs::File::from(std::os::fd::OwnedFd::from(reader))
        }
        #[cfg(windows)]
        {
            std::fs::File::from(std::os::windows::io::OwnedHandle::from(reader))
        }
    }

    #[test]
    fn retire_does_not_hang_when_stdio_write_ends_stay_open() {
        let (core, mut child) = pair();
        let process = Arc::new(ScriptedProcess::default());
        let (stdout_r, _stdout_w_held_open) = std::io::pipe().unwrap();
        let (stderr_r, _stderr_w_held_open) = std::io::pipe().unwrap();
        let logs = Arc::new(ProcessLogBuffer::default());
        let id = PluginInstanceId::new(901);
        let handler: Arc<dyn PluginHostHandler> = Arc::new(NoopHandler);
        let start = Start {
            generation: 1,
            plugin_id: "acme.grandchild".into(),
            create: Vec::new(),
            deadline: Instant::now() + Duration::from_secs(5),
            ingress: PluginIngress::new(id, Arc::clone(&handler)),
            loss: InstanceLoss::new(id, LossState::new(), &handler),
            sync_budget: Duration::from_millis(200),
            logs: Some(logs),
            logger: None,
        };
        let started = Started {
            endpoint: core,
            process: process.clone(),
            stdout: Some(pipe_file(stdout_r)),
            stderr: Some(pipe_file(stderr_r)),
        };
        let supervising = std::thread::spawn(move || supervision::start(started, start));
        let mut buffer = PayloadBuffer::new();
        let header = child
            .receiver
            .recv_until(&mut buffer, Some(Instant::now() + Duration::from_secs(5)))
            .unwrap()
            .unwrap();
        assert_eq!(header.opcode, op::CREATE);
        let ready = Ready {
            generation: 1,
            struct_size: crate::plugin::execution::descriptor::descriptor_minimum() as u32,
            abi_version: 1,
        };
        child
            .sender
            .send(
                &FrameHeader {
                    opcode: op::READY,
                    flags: 0,
                    correlation: 0,
                },
                &ready.encode(),
            )
            .unwrap();
        let endpoint = supervising.join().unwrap().expect("child reached READY");

        // Simulate a grandchild process still holding the write ends of stdout/stderr
        // after the plugin host itself exits during destroy/retire.
        process.exit(0);
        let began = Instant::now();
        let _ = endpoint.destroy(Duration::from_millis(200));
        drop(endpoint);
        assert!(
            began.elapsed() < Duration::from_secs(1),
            "retire hung while stdio write ends stayed open: {:?}",
            began.elapsed()
        );
        // Keep the write ends alive past retire() to prove retire did not wait on them.
        drop(_stdout_w_held_open);
        drop(_stderr_w_held_open);
    }

    #[test]
    fn startup_failure_does_not_hang_when_stderr_write_end_stays_open() {
        let (core, _child) = pair();
        let process = Arc::new(ScriptedProcess::default());
        let (stderr_r, mut stderr_w_held_open) = std::io::pipe().unwrap();
        let logs = Arc::new(ProcessLogBuffer::default());
        writeln!(stderr_w_held_open, "dlopen: libboom.so missing").unwrap();
        stderr_w_held_open.flush().unwrap();

        let id = PluginInstanceId::new(902);
        let handler: Arc<dyn PluginHostHandler> = Arc::new(NoopHandler);
        let start = Start {
            generation: 1,
            plugin_id: "acme.crash_grandchild".into(),
            create: Vec::new(),
            deadline: Instant::now() + Duration::from_secs(5),
            ingress: PluginIngress::new(id, Arc::clone(&handler)),
            loss: InstanceLoss::new(id, LossState::new(), &handler),
            sync_budget: Duration::from_millis(200),
            logs: Some(logs),
            logger: None,
        };
        let started = Started {
            endpoint: core,
            process: process.clone(),
            stdout: None,
            stderr: Some(pipe_file(stderr_r)),
        };
        process.exit(1);
        let began = Instant::now();
        let err = supervision::start(started, start)
            .err()
            .expect("exited child must fail startup");
        assert!(
            began.elapsed() < Duration::from_secs(1),
            "startup failure teardown hung while stderr write end stayed open: {:?}",
            began.elapsed()
        );
        assert!(
            err.message.contains("dlopen: libboom.so missing"),
            "expected stderr tail snippet in startup failure, got: {}",
            err.message
        );
        drop(stderr_w_held_open);
    }
}

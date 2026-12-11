//! Connection lifecycle, filter demand and write acknowledgements.
use super::*;

const NORMAL_CLOSE: Outbound = Outbound::Close {
    code: 1000,
    reason: "",
};

impl Connection {
    pub fn id(&self) -> ClientId {
        self.id
    }

    pub fn control_handle(&self) -> ConnectionControl {
        ConnectionControl {
            id: self.id,
            client: Arc::clone(&self.client),
            hub: self.hub.clone(),
        }
    }

    pub fn set_filters(&self, filters: Vec<Filter>) {
        let demand = self.client.demand.lock();
        if let Some(demand) = demand.as_ref()
            && demand.replace_filters(&filters).is_err()
        {
            return;
        }
        self.client.set_filters(filters);
        drop(demand);
        self.hub.rebuild_groups();
        self.hub.wake();
    }

    /// The transport writer must call this after its state send future completes.
    pub fn write_completed(&self) {
        self.hub.write_completed(&self.client);
    }

    pub async fn send_text(&self, bytes: Bytes) -> bool {
        let sent = self.client.send_control(Outbound::Reply(bytes)).await;
        if !sent {
            self.cleanup();
        }
        sent
    }

    /// Enqueues a control reply without waiting; callers on shared workers
    /// must not let one full client queue stall unrelated clients.
    pub fn try_send_text(&self, bytes: Bytes) -> bool {
        self.client.try_send_control(Outbound::Reply(bytes))
    }

    /// Consumes a transport frame. Complete text/binary messages are returned
    /// to the command processor; protocol/control frames are handled here.
    pub async fn receive(&mut self, frame: Inbound) -> Option<Bytes> {
        match frame {
            Inbound::Ping(data) => {
                if !self.client.send_control(Outbound::Pong(data)).await {
                    self.cleanup();
                }
                None
            }
            Inbound::Pong(_) => None,
            Inbound::Close | Inbound::Error => {
                // The transport answers a peer Close itself (and may be
                // unable to write at all after a transport error).
                self.finish(None);
                None
            }
            Inbound::Text { data, finished } => {
                self.start_fragment(FragmentKind::Text, data, finished)
            }
            Inbound::Binary { data, finished } => {
                self.start_fragment(FragmentKind::Binary, data, finished)
            }
            Inbound::Continuation { data, finished } => self.continue_fragment(data, finished),
        }
    }

    /// Initiates a normal WebSocket close, discarding queued application frames.
    pub fn cleanup(&self) {
        self.finish(Some(NORMAL_CLOSE));
    }

    fn finish(&self, terminal: Option<Outbound>) {
        self.hub.finish_client(self.id, &self.client, terminal);
    }

    fn start_fragment(&mut self, kind: FragmentKind, data: Bytes, finished: bool) -> Option<Bytes> {
        if self.fragments.kind.is_some() {
            self.close_with(PROTOCOL_ERROR, "Protocol error");
            return None;
        }
        if data.len() > MAX_FRAME_BYTES {
            self.close_with(MESSAGE_TOO_BIG, "Message too big");
            return None;
        }
        if finished {
            return Some(data);
        }
        self.fragments.kind = Some(kind);
        self.fragments.bytes.extend_from_slice(&data);
        None
    }

    fn continue_fragment(&mut self, data: Bytes, finished: bool) -> Option<Bytes> {
        if self.fragments.kind.is_none() {
            self.close_with(PROTOCOL_ERROR, "Protocol error");
            return None;
        }
        if data.len() > MAX_FRAME_BYTES
            || self.fragments.bytes.len().saturating_add(data.len()) > MAX_MESSAGE_BYTES
        {
            self.close_with(MESSAGE_TOO_BIG, "Message too big");
            return None;
        }
        self.fragments.bytes.extend_from_slice(&data);
        if finished {
            self.fragments.kind = None;
            return Some(Bytes::from(std::mem::take(&mut self.fragments.bytes)));
        }
        None
    }

    fn close_with(&mut self, code: u16, reason: &'static str) {
        self.fragments = Fragments::default();
        self.finish(Some(Outbound::Close { code, reason }));
    }
}

impl ConnectionControl {
    pub fn set_filters(&self, filters: Vec<Filter>) {
        let demand = self.client.demand.lock();
        if let Some(demand) = demand.as_ref()
            && demand.replace_filters(&filters).is_err()
        {
            return;
        }
        self.client.set_filters(filters);
        drop(demand);
        self.hub.rebuild_groups();
        self.hub.wake();
    }

    /// Enqueues a control reply without waiting; a full recipient queue is
    /// reported to the caller so that recipient can be cleaned up.
    pub fn try_send_text(&self, bytes: Bytes) -> bool {
        self.client.try_send_control(Outbound::Reply(bytes))
    }

    /// Initiates a normal WebSocket close, even if the reader is busy.
    pub fn cleanup(&self) {
        self.finish(Some(NORMAL_CLOSE));
    }

    pub(super) fn finish(&self, terminal: Option<Outbound>) {
        self.hub.finish_client(self.id, &self.client, terminal);
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.cleanup();
    }
}

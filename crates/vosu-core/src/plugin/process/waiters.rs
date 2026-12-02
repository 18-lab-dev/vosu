//! The plugin host's status and `SYNC` waiters (`docs/v2/plugin-abi.md`
//! §7.6 "Acknowledged sends", A5.2).
//!
//! A `send` whose status only core can decide holds the producer lock
//! while reserving its waiter and writing `ACK_NEXT` and its frame. The
//! request id (allocated here, strictly increasing and never reused within
//! the generation) is opened in the channel's [`Ledger`], which caps live
//! waiters at [`MAX_REQUESTS`], shared by status and `SYNC` requests.
//! The calling thread releases the producer lock before blocking here.
//!
//! The ring reader completes a waiter:
//!
//! - `STATUS` — [`Waiters::complete_status`] runs the waiter's [`Settle`]
//!   before the waiting thread can observe the status, so local admission
//!   and delivery state already reflect core's answer when `send` returns
//!   and before the reader routes the next frame;
//! - `REPLY_NEXT` and its `READ_PLAN_RESULT` — [`Waiters::complete_result`]
//!   hands the reader's aligned buffer to the waiter and gives the reader a
//!   spare one in exchange, so the result is copied out of the ring exactly
//!   once. The waiting thread dispatches it before `send` returns.
//!
//! A reply naming an id that is not waiting (never issued, or released
//! after a local failure) is discarded and counted, never delivered: ids
//! are never reused, so a late reply cannot satisfy a newer waiter.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use vosu_plugin_api::vosu_status;

use super::admission::Settle;
use super::control::{EXIT_CHANNEL_LOST, EXIT_TRANSPORT_TIMEOUT};
use super::frame::{FrameHeader, Ledger, MAX_REQUESTS, RequestKind};
use super::ring::PayloadBuffer;

/// Core's answer to one acknowledged send.
#[derive(Debug)]
pub(crate) enum Reply {
    Status(vosu_status),
    /// An accepted `SYNC` plan's `READ_PLAN_RESULT`, still to be
    /// dispatched on the submitting thread.
    Result {
        header: FrameHeader,
        payload: PayloadBuffer,
    },
}

#[derive(Debug)]
struct Slot {
    settle: Settle,
    reply: Option<Reply>,
}

#[derive(Debug, Default)]
struct State {
    /// The last request id handed out; ids start at 1 and only increase.
    last_id: u64,
    /// Active waiters (in steady state at most 1; bounded by [`MAX_REQUESTS`]
    /// unanswered plus any answered awaiting pickup). Linear scan avoids
    /// SipHash overhead on every reserve, completion, and wakeup.
    slots: Vec<(u64, Slot)>,
    /// Result buffers returned after dispatch, reused by later `SYNC`
    /// replies: at most [`MAX_REQUESTS`], each at most 64 KiB.
    spare: Vec<PayloadBuffer>,
    /// Replies for an id nobody waits on.
    discarded: u64,
    /// The channel ended: every waiter gives up.
    closed: bool,
}

pub(crate) struct Waiters {
    ledger: Arc<Ledger>,
    state: Mutex<State>,
    changed: Condvar,
}

impl std::fmt::Debug for Waiters {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Waiters")
            .field("ledger", &self.ledger)
            .finish_non_exhaustive()
    }
}

impl Waiters {
    /// Waiters over the channel's `ledger` (the one its receiving policy
    /// pairs replies with).
    pub(crate) fn new(ledger: Arc<Ledger>) -> Self {
        Self {
            ledger,
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Each critical section leaves the map consistent before any call
        // that could panic.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reserves a waiter of `kind`, or hands `settle` back when
    /// [`MAX_REQUESTS`] are already waiting (the overload refusal, before
    /// any write) or the channel ended.
    #[cfg(test)]
    pub(crate) fn reserve(&self, kind: RequestKind, settle: Settle) -> Result<u64, Settle> {
        self.reserve_with_spare(kind, settle, None)
            .map_err(|(settle, _)| settle)
    }

    /// [`Self::reserve`], optionally returning a previously dispatched `SYNC`
    /// result buffer into the spare pool under the same lock hold.
    pub(crate) fn reserve_with_spare(
        &self,
        kind: RequestKind,
        settle: Settle,
        spare: Option<PayloadBuffer>,
    ) -> Result<u64, (Settle, Option<PayloadBuffer>)> {
        let mut state = self.lock();
        if let Some(payload) = spare {
            recycle(&mut state, payload);
        }
        let id = state.last_id + 1;
        if state.closed || !self.ledger.open(id, kind) {
            return Err((settle, None));
        }
        state.last_id = id;
        state.slots.push((
            id,
            Slot {
                settle,
                reply: None,
            },
        ));
        Ok(id)
    }

    /// Gives up a waiter whose frame was never answered: its write failed,
    /// or its backstop expired. A later reply for it is discarded.
    pub(crate) fn release(&self, id: u64) {
        let mut state = self.lock();
        if let Some(pos) = state.slots.iter().position(|(k, _)| *k == id) {
            let (_, slot) = state.slots.swap_remove(pos);
            if let Some(Reply::Result { payload, .. }) = slot.reply {
                recycle(&mut state, payload);
            }
        }
        drop(state);
        self.ledger.close(id);
    }

    /// Routes a `STATUS` (ring reader only). `settle` runs with the
    /// waiter's [`Settle`] before the waiting thread can see the status.
    /// Returns false when nobody waits on `id`.
    pub(crate) fn complete_status(
        &self,
        id: u64,
        status: vosu_status,
        settle: impl FnOnce(&Settle, vosu_status),
    ) -> bool {
        let mut state = self.lock();
        let Some((_, slot)) = state
            .slots
            .iter_mut()
            .find(|(k, slot)| *k == id && slot.reply.is_none())
        else {
            state.discarded += 1;
            return false;
        };
        settle(&slot.settle, status);
        slot.reply = Some(Reply::Status(status));
        let single_waiter = state.slots.len() == 1;
        drop(state);
        self.ledger.close(id);
        if single_waiter {
            self.changed.notify_one();
        } else {
            self.changed.notify_all();
        }
        true
    }

    /// Routes the `READ_PLAN_RESULT` a `REPLY_NEXT` named (ring reader
    /// only): `buffer`'s bytes move to the waiter and `buffer` becomes a
    /// spare. Returns false, leaving `buffer` untouched, when nobody waits
    /// on `id`.
    pub(crate) fn complete_result(
        &self,
        id: u64,
        header: FrameHeader,
        buffer: &mut PayloadBuffer,
    ) -> bool {
        let mut state = self.lock();
        let Some(pos) = state
            .slots
            .iter()
            .position(|(k, slot)| *k == id && slot.reply.is_none())
        else {
            state.discarded += 1;
            return false;
        };
        let mut payload = state.spare.pop().unwrap_or_default();
        std::mem::swap(&mut payload, buffer);
        state.slots[pos].1.reply = Some(Reply::Result { header, payload });
        let single_waiter = state.slots.len() == 1;
        drop(state);
        self.ledger.close(id);
        if single_waiter {
            self.changed.notify_one();
        } else {
            self.changed.notify_all();
        }
        true
    }

    /// Returns a dispatched `SYNC` result buffer for reuse.
    pub(crate) fn recycle(&self, payload: PayloadBuffer) {
        recycle(&mut self.lock(), payload);
    }

    /// Ends every wait: the channel is gone.
    pub(crate) fn close(&self) {
        self.lock().closed = true;
        self.changed.notify_all();
    }

    /// Waits for `id`'s reply until `deadline`. `Err` carries the exit
    /// status when the channel ended or the backstop expired; the waiter
    /// stays reserved until [`release`](Self::release).
    #[cfg(test)]
    pub(crate) fn wait(&self, id: u64, deadline: Instant) -> Result<Reply, i32> {
        self.wait_inner(id, Some(deadline), Duration::ZERO)
    }

    /// Waits for `id`'s reply up to `timeout`, reading the monotonic clock
    /// lazily only if the reply is not already waiting.
    pub(crate) fn wait_for(&self, id: u64, timeout: Duration) -> Result<Reply, i32> {
        self.wait_inner(id, None, timeout)
    }

    fn wait_inner(
        &self,
        id: u64,
        mut deadline: Option<Instant>,
        timeout: Duration,
    ) -> Result<Reply, i32> {
        let mut state = self.lock();
        loop {
            if let Some(pos) = state
                .slots
                .iter()
                .position(|(k, slot)| *k == id && slot.reply.is_some())
            {
                let (_, slot) = state.slots.swap_remove(pos);
                return Ok(slot.reply.expect("just verified reply is Some"));
            }
            if state.closed {
                return Err(EXIT_CHANNEL_LOST);
            }
            let now = Instant::now();
            let target = *deadline.get_or_insert_with(|| now + timeout);
            if now >= target {
                return Err(EXIT_TRANSPORT_TIMEOUT);
            }
            state = self
                .changed
                .wait_timeout(state, target - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Replies that named no waiting id.
    #[cfg(test)]
    pub(crate) fn discarded(&self) -> u64 {
        self.lock().discarded
    }

    /// Waiters currently reserved.
    #[cfg(test)]
    pub(crate) fn reserved(&self) -> usize {
        self.lock().slots.len()
    }
}

fn recycle(state: &mut State, mut payload: PayloadBuffer) {
    if state.spare.len() < MAX_REQUESTS
        && payload.capacity_bytes() <= vosu_plugin_api::VOSU_READ_PLAN_MAX_BYTES as usize
    {
        payload.fill(&[]);
        state.spare.push(payload);
    }
}

#[cfg(test)]
mod tests;

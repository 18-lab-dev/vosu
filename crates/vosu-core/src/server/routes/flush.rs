//! Per-connection response flush barriers used by shutdown/restart endpoints
//! without taking a lock on ordinary HTTP flushes.

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{
        Arc, Weak,
        atomic::{AtomicU8, Ordering},
    },
};

use parking_lot::Mutex;

type FlushCallback = Box<dyn FnOnce() + Send + 'static>;

const BARRIER_ARMED: u8 = 1;
const BARRIER_DISCONNECTED: u8 = 2;

#[derive(Default)]
struct ResponseFlushState {
    callback: Option<FlushCallback>,
    disconnected: bool,
}

#[derive(Default)]
pub struct ResponseFlushBarrier {
    flags: AtomicU8,
    state: Mutex<ResponseFlushState>,
}

impl ResponseFlushBarrier {
    pub fn arm(&self, callback: FlushCallback) {
        let immediate = {
            let mut state = self.state.lock();
            if state.disconnected {
                Some(callback)
            } else {
                // Publish ARMED and observe DISCONNECTED in one atomic RMW so a
                // concurrent `disconnect()` cannot miss a newly armed callback.
                let prev = self.flags.fetch_or(BARRIER_ARMED, Ordering::SeqCst);
                if prev & BARRIER_DISCONNECTED != 0 {
                    state.disconnected = true;
                    self.flags.fetch_and(!BARRIER_ARMED, Ordering::Release);
                    Some(callback)
                } else {
                    state.callback = Some(match state.callback.take() {
                        Some(previous) => Box::new(move || {
                            previous();
                            callback();
                        }),
                        None => callback,
                    });
                    None
                }
            }
        };
        if let Some(callback) = immediate {
            callback();
        }
    }

    #[inline]
    pub fn flushed(&self) {
        if self.flags.load(Ordering::Acquire) & BARRIER_ARMED == 0 {
            return;
        }
        let callback = {
            let mut state = self.state.lock();
            self.flags.fetch_and(!BARRIER_ARMED, Ordering::Release);
            state.callback.take()
        };
        if let Some(callback) = callback {
            callback();
        }
    }

    pub fn disconnect(&self) {
        let prev = self.flags.fetch_or(BARRIER_DISCONNECTED, Ordering::SeqCst);
        if prev & BARRIER_ARMED == 0 {
            return;
        }
        let callback = {
            let mut state = self.state.lock();
            state.disconnected = true;
            self.flags.fetch_and(!BARRIER_ARMED, Ordering::Release);
            state.callback.take()
        };
        if let Some(callback) = callback {
            callback();
        }
    }
}

#[derive(Default)]
pub struct ResponseFlushRegistry {
    entries: Mutex<HashMap<SocketAddr, Weak<ResponseFlushBarrier>>>,
}

impl ResponseFlushRegistry {
    pub fn register(&self, peer: SocketAddr, barrier: &Arc<ResponseFlushBarrier>) {
        self.entries.lock().insert(peer, Arc::downgrade(barrier));
    }

    pub fn remove(&self, peer: SocketAddr) {
        self.entries.lock().remove(&peer);
    }

    pub fn barrier(&self, peer: SocketAddr) -> Option<Arc<ResponseFlushBarrier>> {
        self.entries.lock().get(&peer).and_then(Weak::upgrade)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn unarmed_flush_and_disconnect_then_arm_runs_immediately() {
        let barrier = ResponseFlushBarrier::default();
        barrier.flushed();
        barrier.disconnect();

        let ran = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&ran);
        barrier.arm(Box::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        assert_eq!(ran.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn armed_flush_runs_chained_callbacks_once() {
        let barrier = ResponseFlushBarrier::default();
        let order = Arc::new(Mutex::new(Vec::new()));
        let first = Arc::clone(&order);
        let second = Arc::clone(&order);
        barrier.arm(Box::new(move || first.lock().push(1)));
        barrier.arm(Box::new(move || second.lock().push(2)));

        barrier.flushed();
        assert_eq!(*order.lock(), vec![1, 2]);

        barrier.flushed();
        barrier.disconnect();
        assert_eq!(*order.lock(), vec![1, 2]);
    }

    #[test]
    fn disconnect_runs_armed_callback_once() {
        let barrier = ResponseFlushBarrier::default();
        let ran = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&ran);
        barrier.arm(Box::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));

        barrier.disconnect();
        assert_eq!(ran.load(Ordering::SeqCst), 1);

        barrier.flushed();
        assert_eq!(ran.load(Ordering::SeqCst), 1);
    }
}

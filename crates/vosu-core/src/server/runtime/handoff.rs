//! Listening sockets carried across an in-place re-exec (Linux, ADR 0028).
//!
//! While the daemon runs, every bound HTTP listener is recorded here by
//! address. A restart duplicates them before shutdown closes the originals,
//! so the kernel keeps completing connections into the backlog while the
//! next image starts; that image claims each one by exact address instead of
//! binding again, and nobody connecting in between is refused.

use std::{
    net::SocketAddr,
    os::fd::{AsFd, OwnedFd},
    sync::{Arc, Mutex, PoisonError, Weak},
};

use tokio::net::TcpListener;

static LIVE: Mutex<Vec<(SocketAddr, Weak<TcpListener>)>> = Mutex::new(Vec::new());
static INHERITED: Mutex<Vec<(SocketAddr, std::net::TcpListener)>> = Mutex::new(Vec::new());

pub(super) fn register(address: SocketAddr, listener: &Arc<TcpListener>) {
    let mut live = LIVE.lock().unwrap_or_else(PoisonError::into_inner);
    live.retain(|(_, listener)| listener.strong_count() > 0);
    live.push((address, Arc::downgrade(listener)));
}

/// Close-on-exec duplicates of every listener bound now, in bind order.
pub fn capture() -> Vec<(SocketAddr, OwnedFd)> {
    let live = LIVE.lock().unwrap_or_else(PoisonError::into_inner);
    live.iter()
        .filter_map(|(address, listener)| {
            let listener = listener.upgrade()?;
            let fd = listener.as_fd().try_clone_to_owned().ok()?;
            Some((*address, fd))
        })
        .collect()
}

/// Offers the previous image's listeners to this image's binds.
pub fn install_inherited(listeners: Vec<(SocketAddr, std::net::TcpListener)>) {
    INHERITED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .extend(listeners);
}

pub(super) fn take_inherited(address: SocketAddr) -> Option<std::net::TcpListener> {
    let mut inherited = INHERITED.lock().unwrap_or_else(PoisonError::into_inner);
    let index = inherited
        .iter()
        .position(|(candidate, _)| *candidate == address)?;
    Some(inherited.swap_remove(index).1)
}

/// Closes inherited listeners no bind claimed (the configuration changed
/// across the restart); returns their addresses.
pub fn discard_unclaimed() -> Vec<SocketAddr> {
    std::mem::take(&mut *INHERITED.lock().unwrap_or_else(PoisonError::into_inner))
        .into_iter()
        .map(|(address, _)| address)
        .collect()
}

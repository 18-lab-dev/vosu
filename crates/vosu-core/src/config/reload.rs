use super::document::ConfigDocument;
use super::io::{AtomicReplace, ConfigStoreOptions, hash_bytes, persist_current};
use super::schema::Config;
use super::store::{BeforePublishHook, ConfigChanged, StoreCommand};
use arc_swap::ArcSwap;
#[cfg(not(target_os = "linux"))]
use notify::RecommendedWatcher;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::{broadcast, mpsc, watch};

pub(super) enum ConfigWatcher {
    #[cfg(target_os = "linux")]
    Linux(vosu_sys::platform::inotify::FileWatcher),
    #[cfg(not(target_os = "linux"))]
    Notify {
        events: mpsc::Receiver<()>,
        _watcher: RecommendedWatcher,
    },
}

impl ConfigWatcher {
    async fn wait_change(&mut self) -> Option<()> {
        match self {
            #[cfg(target_os = "linux")]
            Self::Linux(watcher) => watcher.wait_change().await,
            #[cfg(not(target_os = "linux"))]
            Self::Notify { events, .. } => events.recv().await,
        }
    }
}

/// Grouped inputs for [`run_store`]; keeps the worker's startup state
/// explicit without a long positional parameter list.
pub(super) struct RunStoreArgs {
    pub(super) path: PathBuf,
    pub(super) current: Arc<ArcSwap<Config>>,
    pub(super) changed: broadcast::Sender<ConfigChanged>,
    pub(super) snapshots: watch::Sender<Arc<Config>>,
    pub(super) commands: mpsc::UnboundedReceiver<StoreCommand>,
    pub(super) watcher: ConfigWatcher,
    pub(super) before_publish: Arc<RwLock<Vec<BeforePublishHook>>>,
    pub(super) publish_lock: Arc<Mutex<()>>,
    pub(super) options: ConfigStoreOptions,
    pub(super) current_hash: [u8; 32],
}

pub(super) async fn run_store(args: RunStoreArgs) -> io::Result<()> {
    let RunStoreArgs {
        path,
        current,
        changed,
        snapshots,
        mut commands,
        mut watcher,
        before_publish,
        publish_lock,
        options,
        mut current_hash,
    } = args;
    let mut save_deadline = None;
    let mut watcher_active = true;
    loop {
        tokio::select! {
            command = commands.recv() => {
                match command {
                    Some(StoreCommand::Save) => {
                        save_deadline = Some(tokio::time::Instant::now() + options.debounce);
                    }
                    Some(StoreCommand::Flush(reply)) => {
                        let (result, updated_hash) = persist_current_async(
                            path.clone(),
                            Arc::clone(&current),
                            Arc::clone(&options.atomic_replace),
                            current_hash,
                        )
                        .await;
                        current_hash = updated_hash;
                        save_deadline = if result.is_err() {
                            Some(tokio::time::Instant::now() + options.debounce)
                        } else {
                            None
                        };
                        let _ = reply.send(result);
                    }
                    Some(StoreCommand::Shutdown(reply)) => {
                        let result = if save_deadline.take().is_some() {
                            let (result, _) = persist_current_async(
                                path.clone(),
                                Arc::clone(&current),
                                Arc::clone(&options.atomic_replace),
                                current_hash,
                            )
                            .await;
                            result
                        } else {
                            Ok(())
                        };
                        let return_result = match &result {
                            Ok(()) => Ok(()),
                            Err(error) => Err(io::Error::new(error.kind(), error.to_string())),
                        };
                        let _ = reply.send(result);
                        return return_result;
                    }
                    None => return Ok(()),
                }
            }
            event = watcher.wait_change(), if watcher_active => {
                if event.is_none() {
                    watcher_active = false;
                    continue;
                }
                let reload_path = path.clone();
                let reload_current = Arc::clone(&current);
                let reload_changed = changed.clone();
                let reload_snapshots = snapshots.clone();
                let reload_before_publish = Arc::clone(&before_publish);
                let reload_publish_lock = Arc::clone(&publish_lock);
                let prior_hash = current_hash;
                if let Ok(updated_hash) = tokio::task::spawn_blocking(move || {
                    reload_from_disk(
                        &reload_path,
                        &reload_current,
                        &reload_changed,
                        &reload_snapshots,
                        &reload_before_publish,
                        &reload_publish_lock,
                        prior_hash,
                    )
                })
                .await
                {
                    current_hash = updated_hash;
                }
            }
            () = wait_for_deadline(save_deadline), if save_deadline.is_some() => {
                let (result, updated_hash) = persist_current_async(
                    path.clone(),
                    Arc::clone(&current),
                    Arc::clone(&options.atomic_replace),
                    current_hash,
                )
                .await;
                current_hash = updated_hash;
                save_deadline = if result.is_err() {
                    Some(tokio::time::Instant::now() + options.debounce)
                } else {
                    None
                };
            }
        }
    }
}

async fn persist_current_async(
    path: PathBuf,
    current: Arc<ArcSwap<Config>>,
    atomic_replace: Arc<dyn AtomicReplace>,
    mut current_hash: [u8; 32],
) -> (io::Result<()>, [u8; 32]) {
    match tokio::task::spawn_blocking(move || {
        let result = persist_current(&path, &current, atomic_replace.as_ref(), &mut current_hash);
        (result, current_hash)
    })
    .await
    {
        Ok(outcome) => outcome,
        Err(error) => (Err(io::Error::other(error)), current_hash),
    }
}

fn reload_from_disk(
    path: &Path,
    current: &ArcSwap<Config>,
    changed: &broadcast::Sender<ConfigChanged>,
    snapshots: &watch::Sender<Arc<Config>>,
    before_publish: &RwLock<Vec<BeforePublishHook>>,
    publish_lock: &Mutex<()>,
    current_hash: [u8; 32],
) -> [u8; 32] {
    // Retries a transient missing-name window (see
    // `vosu_sys::platform::atomic_replace` docs) briefly rather than
    // silently dropping this reload on a load-dependent Windows race.
    // Read before taking `publish_lock`: reading under the lock would order
    // nothing that reading outside it does not, and would otherwise hold the
    // lock across the full retry window, stalling an async
    // `ConfigStore::update()` caller (`store.rs`) that takes the same lock.
    let Ok(bytes) = vosu_sys::platform::read_published(path) else {
        return current_hash;
    };
    let _publication = publish_lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let hash = hash_bytes(&bytes);
    if hash == current_hash {
        return current_hash;
    }
    let Ok(content) = std::str::from_utf8(&bytes) else {
        return current_hash;
    };
    let old = current.load_full();
    let mut document = ConfigDocument::new((*old).clone());
    if document.refresh(content).is_err() {
        return current_hash;
    }
    let new = Arc::new(document.into_config());
    if *old != *new {
        run_before_publish(before_publish, &new);
        current.store(new.clone());
        snapshots.send_replace(new.clone());
        let _ = changed.send(ConfigChanged { old, new });
    }
    hash
}

pub(super) fn run_before_publish(hooks: &RwLock<Vec<BeforePublishHook>>, next: &Config) {
    let hooks = hooks
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for hook in hooks.iter() {
        hook(next);
    }
}

async fn wait_for_deadline(deadline: Option<tokio::time::Instant>) {
    if let Some(deadline) = deadline {
        tokio::time::sleep_until(deadline).await;
    }
}

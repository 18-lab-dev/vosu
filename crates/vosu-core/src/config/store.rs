use super::document::ConfigDocument;
#[cfg(not(target_os = "linux"))]
use super::io::notify_error;
use super::io::{ConfigStoreOptions, config_parent, hash_bytes, join_error};
use super::migration::initialize_file;
use super::reload::{ConfigWatcher, run_before_publish, run_store};
use super::schema::Config;
use arc_swap::ArcSwap;
#[cfg(not(target_os = "linux"))]
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

/// An immutable configuration transition published after a successful update.
#[derive(Clone, Debug)]
pub struct ConfigChanged {
    pub old: Arc<Config>,
    pub new: Arc<Config>,
}

pub(super) type BeforePublishHook = Arc<dyn Fn(&Config) + Send + Sync>;

/// Live, atomically published configuration backed by `vosu.toml`.
pub struct ConfigStore {
    pub(super) path: PathBuf,
    pub(super) atomic_replace: Arc<dyn super::AtomicReplace>,
    pub(super) network_lock: tokio::sync::Mutex<()>,
    pub(super) network_owner: std::sync::atomic::AtomicBool,
    current: Arc<ArcSwap<Config>>,
    changed: broadcast::Sender<ConfigChanged>,
    snapshots: watch::Sender<Arc<Config>>,
    commands: mpsc::UnboundedSender<StoreCommand>,
    worker: Mutex<Option<JoinHandle<io::Result<()>>>>,
    before_publish: Arc<RwLock<Vec<BeforePublishHook>>>,
    publish_lock: Arc<Mutex<()>>,
    warnings: Vec<String>,
}

pub(super) enum StoreCommand {
    Save,
    Flush(oneshot::Sender<io::Result<()>>),
    Shutdown(oneshot::Sender<io::Result<()>>),
}
fn absolute_config_path(path: PathBuf) -> io::Result<PathBuf> {
    let current_dir = std::env::current_dir()?;
    Ok(absolute_config_path_from(path, &current_dir))
}

pub(super) fn absolute_config_path_from(path: PathBuf, current_dir: &Path) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        current_dir.join(path)
    }
}

impl ConfigStore {
    /// Migrates, loads, and begins watching the supplied `vosu.toml` path.
    pub async fn initialize(path: impl Into<PathBuf>) -> io::Result<Self> {
        Self::initialize_with_options(path, ConfigStoreOptions::default()).await
    }

    pub async fn initialize_with_options(
        path: impl Into<PathBuf>,
        options: ConfigStoreOptions,
    ) -> io::Result<Self> {
        Self::initialize_inner(path.into(), options, None)
            .await
            .map(|(store, _)| store)
    }

    /// Initializes alpha settings, importing normal settings read-only only
    /// when no alpha configuration or alpha migration inputs exist.
    pub async fn initialize_prerelease(
        path: impl Into<PathBuf>,
        source: impl Into<PathBuf>,
    ) -> io::Result<Self> {
        Self::initialize_prerelease_with_first_run(path, source)
            .await
            .map(|(store, _)| store)
    }

    pub(crate) async fn initialize_prerelease_with_first_run(
        path: impl Into<PathBuf>,
        source: impl Into<PathBuf>,
    ) -> io::Result<(Self, bool)> {
        Self::initialize_inner(
            path.into(),
            ConfigStoreOptions::default(),
            Some(source.into()),
        )
        .await
    }

    async fn initialize_inner(
        path: PathBuf,
        options: ConfigStoreOptions,
        source: Option<PathBuf>,
    ) -> io::Result<(Self, bool)> {
        let path = absolute_config_path(path)?;
        let initialize_path = path.clone();
        let initialize_replace = options.atomic_replace.clone();
        let initial = tokio::task::spawn_blocking(move || match source {
            Some(source) => super::prerelease::initialize(
                &initialize_path,
                &source,
                initialize_replace.as_ref(),
            ),
            None => initialize_file(&initialize_path, initialize_replace.as_ref()),
        })
        .await
        .map_err(join_error)??;

        let current = Arc::new(ArcSwap::from_pointee(initial.config));
        let initial_arc = current.load_full();
        let (changed, _) = broadcast::channel(32);
        let (snapshots, _) = watch::channel(initial_arc);
        #[expect(
            clippy::disallowed_methods,
            reason = "commands carry no payload to accumulate: Save is sent once per accepted change, Flush and Shutdown by awaited callers, and the worker persists the current snapshot, so queue depth tracks concurrent writers"
        )]
        let (commands, command_rx) = mpsc::unbounded_channel();
        let before_publish = Arc::new(RwLock::new(Vec::new()));
        let publish_lock = Arc::new(Mutex::new(()));
        let parent = config_parent(&path);
        #[cfg(target_os = "linux")]
        let watcher = {
            let target_name = path
                .file_name()
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "configuration path must name a file",
                    )
                })?
                .to_os_string();
            ConfigWatcher::Linux(vosu_sys::platform::inotify::FileWatcher::new(
                parent,
                target_name,
            )?)
        };
        #[cfg(not(target_os = "linux"))]
        let watcher = {
            // One pending signal is enough: the worker rereads the file after taking it.
            let (watch_events, watch_rx) = mpsc::channel(1);
            let watched_path = path.clone();
            let mut watcher = RecommendedWatcher::new(
                move |event: notify::Result<notify::Event>| {
                    let Ok(event) = event else {
                        return;
                    };
                    if !matches!(event.kind, EventKind::Create(_) | EventKind::Modify(_)) {
                        return;
                    }
                    if event.paths.is_empty()
                        || event.paths.iter().any(|path| path == &watched_path)
                    {
                        let _ = watch_events.try_send(());
                    }
                },
                notify::Config::default(),
            )
            .map_err(notify_error)?;
            watcher
                .watch(parent, RecursiveMode::NonRecursive)
                .map_err(notify_error)?;
            ConfigWatcher::Notify {
                events: watch_rx,
                _watcher: watcher,
            }
        };

        let worker_path = path.clone();
        let worker_current = current.clone();
        let worker_changed = changed.clone();
        let worker_snapshots = snapshots.clone();
        let worker_before_publish = Arc::clone(&before_publish);
        let worker_publish_lock = Arc::clone(&publish_lock);
        let atomic_replace = options.atomic_replace.clone();
        // The single async task owns persistence/publication ordering and only
        // dispatches filesystem work and synchronous hooks onto `spawn_blocking`
        // when a save or external modification actually occurs.
        let worker = tokio::spawn(run_store(super::reload::RunStoreArgs {
            path: worker_path,
            current: worker_current,
            changed: worker_changed,
            snapshots: worker_snapshots,
            commands: command_rx,
            watcher,
            before_publish: worker_before_publish,
            publish_lock: worker_publish_lock,
            options,
            current_hash: hash_bytes(&initial.bytes),
        }));

        Ok((
            Self {
                path,
                atomic_replace,
                network_lock: tokio::sync::Mutex::new(()),
                network_owner: std::sync::atomic::AtomicBool::new(false),
                current,
                changed,
                snapshots,
                commands,
                worker: Mutex::new(Some(worker)),
                before_publish,
                warnings: initial.warnings,
                publish_lock,
            },
            initial.first_run,
        ))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn current(&self) -> Arc<Config> {
        self.current.load_full()
    }

    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ConfigChanged> {
        self.changed.subscribe()
    }

    pub fn subscribe_current(&self) -> watch::Receiver<Arc<Config>> {
        self.snapshots.subscribe()
    }

    /// Registers synchronous work that must complete before a new snapshot is
    /// made observable. Runtime resource generations use this barrier to swap
    /// their backing state before readers can observe the corresponding config.
    pub fn register_before_publish(&self, hook: impl Fn(&Config) + Send + Sync + 'static) {
        let _publication = self
            .publish_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let hook: BeforePublishHook = Arc::new(hook);
        hook(&self.current.load_full());
        self.before_publish
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(hook);
    }

    /// Publishes an in-memory update immediately and schedules one debounced save.
    pub fn update(&self, change: impl FnOnce(&mut Config)) -> bool {
        let _publication = self
            .publish_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let old = self.current.load_full();
        let mut next = (*old).clone();
        change(&mut next);
        let mut document = ConfigDocument::new(next);
        document.validate();
        let next = Arc::new(document.into_config());
        if *old == *next {
            return false;
        }
        run_before_publish(&self.before_publish, &next);
        self.publish(old, next);
        let _ = self.commands.send(StoreCommand::Save);
        true
    }

    pub async fn flush(&self) -> io::Result<()> {
        let (send, receive) = oneshot::channel();
        self.commands
            .send(StoreCommand::Flush(send))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "config worker stopped"))?;
        receive
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "config worker stopped"))?
    }

    pub async fn shutdown(&self) -> io::Result<()> {
        if self
            .network_owner
            .load(std::sync::atomic::Ordering::Acquire)
        {
            self.rollback_pending_network().await?;
        }
        let (send, receive) = oneshot::channel();
        self.commands
            .send(StoreCommand::Shutdown(send))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "config worker stopped"))?;
        let result = receive
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "config worker stopped"))?;
        let worker = self
            .worker
            .lock()
            .expect("config worker mutex poisoned")
            .take();
        if let Some(worker) = worker {
            worker.await.map_err(join_error)??;
        }
        result
    }

    fn publish(&self, old: Arc<Config>, new: Arc<Config>) {
        self.current.store(new.clone());
        self.snapshots.send_replace(new.clone());
        let _ = self.changed.send(ConfigChanged { old, new });
    }
}

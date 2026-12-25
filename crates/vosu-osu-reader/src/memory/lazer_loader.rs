//! Versioned cache, embedded, and local generator lazer offset resolution.

use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use super::lazer_offsets::{LazerOffsets, LazerOffsetsError, validate_version};

/// Reports a resolution-attempt warning, so `vosu-osu-reader` does not depend
/// on `vosu-core`'s `Logger` (`scripts/crate-boundaries.txt`: no
/// `vosu-osu-reader -> vosu-core` edge). This becomes `VOSU_OP_LOG_RECORD` in M1.
pub type LogWarn = Arc<dyn Fn(String) + Send + Sync>;

pub const RETRY_DELAYS: [Duration; 5] = [
    Duration::from_secs(30),
    Duration::from_secs(60),
    Duration::from_secs(120),
    Duration::from_secs(240),
    Duration::from_secs(300),
];

#[derive(Debug, Error)]
pub enum LazerLoadError {
    #[error(transparent)]
    Schema(#[from] LazerOffsetsError),
    #[error("offset cache I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("offset generation unavailable for osu! {0}: {1}")]
    Unavailable(String, String),
    #[error("offset resolution cancelled")]
    Cancelled,
}

/// Narrow view of a process generation that lazer offset resolution needs:
/// identity, liveness, cancellation, and the per-generation offsets cache.
/// Implemented by the osu! plugin's session, which owns resolver startup and
/// shutdown. This reader-side seam keeps offset loading independent of the
/// plugin and the daemon composition root.
pub trait GenerationIdentity: Send + Sync + 'static {
    fn client(&self) -> vosu_osu_model::enums::ClientType;
    /// Stable identity of this generation, for log messages.
    fn pid(&self) -> u32;
    fn is_alive(&self) -> bool;
    fn lifecycle_token(&self) -> CancellationToken;
    fn lazer_offsets(&self) -> Option<Arc<LazerOffsets>>;
    fn install_lazer_offsets(&self, offsets: Arc<LazerOffsets>) -> bool;
    /// The installation root the client's executable was launched from:
    /// `osu!.deps.json` lives here (`lazer_version::discover_from_root`),
    /// and the generator reads the managed assemblies under it.
    fn executable_root(&self) -> Result<PathBuf, LazerLoadError>;
}

pub type GenerationFuture<'a> = Pin<Box<dyn Future<Output = io::Result<Bytes>> + Send + 'a>>;

pub trait OffsetGenerator: Send + Sync {
    fn generate<'a>(
        &'a self,
        executable_root: &'a Path,
        version: &'a str,
        cancel: &'a CancellationToken,
    ) -> GenerationFuture<'a>;
}

pub struct LazerOffsetLoader<G> {
    generator: G,
    cache_dir: PathBuf,
    embedded: Bytes,
    template_fields: Vec<(String, String)>,
}

impl<G: OffsetGenerator> LazerOffsetLoader<G> {
    pub fn new(generator: G, cache_dir: PathBuf, embedded: Bytes) -> Self {
        let template_fields = template_fields(&embedded);
        Self {
            generator,
            cache_dir,
            embedded,
            template_fields,
        }
    }

    pub fn cache_path(&self, version: &str) -> Result<PathBuf, LazerLoadError> {
        validate_version(version)?;
        Ok(self.cache_dir.join(format!("{version}.json")))
    }

    pub async fn resolve(
        &self,
        executable_root: &Path,
        version: &str,
        cancel: &CancellationToken,
    ) -> Result<Arc<LazerOffsets>, LazerLoadError> {
        validate_version(version)?;
        if cancel.is_cancelled() {
            return Err(LazerLoadError::Cancelled);
        }
        let cache_path = self.cache_path(version)?;
        if let Some(offsets) = read_matching(&cache_path, version, &self.template_fields).await {
            return Ok(Arc::new(offsets));
        }
        if let Ok(offsets) = LazerOffsets::from_json(&self.embedded)
            && offsets.osu_version == version
        {
            return Ok(Arc::new(offsets));
        }

        let generated = tokio::select! {
            () = cancel.cancelled() => return Err(LazerLoadError::Cancelled),
            result = self.generator.generate(executable_root, version, cancel) => result,
        }
        .map_err(|error| {
            if error.kind() == io::ErrorKind::Interrupted || cancel.is_cancelled() {
                LazerLoadError::Cancelled
            } else {
                LazerLoadError::Unavailable(version.to_owned(), error.to_string())
            }
        })?;
        if cancel.is_cancelled() {
            return Err(LazerLoadError::Cancelled);
        }
        let version = version.to_owned();
        let cancel = cancel.clone();
        let offsets = tokio::task::spawn_blocking(move || {
            let offsets = LazerOffsets::from_json(&generated)?;
            if offsets.osu_version != version {
                return Err(LazerLoadError::Unavailable(
                    version.to_owned(),
                    format!("generator returned osu! version {}", offsets.osu_version),
                ));
            }
            if cancel.is_cancelled() {
                return Err(LazerLoadError::Cancelled);
            }
            install_cache(&cache_path, &generated, &cancel)?;
            Ok(offsets)
        })
        .await
        .map_err(io::Error::other)??;
        Ok(Arc::new(offsets))
    }
}

/// Every `(type, field)` pair the embedded template asks the generator to measure.
fn template_fields(embedded: &[u8]) -> Vec<(String, String)> {
    let Ok(serde_json::Value::Object(types)) = serde_json::from_slice(embedded) else {
        return Vec::new();
    };
    types
        .into_iter()
        .filter_map(|(name, fields)| match fields {
            serde_json::Value::Object(fields) => Some((name, fields)),
            _ => None,
        })
        .flat_map(|(name, fields)| {
            fields
                .into_iter()
                .map(move |(field, _)| (name.clone(), field))
        })
        .collect()
}

/// Reads the lazer offset cache written by [`install_cache`] (possibly by a
/// different process or thread resolving the same version concurrently).
/// Goes through the convention's retrying read
/// (`vosu_net::publish::read_published_async`, over `vosu-sys`'s helper) to
/// absorb the measured, load-dependent Windows missing-name window
/// documented on `vosu_sys::platform::atomic_replace`, without blocking the
/// Tokio worker this runs on (`resolve` is spawned with `tokio::spawn`,
/// `instance.rs:206`). A genuinely absent cache still returns `None` here,
/// after that helper's bounded retry latency, and resolution falls through
/// to regeneration as before.
async fn read_matching(
    path: &Path,
    version: &str,
    template_fields: &[(String, String)],
) -> Option<LazerOffsets> {
    let bytes = vosu_net::publish::read_published_async(path).await.ok()?;
    // The cache is keyed by client version only, so a file generated from an older
    // template would otherwise parse with its newer groups defaulted to zero and keep
    // those features off for that client version. Regenerate it instead.
    let cached: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    if template_fields.iter().any(|(name, field)| {
        cached
            .get(name)
            .and_then(|fields| fields.get(field))
            .is_none()
    }) {
        return None;
    }
    let offsets = LazerOffsets::from_json(&bytes).ok()?;
    (offsets.osu_version == version).then_some(offsets)
}

/// Publishes generated offsets for `read_matching` through the one atomic
/// publish convention (`vosu_net::publish::publish_bytes`: a synced
/// same-directory `.offsets-*.tmp` file replaced by
/// `vosu_sys::platform::atomic_replace`).
pub fn install_cache(target: &Path, bytes: &[u8], cancel: &CancellationToken) -> io::Result<()> {
    vosu_net::publish::publish_bytes(target, bytes, ".offsets-", cancel)
}

pub async fn retry_pending<D, Fut, S>(
    discover: D,
    sleep: S,
    cancel: CancellationToken,
) -> Result<Arc<LazerOffsets>, LazerLoadError>
where
    D: FnMut(CancellationToken) -> Fut,
    Fut: Future<Output = Result<Arc<LazerOffsets>, LazerLoadError>>,
    S: FnMut(Duration) -> Pin<Box<dyn Future<Output = ()> + Send>>,
{
    retry_pending_with_observer(discover, sleep, cancel, |_| {}).await
}

async fn retry_pending_with_observer<D, Fut, S, O>(
    mut discover: D,
    mut sleep: S,
    cancel: CancellationToken,
    mut observe: O,
) -> Result<Arc<LazerOffsets>, LazerLoadError>
where
    D: FnMut(CancellationToken) -> Fut,
    Fut: Future<Output = Result<Arc<LazerOffsets>, LazerLoadError>>,
    S: FnMut(Duration) -> Pin<Box<dyn Future<Output = ()> + Send>>,
    O: FnMut(&LazerLoadError) + Send,
{
    let mut retry = 0usize;
    loop {
        if cancel.is_cancelled() {
            return Err(LazerLoadError::Cancelled);
        }
        match discover(cancel.child_token()).await {
            Ok(offsets) => return Ok(offsets),
            Err(LazerLoadError::Cancelled) => return Err(LazerLoadError::Cancelled),
            Err(error) => observe(&error),
        }
        let delay = RETRY_DELAYS[retry.min(RETRY_DELAYS.len() - 1)];
        retry = retry.saturating_add(1);
        tokio::select! {
            () = cancel.cancelled() => return Err(LazerLoadError::Cancelled),
            () = sleep(delay) => {}
        }
    }
}

pub async fn resolve_for_instance<G, I>(
    loader: Arc<LazerOffsetLoader<G>>,
    instance: Arc<I>,
) -> Result<Arc<LazerOffsets>, LazerLoadError>
where
    G: OffsetGenerator + 'static,
    I: GenerationIdentity,
{
    resolve_for_instance_inner(loader, instance, None).await
}

pub async fn resolve_for_instance_with_logger<G, I>(
    loader: Arc<LazerOffsetLoader<G>>,
    instance: Arc<I>,
    warn: LogWarn,
) -> Result<Arc<LazerOffsets>, LazerLoadError>
where
    G: OffsetGenerator + 'static,
    I: GenerationIdentity,
{
    resolve_for_instance_inner(loader, instance, Some(warn)).await
}

async fn resolve_for_instance_inner<G, I>(
    loader: Arc<LazerOffsetLoader<G>>,
    instance: Arc<I>,
    warn: Option<LogWarn>,
) -> Result<Arc<LazerOffsets>, LazerLoadError>
where
    G: OffsetGenerator + 'static,
    I: GenerationIdentity,
{
    if instance.client() != vosu_osu_model::enums::ClientType::Lazer {
        return Err(LazerLoadError::Unavailable(
            "not a lazer instance".into(),
            String::new(),
        ));
    }
    if let Some(offsets) = instance.lazer_offsets() {
        return Ok(offsets);
    }
    let pid = instance.pid();
    let cancel = instance.lifecycle_token();
    let mut reported = String::new();
    let offsets = retry_pending_with_observer(
        {
            let loader = loader.clone();
            let instance = instance.clone();
            move |attempt_cancel| {
                let loader = loader.clone();
                let instance = instance.clone();
                async move {
                    let (root, version) = tokio::task::spawn_blocking(move || {
                        if !instance.is_alive() {
                            return Err(LazerLoadError::Cancelled);
                        }
                        let root = instance.executable_root()?;
                        let version =
                            super::lazer_version::discover_from_root(&root).map_err(|error| {
                                LazerLoadError::Unavailable(
                                    "unknown".into(),
                                    format!("version discovery failed: {error}"),
                                )
                            })?;
                        Ok((root, version))
                    })
                    .await
                    .map_err(io::Error::other)??;
                    loader.resolve(&root, &version, &attempt_cancel).await
                }
            }
        },
        tokio_sleep,
        cancel,
        move |error| {
            // Retries go on for as long as the client runs; only a new
            // reason is worth another line.
            let error = error.to_string();
            if let Some(warn) = warn.as_ref()
                && reported != error
            {
                warn(format!(
                    "Lazer offset resolution failed for PID {pid}; retrying: {error}"
                ));
                reported = error;
            }
        },
    )
    .await?;
    if instance.install_lazer_offsets(offsets.clone()) {
        Ok(offsets)
    } else if let Some(installed) = instance.lazer_offsets() {
        Ok(installed)
    } else {
        Err(LazerLoadError::Cancelled)
    }
}

pub fn tokio_sleep(delay: Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    Box::pin(tokio::time::sleep(delay))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::{Barrier, Mutex, Notify};

    struct FakeGenerator {
        result: Mutex<Bytes>,
        calls: Mutex<Vec<(PathBuf, String)>>,
        started: Notify,
        barrier: Option<Barrier>,
    }

    impl FakeGenerator {
        fn new(result: Bytes) -> Self {
            Self {
                result: Mutex::new(result),
                calls: Mutex::new(Vec::new()),
                started: Notify::new(),
                barrier: None,
            }
        }
    }

    impl OffsetGenerator for FakeGenerator {
        fn generate<'a>(
            &'a self,
            executable_root: &'a Path,
            version: &'a str,
            _: &'a CancellationToken,
        ) -> GenerationFuture<'a> {
            Box::pin(async move {
                self.calls
                    .lock()
                    .await
                    .push((executable_root.to_path_buf(), version.to_owned()));
                self.started.notify_one();
                if let Some(barrier) = &self.barrier {
                    barrier.wait().await;
                }
                Ok(self.result.lock().await.clone())
            })
        }
    }

    fn fixture(version: &str) -> Bytes {
        let asset = crate::assets::DaemonAssets::get("offsets.json").unwrap();
        let mut value: serde_json::Value = serde_json::from_slice(&asset.data).unwrap();
        value["OsuVersion"] = version.into();
        Bytes::from(serde_json::to_vec(&value).unwrap())
    }

    #[tokio::test]
    async fn mismatched_cache_generates_for_exact_instance_then_reuses_result() {
        let dir = tempfile::tempdir().unwrap();
        let version = "2027.1.0";
        let target = dir.path().join(format!("{version}.json"));
        std::fs::write(&target, fixture("2026.1.0")).unwrap();
        let generated = fixture(version);
        let loader = LazerOffsetLoader::new(
            FakeGenerator::new(generated.clone()),
            dir.path().into(),
            Bytes::new(),
        );
        let cancel = CancellationToken::new();
        assert_eq!(
            vosu_proptest::bounded!(loader.resolve(Path::new("4242"), version, &cancel))
                .unwrap()
                .osu_version,
            version
        );
        assert_eq!(std::fs::read(&target).unwrap(), generated);
        assert_eq!(
            vosu_proptest::bounded!(loader.resolve(Path::new("99"), version, &cancel))
                .unwrap()
                .osu_version,
            version
        );
        assert_eq!(
            *vosu_proptest::bounded!(loader.generator.calls.lock()),
            vec![(PathBuf::from("4242"), version.to_owned())]
        );
    }

    #[tokio::test]
    async fn rejected_generation_preserves_previous_cache() {
        let dir = tempfile::tempdir().unwrap();
        let version = "2027.1.0";
        let target = dir.path().join(format!("{version}.json"));
        let old = fixture("2025.1.0");
        std::fs::write(&target, &old).unwrap();
        for output in [Bytes::from_static(b"invalid"), fixture("2026.1.0")] {
            let loader =
                LazerOffsetLoader::new(FakeGenerator::new(output), dir.path().into(), Bytes::new());
            assert!(
                vosu_proptest::bounded!(loader.resolve(
                    Path::new("1"),
                    version,
                    &CancellationToken::new()
                ))
                .is_err()
            );
            assert_eq!(std::fs::read(&target).unwrap(), old);
        }
    }

    #[tokio::test]
    async fn concurrent_generation_converges_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let version = "2027.2.0";
        let generated = fixture(version);
        let mut generator = FakeGenerator::new(generated.clone());
        generator.barrier = Some(Barrier::new(2));
        let loader = LazerOffsetLoader::new(generator, dir.path().into(), Bytes::new());
        let cancel = CancellationToken::new();
        let (a, b) = vosu_proptest::bounded!(async {
            tokio::join!(
                loader.resolve(Path::new("1"), version, &cancel),
                loader.resolve(Path::new("2"), version, &cancel)
            )
        });
        assert_eq!(a.unwrap().osu_version, version);
        assert_eq!(b.unwrap().osu_version, version);
        assert_eq!(
            std::fs::read(dir.path().join(format!("{version}.json"))).unwrap(),
            generated
        );
    }

    #[tokio::test]
    async fn same_version_cache_from_older_template_is_regenerated() {
        let dir = tempfile::tempdir().unwrap();
        let version = "2027.4.0";
        let target = dir.path().join(format!("{version}.json"));
        let mut stale: serde_json::Value = serde_json::from_slice(&fixture(version)).unwrap();
        stale
            .as_object_mut()
            .unwrap()
            .remove("osu.Game.Rulesets.Catch.UI.Catcher");
        std::fs::write(&target, serde_json::to_vec(&stale).unwrap()).unwrap();
        let generated = fixture(version);
        let loader = LazerOffsetLoader::new(
            FakeGenerator::new(generated.clone()),
            dir.path().into(),
            fixture("2026.1.0"),
        );
        let cancel = CancellationToken::new();
        vosu_proptest::bounded!(loader.resolve(Path::new("5"), version, &cancel)).unwrap();
        vosu_proptest::bounded!(loader.resolve(Path::new("6"), version, &cancel)).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), generated);
        assert_eq!(
            *vosu_proptest::bounded!(loader.generator.calls.lock()),
            vec![(PathBuf::from("5"), version.to_owned())],
            "a complete cache must be reused after regeneration"
        );
    }

    #[tokio::test]
    async fn cache_without_the_new_results_screen_is_replaced_by_the_embedded_offsets() {
        let dir = tempfile::tempdir().unwrap();
        let embedded = crate::assets::DaemonAssets::get("offsets.json").unwrap();
        let version = LazerOffsets::embedded().unwrap().osu_version;
        let mut stale: serde_json::Value = serde_json::from_slice(&embedded.data).unwrap();
        stale
            .as_object_mut()
            .unwrap()
            .remove("osu.Game.Screens.RankingV2.SoloResultsScreenV2");
        std::fs::write(
            dir.path().join(format!("{version}.json")),
            serde_json::to_vec(&stale).unwrap(),
        )
        .unwrap();
        let loader = LazerOffsetLoader::new(
            FakeGenerator::new(Bytes::new()),
            dir.path().into(),
            Bytes::copy_from_slice(&embedded.data),
        );
        let cancel = CancellationToken::new();
        let offsets =
            vosu_proptest::bounded!(loader.resolve(Path::new("8"), &version, &cancel)).unwrap();
        assert!(offsets.solo_results_v2().is_some());
        assert!(loader.generator.calls.lock().await.is_empty());
    }

    #[tokio::test]
    async fn cancellation_interrupts_inflight_generation_without_writing_cache() {
        let dir = tempfile::tempdir().unwrap();
        let version = "2027.3.0";
        let loader = LazerOffsetLoader::new(
            FakeGenerator::new(fixture(version)),
            dir.path().into(),
            Bytes::new(),
        );
        let _hold = vosu_proptest::bounded!(loader.generator.result.lock());
        let cancel = CancellationToken::new();
        let (result, ()) = vosu_proptest::bounded!(async {
            tokio::join!(loader.resolve(Path::new("7"), version, &cancel), async {
                vosu_proptest::bounded!(loader.generator.started.notified());
                cancel.cancel();
            })
        });
        assert!(matches!(result, Err(LazerLoadError::Cancelled)));
        assert!(!loader.cache_path(version).unwrap().exists());
    }

    #[tokio::test(start_paused = true)]
    async fn local_readiness_retries_back_off_until_success() {
        let attempts = AtomicUsize::new(0);
        let started = tokio::time::Instant::now();
        // This paused-clock test intentionally covers 1,050 virtual seconds.
        // One more virtual second detects an extra/unending retry immediately.
        let offsets = vosu_proptest::bounded!(
            Duration::from_secs(1051),
            retry_pending(
                |_| async {
                    if attempts.fetch_add(1, Ordering::SeqCst) < 6 {
                        Err(LazerLoadError::Unavailable(
                            "2027.1.0".into(),
                            "assemblies not ready".into(),
                        ))
                    } else {
                        Ok(Arc::new(
                            LazerOffsets::from_json(&fixture("2027.1.0")).unwrap(),
                        ))
                    }
                },
                tokio_sleep,
                CancellationToken::new(),
            )
        )
        .unwrap();
        assert_eq!(offsets.osu_version, "2027.1.0");
        assert_eq!(attempts.load(Ordering::SeqCst), 7);
        assert_eq!(
            started.elapsed(),
            Duration::from_secs(30 + 60 + 120 + 240 + 300 + 300)
        );
    }

    #[tokio::test]
    async fn cancellation_interrupts_readiness_retry_delay() {
        let cancel = CancellationToken::new();
        let attempted = Notify::new();
        let (result, ()) = vosu_proptest::bounded!(async {
            tokio::join!(
                retry_pending(
                    |_| async {
                        attempted.notify_one();
                        Err(LazerLoadError::Unavailable(
                            "2027.1.0".into(),
                            "not ready".into(),
                        ))
                    },
                    tokio_sleep,
                    cancel.clone()
                ),
                async {
                    vosu_proptest::bounded!(attempted.notified());
                    cancel.cancel();
                }
            )
        });
        assert!(matches!(result, Err(LazerLoadError::Cancelled)));
    }

    #[tokio::test]
    async fn version_discovery_does_not_block_the_async_worker() {
        struct Identity {
            entered: Notify,
            release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
            progressed: std::sync::atomic::AtomicBool,
        }
        impl GenerationIdentity for Identity {
            fn client(&self) -> vosu_osu_model::enums::ClientType {
                vosu_osu_model::enums::ClientType::Lazer
            }
            fn pid(&self) -> u32 {
                910_600_181
            }
            fn is_alive(&self) -> bool {
                true
            }
            fn lifecycle_token(&self) -> CancellationToken {
                CancellationToken::new()
            }
            fn lazer_offsets(&self) -> Option<Arc<LazerOffsets>> {
                None
            }
            fn install_lazer_offsets(&self, _: Arc<LazerOffsets>) -> bool {
                false
            }
            fn executable_root(&self) -> Result<PathBuf, LazerLoadError> {
                self.entered.notify_one();
                let progressed = self
                    .release
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(2))
                    .is_ok();
                self.progressed.store(progressed, Ordering::Relaxed);
                Err(LazerLoadError::Cancelled)
            }
        }
        let (release, released) = std::sync::mpsc::sync_channel(1);
        let identity = Arc::new(Identity {
            entered: Notify::new(),
            release: std::sync::Mutex::new(released),
            progressed: std::sync::atomic::AtomicBool::new(false),
        });
        let dir = tempfile::tempdir().unwrap();
        let loader = Arc::new(LazerOffsetLoader::new(
            FakeGenerator::new(Bytes::new()),
            dir.path().into(),
            Bytes::new(),
        ));
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(resolve_for_instance(loader, identity.clone()), async {
                tokio::time::timeout(Duration::from_secs(3), identity.entered.notified())
                    .await
                    .expect("version discovery entered");
                let _ = release.try_send(());
            })
        })
        .await
        .expect("resolution completion deadline");
        assert!(matches!(result, Err(LazerLoadError::Cancelled)));
        assert!(
            identity.progressed.load(Ordering::Relaxed),
            "a blocked discovery must not starve the sole async worker"
        );
    }
}

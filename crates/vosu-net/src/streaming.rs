//! Hardened streaming HTTP and ZIP installation shared by every downloader.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::StreamExt;
use serde::de::DeserializeOwned;
use thiserror::Error;
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;
use url::{Host, Url};

mod policy;
mod redirect;
use redirect::redirect_target;
mod request;
mod tls;
pub use policy::{
    MetadataAccept, Origin, RequestCredential, RequestPolicy, RequestPurpose, SourcePolicy,
};

pub type ResolverFuture<'a> = Pin<Box<dyn Future<Output = io::Result<Vec<IpAddr>>> + Send + 'a>>;

pub type SleepFuture<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

pub trait TimeSource: Send + Sync {
    fn sleep(&self, duration: Duration) -> SleepFuture<'_>;
}

#[derive(Debug, Default)]
pub struct TokioTime;
impl TimeSource for TokioTime {
    fn sleep(&self, duration: Duration) -> SleepFuture<'_> {
        Box::pin(tokio::time::sleep(duration))
    }
}

pub trait AddressResolver: Send + Sync {
    fn resolve<'a>(&'a self, host: &'a str) -> ResolverFuture<'a>;
}

#[derive(Debug, Default)]
pub struct SystemResolver;
impl AddressResolver for SystemResolver {
    fn resolve<'a>(&'a self, host: &'a str) -> ResolverFuture<'a> {
        Box::pin(async move {
            let addresses = tokio::net::lookup_host((host, 0)).await?;
            Ok(addresses
                .map(|address| normalize_ip(address.ip()))
                .collect())
        })
    }
}

#[cfg(feature = "test-harness")]
#[derive(Clone, Debug)]
pub struct LoopbackHarnessPolicy {
    reserved_hosts: Arc<[String]>,
    allowed_sockets: Arc<[SocketAddr]>,
}

#[derive(Clone, Debug)]
pub enum DestinationPolicy {
    PublicOnly,
    #[cfg(feature = "test-harness")]
    LoopbackHarness(LoopbackHarnessPolicy),
}

#[cfg(feature = "test-harness")]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TestNetworkEndpoints {
    pub catalog: String,
    pub release: String,
    pub offsets_base: String,
}

#[cfg(feature = "test-harness")]
#[derive(Clone)]
pub struct TestNetworkConfig {
    resolver: Arc<dyn AddressResolver>,
    reserved_hosts: Arc<[String]>,
    allowed_sockets: Arc<[SocketAddr]>,
    endpoints: Option<TestNetworkEndpoints>,
}

#[cfg(feature = "test-harness")]
impl TestNetworkConfig {
    pub fn new(
        resolver: Arc<dyn AddressResolver>,
        reserved_hosts: impl Into<Arc<[String]>>,
        allowed_sockets: impl Into<Arc<[SocketAddr]>>,
    ) -> Result<Self, NetworkError> {
        let reserved_hosts: Arc<[String]> = reserved_hosts
            .into()
            .iter()
            .map(|host| host.trim_end_matches('.').to_ascii_lowercase())
            .collect::<Vec<_>>()
            .into();
        let allowed_sockets: Arc<[SocketAddr]> = allowed_sockets
            .into()
            .iter()
            .map(|socket| SocketAddr::new(normalize_ip(socket.ip()), socket.port()))
            .collect::<Vec<_>>()
            .into();
        if reserved_hosts.is_empty()
            || allowed_sockets.is_empty()
            || reserved_hosts
                .iter()
                .any(|host| host.is_empty() || !host.ends_with(".invalid"))
            || allowed_sockets
                .iter()
                .any(|socket| !socket.ip().is_loopback())
        {
            return Err(NetworkError::Destination(
                "invalid test-harness network configuration".into(),
            ));
        }
        Ok(Self {
            resolver,
            reserved_hosts,
            allowed_sockets,
            endpoints: None,
        })
    }

    pub fn with_endpoints(mut self, endpoints: TestNetworkEndpoints) -> Result<Self, NetworkError> {
        for endpoint in [
            &endpoints.catalog,
            &endpoints.release,
            &endpoints.offsets_base,
        ] {
            let url = Url::parse(endpoint)?;
            let host = url
                .host_str()
                .unwrap_or_default()
                .trim_end_matches('.')
                .to_ascii_lowercase();
            let port = url
                .port_or_known_default()
                .ok_or_else(|| NetworkError::Destination("test endpoint has no port".into()))?;
            if !self.reserved_hosts.iter().any(|reserved| reserved == &host)
                || !self
                    .allowed_sockets
                    .iter()
                    .any(|socket| socket.port() == port)
                || !matches!(url.scheme(), "http" | "https")
            {
                return Err(NetworkError::Destination(
                    "test endpoint is outside the reserved exact-listener policy".into(),
                ));
            }
        }
        self.endpoints = Some(endpoints);
        Ok(self)
    }

    pub fn endpoints(&self) -> Option<&TestNetworkEndpoints> {
        self.endpoints.as_ref()
    }

    pub(crate) fn into_parts(self) -> (Arc<dyn AddressResolver>, DestinationPolicy) {
        let policy = DestinationPolicy::LoopbackHarness(LoopbackHarnessPolicy {
            reserved_hosts: self.reserved_hosts,
            allowed_sockets: self.allowed_sockets,
        });
        (self.resolver, policy)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Deadlines {
    pub connect: Duration,
    pub idle: Duration,
    pub total: Duration,
}
impl Default for Deadlines {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(10),
            idle: Duration::from_secs(30),
            total: Duration::from_secs(300),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DownloadLimits {
    pub max_bytes: u64,
    pub max_redirects: usize,
}
impl Default for DownloadLimits {
    fn default() -> Self {
        Self {
            max_bytes: 1024 * 1024 * 1024,
            max_redirects: 5,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ZipLimits {
    pub max_entries: usize,
    pub max_expanded_bytes: u64,
}
impl Default for ZipLimits {
    fn default() -> Self {
        Self {
            max_entries: 100_000,
            max_expanded_bytes: 2 * 1024 * 1024 * 1024,
        }
    }
}

/// Body and final URL may contain private data; diagnostics omit both.
pub struct NetworkResponse {
    pub status: u16,
    pub body: Bytes,
    pub final_url: Url,
}

impl std::fmt::Debug for NetworkResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetworkResponse")
            .field("status", &self.status)
            .field("body_bytes", &self.body.len())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Error)]
pub enum NetworkError {
    #[error("invalid request policy")]
    InvalidPolicy,
    #[error("invalid credential")]
    InvalidCredential,
    #[error("invalid URL: {0}")]
    Url(#[from] url::ParseError),
    #[error("only HTTPS URLs are allowed")]
    Scheme,
    #[error("destination is not permitted: {0}")]
    Destination(String),
    #[error("DNS resolution failed: {0}")]
    Resolve(#[source] io::Error),
    #[error("request failed")]
    Request(#[source] reqwest::Error),
    #[error("request timed out")]
    Timeout,
    #[error("request was cancelled")]
    Cancelled,
    #[error("redirect has no valid Location header")]
    RedirectLocation,
    #[error("too many redirects")]
    RedirectLimit,
    #[error("HTTPS redirect downgrade is forbidden")]
    Downgrade,
    #[error("response status {0}")]
    Status(u16),
    #[error("response exceeds {0} bytes")]
    TooLarge(u64),
    #[error("I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("JSON decoding failed: {0}")]
    Json(#[from] serde_json::Error),
    #[error("ZIP failed: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("unsafe ZIP entry: {0}")]
    UnsafeZip(String),
    #[error("response is not a ZIP archive")]
    NotZip,
}

impl From<reqwest::Error> for NetworkError {
    fn from(error: reqwest::Error) -> Self {
        Self::Request(error.without_url())
    }
}

#[derive(Clone)]
pub struct StreamingClient {
    resolver: Arc<dyn AddressResolver>,
    policy: DestinationPolicy,
    deadlines: Deadlines,
    clock: Arc<dyn TimeSource>,
    limits: DownloadLimits,
}

impl StreamingClient {
    pub fn production() -> Self {
        Self::new(
            Arc::new(SystemResolver),
            DestinationPolicy::PublicOnly,
            Deadlines::default(),
            DownloadLimits::default(),
        )
    }
    pub fn new(
        resolver: Arc<dyn AddressResolver>,
        policy: DestinationPolicy,
        deadlines: Deadlines,
        limits: DownloadLimits,
    ) -> Self {
        Self {
            resolver,
            policy,
            deadlines,
            limits,
            clock: Arc::new(TokioTime),
        }
    }

    #[cfg(feature = "test-harness")]
    pub fn for_test_network(
        config: TestNetworkConfig,
        deadlines: Deadlines,
        limits: DownloadLimits,
    ) -> Self {
        let (resolver, policy) = config.into_parts();
        Self::new(resolver, policy, deadlines, limits)
    }

    pub fn with_time_source(mut self, clock: Arc<dyn TimeSource>) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_deadlines_and_limits(
        mut self,
        deadlines: Deadlines,
        limits: DownloadLimits,
    ) -> Self {
        self.deadlines = deadlines;
        self.limits = limits;
        self
    }

    pub async fn request_bytes(
        &self,
        url: &str,
        user_agent: &str,
        cancel: &CancellationToken,
    ) -> Result<NetworkResponse, NetworkError> {
        self.with_total(self.request_inner(url, user_agent, cancel, None, None))
            .await
    }

    /// Request-local source authority; probes never authenticate and have a 5s cap.
    pub async fn request_scoped(
        &self,
        url: &str,
        user_agent: &str,
        policy: &RequestPolicy,
        credential: Option<&RequestCredential>,
        cancel: &CancellationToken,
    ) -> Result<NetworkResponse, NetworkError> {
        policy.validate_initial(&Url::parse(url)?)?;
        if policy.purpose == RequestPurpose::Probe && credential.is_some() {
            return Err(NetworkError::InvalidPolicy);
        }
        let future = self.with_total(self.request_inner(
            url,
            user_agent,
            cancel,
            None,
            Some((policy, credential)),
        ));
        if policy.purpose == RequestPurpose::Probe {
            wait_for(self.clock.as_ref(), Duration::from_secs(5), future).await?
        } else {
            future.await
        }
    }

    pub async fn request_json<T: DeserializeOwned>(
        &self,
        url: &str,
        user_agent: &str,
        cancel: &CancellationToken,
    ) -> Result<T, NetworkError> {
        let response = self.request_bytes(url, user_agent, cancel).await?;
        if !(200..300).contains(&response.status) {
            return Err(NetworkError::Status(response.status));
        }
        Ok(serde_json::from_slice(&response.body)?)
    }

    pub async fn download_atomic(
        &self,
        url: &str,
        user_agent: &str,
        destination: &Path,
        cancel: &CancellationToken,
    ) -> Result<(), NetworkError> {
        let parent = destination.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "destination has no parent")
        })?;
        tokio::fs::create_dir_all(parent).await?;
        let temp = tempfile::Builder::new()
            .prefix(".download-")
            .suffix(".part")
            .tempfile_in(parent)?;
        let (file, path) = temp.keep().map_err(|error| error.error)?;
        let path_guard = PartialFile(path.clone());
        let file = tokio::fs::File::from_std(file);
        let response = self
            .with_total(self.request_inner(url, user_agent, cancel, Some(file), None))
            .await?;
        if !(200..300).contains(&response.status) {
            return Err(NetworkError::Status(response.status));
        }
        if cancel.is_cancelled() {
            return Err(NetworkError::Cancelled);
        }
        let synced = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)?;
        synced.sync_all()?;
        drop(synced);
        vosu_sys::platform::atomic_replace(&path, destination)?;
        drop(path_guard);
        Ok(())
    }

    async fn with_total<T>(
        &self,
        future: impl Future<Output = Result<T, NetworkError>>,
    ) -> Result<T, NetworkError> {
        tokio::select! {
            result = future => result,
            () = self.clock.sleep(self.deadlines.total) => Err(NetworkError::Timeout),
        }
    }
}

async fn wait_for<T>(
    clock: &dyn TimeSource,
    duration: Duration,
    future: impl Future<Output = T>,
) -> Result<T, NetworkError> {
    tokio::select! {
        result = future => Ok(result),
        () = clock.sleep(duration) => Err(NetworkError::Timeout),
    }
}

struct PartialFile(PathBuf);
impl Drop for PartialFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

struct PartialDirectory(PathBuf);
impl Drop for PartialDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Normalize IPv4-mapped IPv6 without treating arbitrary IPv4-compatible IPv6
/// addresses as IPv4.
pub fn normalize_ip(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V6(value) => value
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(value)),
        other => other,
    }
}

pub fn is_global_unicast(address: IpAddr) -> bool {
    match normalize_ip(address) {
        IpAddr::V4(value) => {
            let [a, b, c, _] = value.octets();
            !(a == 0
                || a == 10
                || a == 127
                || a >= 224
                || (a == 100 && (64..=127).contains(&b))
                || (a == 169 && b == 254)
                || (a == 172 && (16..=31).contains(&b))
                || (a == 192 && b == 168)
                || (a == 192 && b == 0)
                || (a == 192 && b == 88 && c == 99)
                || (a == 198 && (b == 18 || b == 19))
                || (a == 198 && b == 51 && c == 100)
                || (a == 203 && b == 0 && c == 113))
        }
        IpAddr::V6(value) => {
            let s = value.segments();
            if value.is_unspecified() || value.is_loopback() || value.is_multicast() {
                return false;
            }
            if (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80 {
                return false;
            }
            // Only the RFC 6052 well-known 64:ff9b::/96 prefix embeds IPv4.
            // The rest of 64:ff9b::/32, including local-use 64:ff9b:1::/48,
            // is special-purpose and is never accepted.
            if s[0] == 0x64 && s[1] == 0xff9b {
                if s[2..6] != [0, 0, 0, 0] {
                    return false;
                }
                let v4 =
                    Ipv4Addr::new((s[6] >> 8) as u8, s[6] as u8, (s[7] >> 8) as u8, s[7] as u8);
                return is_global_unicast(IpAddr::V4(v4));
            }
            if s[0] == 0x2001 && s[1] == 0x0db8 {
                return false;
            }
            if (s[0] & 0xe000) != 0x2000 || s[0] == 0x3fff || s[0] == 0x2002 {
                return false;
            }
            // IANA special-purpose 2001::/23; only documented global exceptions.
            if s[0] == 0x2001 && s[1] <= 0x1ff {
                return s[1] == 3 || (s[1] == 4 && s[2] == 0x112);
            }
            true
        }
    }
}

mod archive;
mod zip_preflight;

pub use archive::{
    StagedTree, extract_zip_atomic, extract_zip_atomic_validated, extract_zip_staged,
    rename_directory_no_replace, replace_directory,
};
pub use archive::{
    open_preflighted_zip, preflight_zip_entries, validate_zip_entry, zip_entry_unix_mode,
};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_staged;

//! Separate trusted dashboard pages from untrusted overlay scripts without moving overlay storage.
use super::{
    auth::{AuthorizationDecision, RequestHeaders},
    routes::RequestAuthorizer,
};
use axum::http::{HeaderMap, header};
use parking_lot::RwLock;
use std::sync::Arc;
use subtle::ConstantTimeEq;

pub struct Origins {
    pub overlay: RwLock<String>,
    pub dashboard: RwLock<String>,
    listeners: RwLock<Option<[tokio::sync::watch::Receiver<super::runtime::ListenerState>; 2]>>,
    pub csrf: String,
    pub previous_dashboard: RwLock<Option<String>>,
    dev_tool_origins: RwLock<crate::config::DevToolOrigins>,
    /// A7.3: false when the dashboard is off for this run. Its origin is then
    /// never trusted, and the overlay listener's dashboard discovery and
    /// redirects are 404, since nothing of ours serves that origin.
    dashboard_enabled: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DashboardAuthorization {
    Allowed,
    TokenMismatch,
    Forbidden,
}

impl Origins {
    pub fn new(overlay: String, dashboard: String) -> std::io::Result<Self> {
        let mut random = [0u8; 32];
        getrandom::fill(&mut random).map_err(std::io::Error::other)?;
        Ok(Self {
            overlay: RwLock::new(overlay.trim_end_matches('/').to_owned()),
            dashboard: RwLock::new(dashboard.trim_end_matches('/').to_owned()),
            csrf: random.iter().map(|v| format!("{v:02x}")).collect(),
            listeners: RwLock::new(None),
            previous_dashboard: RwLock::new(None),
            dev_tool_origins: RwLock::default(),
            dashboard_enabled: true,
        })
    }
    /// These origins for a run with the dashboard off (A7.3).
    pub fn without_dashboard(mut self) -> Self {
        self.dashboard_enabled = false;
        self
    }
    pub fn dashboard_enabled(&self) -> bool {
        self.dashboard_enabled
    }
    pub(crate) fn set_dev_tool_origins(&self, origins: &crate::config::DevToolOrigins) {
        let mut current = self.dev_tool_origins.write();
        if *current != *origins {
            current.clone_from(origins);
        }
    }

    pub(super) fn is_dev_tool_origin(&self, origin: &str) -> bool {
        self.dev_tool_origins.read().contains(origin)
    }
    pub fn observe_listeners(
        &self,
        overlay: tokio::sync::watch::Receiver<super::runtime::ListenerState>,
        dashboard: tokio::sync::watch::Receiver<super::runtime::ListenerState>,
    ) {
        *self.listeners.write() = Some([overlay, dashboard]);
    }
    fn effective(&self, dashboard: bool) -> Option<String> {
        let listeners = self.listeners.read();
        let state = listeners.as_ref()?[usize::from(dashboard)].borrow();
        let effective = state.effective.as_ref()?;
        Some(
            crate::desktop::dashboard_url(&effective.target.host, effective.address.port())
                .trim_end_matches('/')
                .to_owned(),
        )
    }
    pub fn overlay(&self) -> String {
        self.effective(false)
            .unwrap_or_else(|| self.overlay.read().clone())
    }
    /// The overlay listener's effective origin, as [`Self::overlay`] reports
    /// it once bound, or `None` while it is not bound (no configured
    /// fallback): what `vosu.overlayhost.overlays.query` reports.
    pub fn overlay_listener(&self) -> Option<String> {
        self.effective(false)
    }
    pub fn dashboard(&self) -> String {
        self.effective(true)
            .unwrap_or_else(|| self.dashboard.read().clone())
    }
    pub fn dashboard_target_matches(&self, host: &str, port: u16) -> bool {
        self.target_matches(true, host, port)
    }
    pub fn overlay_target_matches(&self, host: &str, port: u16) -> bool {
        self.target_matches(false, host, port)
    }
    fn target_matches(&self, dashboard: bool, host: &str, port: u16) -> bool {
        let listeners = self.listeners.read();
        let Some(listeners) = listeners.as_ref() else {
            return false;
        };
        listeners[usize::from(dashboard)]
            .borrow()
            .effective
            .as_ref()
            .is_some_and(|effective| effective.target.host == host && effective.target.port == port)
    }
    fn accepts_ip(&self, dashboard: bool, ip: std::net::IpAddr) -> bool {
        let listeners = self.listeners.read();
        let Some(listeners) = listeners.as_ref() else {
            return false;
        };
        let state = listeners[usize::from(dashboard)].borrow();
        state.effective.as_ref().is_some_and(|effective| {
            effective.address.ip().is_unspecified()
                || vosu_net::normalize_ip(effective.address.ip()) == vosu_net::normalize_ip(ip)
        })
    }
    // Only accept the effective configured hostname or a loopback alias, never arbitrary Host.
    pub fn safe_origin(
        &self,
        dashboard: bool,
        headers: &HeaderMap,
        local_ip: Option<std::net::IpAddr>,
    ) -> String {
        let configured = if dashboard {
            self.dashboard()
        } else {
            self.overlay()
        };
        let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) else {
            return configured;
        };
        let Ok(incoming) = url::Url::parse(&format!("http://{host}")) else {
            return configured;
        };
        let Ok(mut target) = url::Url::parse(&configured) else {
            return configured;
        };
        let name = incoming.host_str().unwrap_or_default();
        let loopback = |name: &str| {
            name == "localhost"
                || name
                    .trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        };
        let transport_host = local_ip.is_some_and(|local| {
            self.accepts_ip(dashboard, local)
                && name
                    .trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|host| vosu_net::normalize_ip(host) == vosu_net::normalize_ip(local))
        });
        if incoming.username().is_empty()
            && incoming.password().is_none()
            && incoming.path() == "/"
            && incoming.query().is_none()
            && incoming.fragment().is_none()
            && (name == target.host_str().unwrap_or_default()
                || (loopback(name) && loopback(target.host_str().unwrap_or_default()))
                || transport_host)
        {
            let _ = target.set_host(Some(name));
        }
        target.origin().ascii_serialization()
    }
    pub(super) fn authorize_management(
        &self,
        headers: &HeaderMap,
        local_ip: Option<std::net::IpAddr>,
    ) -> DashboardAuthorization {
        let origin_ok = super::auth::MutationAuthorization::from_headers(headers).0
            && headers
                .get(header::HOST)
                .and_then(|h| h.to_str().ok())
                .is_some_and(|host| {
                    format!("http://{host}") == self.safe_origin(true, headers, local_ip)
                });
        if !origin_ok {
            return DashboardAuthorization::Forbidden;
        }
        let mut tokens = headers.get_all("x-vosu-csrf").iter();
        match (tokens.next(), tokens.next()) {
            (Some(token), None) if bool::from(token.as_bytes().ct_eq(self.csrf.as_bytes())) => {
                DashboardAuthorization::Allowed
            }
            (Some(_), None) => DashboardAuthorization::TokenMismatch,
            _ => DashboardAuthorization::Forbidden,
        }
    }
    pub fn page_context(&self, headers: &HeaderMap, local_ip: Option<std::net::IpAddr>) -> String {
        let context = serde_json::json!({
            "overlayOrigin": self.safe_origin(false, headers, local_ip),
            "csrf": self.csrf,
            "rollbackOrigin": self.previous_dashboard.read().clone(),
        })
        .to_string()
        .replace('<', "\\u003c");
        format!(r#"<script id="vosu-context" type="application/json">{context}</script>"#)
    }
}

pub struct OriginAuthorizer {
    pub inner: Arc<dyn RequestAuthorizer>,
    pub origins: Arc<Origins>,
    pub dashboard: bool,
}
impl RequestAuthorizer for OriginAuthorizer {
    fn authorize(
        &self,
        peer: std::net::IpAddr,
        headers: RequestHeaders<'_>,
    ) -> AuthorizationDecision {
        let mut decision = self.inner.authorize(peer, headers);
        if decision.peer_ok
            && !decision.header_ok
            && self.origins.dashboard_enabled
            && let Some(source) = headers
                .origin
                .or(headers.referer)
                .and_then(|v| url::Url::parse(v).ok())
            && let Ok(dashboard) = url::Url::parse(&self.origins.dashboard())
            && source.origin() == dashboard.origin()
        {
            decision.header_ok = true;
        }
        decision
    }
    fn host_known(&self, host: &url::Host<String>) -> bool {
        self.inner.host_known(host)
    }
    fn origins(&self) -> Option<(&Origins, bool)> {
        Some((&self.origins, self.dashboard))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wildcard_redirects_and_management_use_only_transport_observed_local_hosts() {
        use crate::server::runtime::{EffectiveListener, ListenTarget, ListenerState};
        let origins = Origins::new(
            "http://127.0.0.1:24860".into(),
            "http://127.0.0.1:24861".into(),
        )
        .unwrap();
        let state = |port| ListenerState {
            effective: Some(EffectiveListener {
                target: ListenTarget::new("0.0.0.0", port),
                address: format!("0.0.0.0:{port}").parse().unwrap(),
            }),
            ..ListenerState::default()
        };
        let (_, overlay) = tokio::sync::watch::channel(state(24860));
        let (_, dashboard) = tokio::sync::watch::channel(state(24861));
        origins.observe_listeners(overlay, dashboard);
        let local = Some("192.168.1.7".parse().unwrap());
        assert_eq!(origins.dashboard(), "http://127.0.0.1:24861");
        for (host, expected, authorized) in [
            ("192.168.1.7:24861", "http://192.168.1.7:24861", true),
            ("192.168.1.99:24861", "http://127.0.0.1:24861", false),
            ("attacker.invalid:24861", "http://127.0.0.1:24861", false),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(header::HOST, host.parse().unwrap());
            headers.insert(header::ORIGIN, format!("http://{host}").parse().unwrap());
            headers.insert("x-vosu-csrf", origins.csrf.parse().unwrap());
            assert_eq!(origins.safe_origin(true, &headers, local), expected);
            assert_eq!(
                origins.authorize_management(&headers, local) == DashboardAuthorization::Allowed,
                authorized
            );
        }
    }

    #[test]
    fn a_dashboard_origin_never_admits_or_is_read_for_a_refused_peer() {
        let dashboard = "http://127.0.0.1:24861";
        let authorizer = OriginAuthorizer {
            inner: Arc::new(crate::server::auth::AuthorizationPolicy::new(
                "192.168.1.7",
                "localhost",
            )),
            origins: Arc::new(
                Origins::new("http://127.0.0.1:24860".into(), dashboard.into()).unwrap(),
            ),
            dashboard: false,
        };
        let headers = RequestHeaders {
            origin: Some(dashboard),
            referer: None,
        };
        for (peer, admitted) in [("192.168.1.7", true), ("203.0.113.9", false)] {
            assert_eq!(
                authorizer.authorize(peer.parse().unwrap(), headers),
                AuthorizationDecision {
                    peer_ok: admitted,
                    header_ok: admitted,
                },
                "{peer}"
            );
        }
    }

    #[test]
    fn overlay_listener_reports_only_the_bound_effective_origin() {
        use crate::server::runtime::{EffectiveListener, ListenTarget, ListenerState};
        let origins = Origins::new(
            "http://configured.invalid:1".into(),
            "http://127.0.0.1:24861".into(),
        )
        .unwrap();
        // No listener observed yet: no configured fallback.
        assert_eq!(origins.overlay_listener(), None);
        let bound = |host: &str, address: &str| ListenerState {
            effective: Some(EffectiveListener {
                target: ListenTarget::new(
                    host,
                    address.parse::<std::net::SocketAddr>().unwrap().port(),
                ),
                address: address.parse().unwrap(),
            }),
            ..ListenerState::default()
        };
        let (overlay, receiver) = tokio::sync::watch::channel(ListenerState::default());
        let (_dashboard, dashboard) = tokio::sync::watch::channel(ListenerState::default());
        origins.observe_listeners(receiver, dashboard);
        assert_eq!(origins.overlay_listener(), None);
        overlay.send_replace(bound("127.0.0.1", "127.0.0.1:24050"));
        assert_eq!(
            origins.overlay_listener().as_deref(),
            Some("http://127.0.0.1:24050")
        );
        // A rebind is reported by the next read; wildcards name loopback.
        overlay.send_replace(bound("0.0.0.0", "0.0.0.0:24070"));
        assert_eq!(
            origins.overlay_listener().as_deref(),
            Some("http://127.0.0.1:24070")
        );
        overlay.send_replace(bound("::", "[::]:24071"));
        assert_eq!(
            origins.overlay_listener().as_deref(),
            Some("http://[::1]:24071")
        );
        overlay.send_replace(ListenerState::default());
        assert_eq!(origins.overlay_listener(), None);
        assert_eq!(origins.overlay(), "http://configured.invalid:1");
    }
}

//! Requests that any website could have caused through the user's browser.
use super::{super::auth, *};
use std::sync::Mutex;

/// Set once per request, after admission. Such a request reads game data and
/// overlays, but no secrets. State and calculation routes, which have none,
/// skip it.
#[derive(Clone, Copy)]
pub(in crate::server) struct Untrusted(bool);

impl Untrusted {
    /// A request that never passed [`classify`] counts as untrusted.
    pub(in crate::server) fn of<B>(request: &axum::http::Request<B>) -> bool {
        request.extensions().get::<Self>().is_none_or(|mark| mark.0)
    }
}

pub(super) fn classify(
    authorization: &dyn RequestAuthorizer,
    dashboard: bool,
    request: &Request,
) -> Untrusted {
    // The dashboard listener has already compared `Host` with its own name.
    Untrusted(
        auth::opaque_origin(request.headers())
            || !(dashboard || addressed_to_vosu(authorization, request)),
    )
}

/// Whether every name the request gives for its target is vosu's
/// ([`auth::AuthorizationPolicy::host_known`]). Forwarded names are not looked
/// at. No browser leaves `Host` out, so a request without one is from a program.
fn addressed_to_vosu(authorization: &dyn RequestAuthorizer, request: &Request) -> bool {
    let mut hosts = request.headers().get_all(header::HOST).iter();
    let host = hosts.next().map(|value| value.to_str().unwrap_or_default());
    if hosts.next().is_some() {
        return false;
    }
    let target = request
        .uri()
        .authority()
        .map(|authority| authority.as_str());
    [host, target].into_iter().flatten().all(|name| {
        let Some(host) = auth::parse_host(name) else {
            return false;
        };
        let known = authorization.host_known(&host);
        if !known {
            warn_once(&host.to_string());
        }
        known
    })
}

/// Names the setting for a LAN name the user forgot to list. A website can make
/// up names, so only the first few are reported.
fn warn_once(name: &str) {
    const MAX_NAMES: usize = 16;
    const MAX_DNS_NAME: usize = 253;
    static REPORTED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut reported = REPORTED.lock().unwrap_or_else(|p| p.into_inner());
    if name.len() > MAX_DNS_NAME
        || reported.len() == MAX_NAMES
        || reported.iter().any(|known| known == name)
    {
        return;
    }
    reported.push(name.to_owned());
    tracing::warn!(
        "vosu was opened as \"{name}\", a name it does not know. Overlays opened that way do not get saved passwords. If the name is yours, add it to ALLOWED_IPS in the settings. If not, a website may have tried to reach vosu."
    );
}

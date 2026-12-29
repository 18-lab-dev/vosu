//! Requests that any website could have caused through the user's browser.
use super::{super::auth, *};

/// Set once per request, after admission. Such a request reads game data and
/// overlays, but no secrets.
#[derive(Clone, Copy)]
pub(in crate::server) struct Untrusted(bool);

impl Untrusted {
    #[cfg(test)]
    pub(in crate::server) fn no() -> Self {
        Self(false)
    }

    /// A request that never passed [`classify`] counts as untrusted.
    pub(in crate::server) fn of(request: &Request) -> bool {
        request.extensions().get::<Self>().is_none_or(|mark| mark.0)
    }
}

pub(super) fn classify(authorization: &dyn RequestAuthorizer, request: &Request) -> Untrusted {
    // The dashboard listener has already compared `Host` with its own name.
    let dashboard = authorization
        .origins()
        .is_some_and(|(_, dashboard)| dashboard);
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
        if !known && let Some((origins, _)) = authorization.origins() {
            origins.warn_unknown_host(&host.to_string());
        }
        known
    })
}

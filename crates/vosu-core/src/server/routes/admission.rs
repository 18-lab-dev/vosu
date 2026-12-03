use super::*;

pub(super) fn allowed(
    providers: &RouteProviders,
    request: &Request,
    peer: Option<SocketAddr>,
    endpoint: Option<Endpoint>,
    listener: Option<(&super::super::origins::Origins, bool)>,
    local_ip: Option<IpAddr>,
    tool_origin_allowed: bool,
) -> bool {
    let request_headers = request.headers();
    let header_text = |name: &HeaderName| {
        request_headers.get(name).map(|value| {
            // Keep malformed present headers distinct from missing ones.
            value.to_str().unwrap_or("\0")
        })
    };
    let headers = RequestHeaders {
        origin: header_text(&header::ORIGIN),
        referer: header_text(&header::REFERER),
    };
    let peer = peer
        .map(|address| address.ip())
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    let decision = providers.authorization.authorize(peer, headers);
    if !decision.peer_ok {
        return false;
    }
    if decision.header_ok || tool_origin_allowed {
        return true;
    }
    let dashboard_source = listener.is_some_and(|(origins, _)| {
        origins.dashboard_enabled()
            && headers
                .origin
                .or(headers.referer)
                .and_then(|value| url::Url::parse(value).ok())
                .is_some_and(|source| {
                    source.origin().ascii_serialization()
                        == origins.safe_origin(true, request_headers, local_ip)
                })
    });
    if dashboard_source
        || (*request.method() == Method::GET && request.uri().path() == "/api/dashboard")
    {
        return true;
    }
    let key_route = (*request.method() == Method::POST
        && matches!(endpoint, Some(Endpoint::CounterSettings)))
        || request.uri().path() == "/websocket/commands";
    key_route
        && (super::super::api_keys::presented(request_headers, true).is_ok_and(|k| k.is_some())
            || request_headers
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.split_once(' '))
                .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer")))
}

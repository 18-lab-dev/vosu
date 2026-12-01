use super::*;

pub(super) fn allowed(
    providers: &RouteProviders,
    request: &Request,
    local_ip: Option<IpAddr>,
    tool_origin_allowed: bool,
) -> bool {
    let header_text = |name: HeaderName| {
        request.headers().get(&name).map(|value| {
            // Keep malformed present headers distinct from missing ones.
            value.to_str().unwrap_or("\0")
        })
    };
    let headers = RequestHeaders {
        origin: header_text(header::ORIGIN),
        referer: header_text(header::REFERER),
    };
    let peer = request_peer(request)
        .map(|address| address.ip())
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    let decision = providers.authorization.authorize(peer, headers);
    let dashboard_source = !decision.header_ok
        && providers
            .authorization
            .origins()
            .is_some_and(|(origins, _)| {
                origins.dashboard_enabled()
                    && headers
                        .origin
                        .or(headers.referer)
                        .and_then(|value| url::Url::parse(value).ok())
                        .is_some_and(|source| {
                            source.origin().ascii_serialization()
                                == origins.safe_origin(true, request.headers(), local_ip)
                        })
            });
    let key_route = (request.method() == Method::POST
        && matches!(
            classify(request.method(), request.uri().path()),
            Some(Endpoint::CounterSettings)
        ))
        || request.uri().path() == "/websocket/commands";
    decision.peer_ok
        && (decision.header_ok
            || dashboard_source
            || tool_origin_allowed
            || (request.method() == Method::GET && request.uri().path() == "/api/dashboard")
            || (key_route
                && (super::super::api_keys::presented(request.headers(), true)
                    .is_ok_and(|k| k.is_some())
                    || request
                        .headers()
                        .get(header::AUTHORIZATION)
                        .and_then(|value| value.to_str().ok())
                        .and_then(|value| value.split_once(' '))
                        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer")))))
}

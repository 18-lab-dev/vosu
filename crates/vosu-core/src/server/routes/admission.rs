use super::*;

pub(super) enum Refusal {
    Forbidden,
    /// `Origin` or `Referer` is longer than any real one.
    HeaderTooLong,
}

/// The answer to [`Refusal::HeaderTooLong`].
pub(super) fn header_too_long(api_v1: bool) -> Response {
    const STATUS: StatusCode = StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE;
    const MESSAGE: &str = "Origin or Referer too long";
    if api_v1 {
        super::super::api_v1::error::error(STATUS, "invalid_request", MESSAGE)
    } else {
        json(STATUS, error_json(MESSAGE))
    }
}

/// Peer policy, then the `Origin` and `Referer` length limits, then their
/// contents. Handlers read both headers again, so neither may be oversized.
pub(super) fn admit(
    providers: &RouteProviders,
    request: &Request,
    peer: Option<SocketAddr>,
    endpoint: Option<Endpoint>,
    listener: Option<(&super::super::origins::Origins, bool)>,
    local_ip: Option<IpAddr>,
    tool_origin_allowed: bool,
) -> Result<(), Refusal> {
    let request_headers = request.headers();
    let oversized = [
        (header::ORIGIN, MAX_ORIGIN_BYTES),
        (header::REFERER, MAX_REFERER_BYTES),
    ]
    .iter()
    .any(|(name, limit)| {
        request_headers
            .get_all(name)
            .iter()
            .any(|value| value.len() > *limit)
    });
    let header_text = |name: &HeaderName| {
        request_headers.get(name).map(|value| {
            // Keep malformed present headers distinct from missing ones.
            value.to_str().unwrap_or("\0")
        })
    };
    let headers = if oversized {
        RequestHeaders::default()
    } else {
        RequestHeaders {
            origin: header_text(&header::ORIGIN),
            referer: header_text(&header::REFERER),
        }
    };
    let peer = peer
        .map(|address| address.ip())
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    let decision = providers.authorization.authorize(peer, headers);
    if !decision.peer_ok {
        return Err(Refusal::Forbidden);
    }
    if oversized {
        return Err(Refusal::HeaderTooLong);
    }
    if decision.header_ok || tool_origin_allowed {
        return Ok(());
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
        return Ok(());
    }
    let key_route = (*request.method() == Method::POST
        && matches!(endpoint, Some(Endpoint::CounterSettings)))
        || request.uri().path() == "/websocket/commands";
    let key_presented = key_route
        && (super::super::api_keys::presented(request_headers, true).is_ok_and(|k| k.is_some())
            || request_headers
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.split_once(' '))
                .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer")));
    if key_presented {
        Ok(())
    } else {
        Err(Refusal::Forbidden)
    }
}

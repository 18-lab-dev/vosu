//! Exact cross-origin access for the tool launch exchange and development clients.
use super::*;

pub(super) const SESSION_PATH: &str = "/tools/_host/v1/session";

/// This witness never grants action authority; a valid tool session and its
/// capability grants are still required. Native broker auth cannot use it.
#[derive(Clone)]
pub(in crate::server) struct DevToolOrigin(pub(in crate::server) HeaderValue);

pub(super) fn development_origin(
    origins: Option<(&super::super::origins::Origins, bool)>,
    request: &Request,
) -> Option<DevToolOrigin> {
    let (origins, false) = origins? else {
        return None;
    };
    let value = origin(request)?;
    origins
        .is_dev_tool_origin(value.to_str().ok()?)
        .then(|| DevToolOrigin(value.clone()))
}

fn origin(request: &Request) -> Option<&HeaderValue> {
    let mut values = request.headers().get_all(header::ORIGIN).iter();
    let value = values.next()?;
    values.next().is_none().then_some(value)
}

pub(super) fn exchange_origin(
    configured: Option<(&super::super::origins::Origins, bool)>,
    request: &Request,
    local_ip: Option<IpAddr>,
    dev_origin: Option<&DevToolOrigin>,
) -> Result<Option<HeaderValue>, ()> {
    if !request.headers().contains_key(header::ORIGIN) {
        return Ok(None);
    }
    let value = origin(request).ok_or(())?;
    if dev_origin.is_some() || MutationAuthorization::from_headers(request.headers()).0 {
        return Ok(Some(value.clone()));
    }
    let dashboard = configured.is_some_and(|(origins, _)| {
        origins.dashboard_enabled()
            && value.as_bytes()
                == origins
                    .safe_origin(true, request.headers(), local_ip)
                    .as_bytes()
    });
    dashboard.then(|| Some(value.clone())).ok_or(())
}

pub(super) fn preflight(request: &Request, origin: Option<&HeaderValue>) -> Response {
    if origin.is_none()
        || request.headers().get(header::ACCESS_CONTROL_REQUEST_METHOD)
            != Some(&HeaderValue::from_static("POST"))
    {
        return not_found();
    }
    exchange_response(StatusCode::NO_CONTENT.into_response(), origin)
}

pub(super) fn exchange_response(mut response: Response, origin: Option<&HeaderValue>) -> Response {
    let headers = response.headers_mut();
    headers.append(header::VARY, HeaderValue::from_static("Origin"));
    if let Some(origin) = origin {
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin.clone());
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("POST"),
        );
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static("Content-Type"),
        );
        headers.insert(
            HeaderName::from_static("access-control-allow-private-network"),
            HeaderValue::from_static("true"),
        );
    }
    response
}

pub(super) fn dev_response(
    mut response: Response,
    origin: DevToolOrigin,
    action: bool,
) -> Response {
    let headers = response.headers_mut();
    headers.append(header::VARY, HeaderValue::from_static("Origin"));
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin.0);
    if action {
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static("Content-Type, X-Vosu-Tool-Session, Range"),
        );
        headers.insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static("Accept-Ranges, Content-Range"),
        );
    }
    response
}

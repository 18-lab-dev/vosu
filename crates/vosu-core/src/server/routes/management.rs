//! Exact dashboard method and path matchers.
use axum::http::Method;

/// `POST /api/plugins/<id>/{approval,restart,stop}`,
/// `DELETE /api/plugins/<id>/approval` and `GET`/`POST
/// /api/plugins/<id>/settings` (A7.1), with one non-empty `<id>` segment.
pub(super) fn plugin_management_action(method: &Method, path: &str) -> bool {
    let Some((id, action)) = path
        .strip_prefix("/api/plugins/")
        .and_then(|rest| rest.split_once('/'))
    else {
        return false;
    };
    !id.is_empty()
        && match action {
            "approval" => method == Method::POST || method == Method::DELETE,
            "restart" | "stop" | "runtime/start" | "runtime/stop" | "runtime/restart" => {
                method == Method::POST
            }
            "settings" => method == Method::GET || method == Method::POST,
            "logs" => method == Method::GET,
            _ => false,
        }
}

/// `GET /api/tools`, `GET /api/tools/<id>[/settings]` and
/// `POST /api/tools/<id>/{enable,disable,trust,launch,settings}` (A7.2), plus
/// `backend/{approval,restart,data,logs}` and `settings/backend` of a tool's
/// native backend;
/// the deleted service, log, data and autostart routes are 404.
pub(super) fn tool_management(method: &Method, path: &str) -> bool {
    if path == "/api/tools" {
        return method == Method::GET;
    }
    if matches!(path, "/api/tools/open-root" | "/api/tools/rescan") {
        return method == Method::POST;
    }
    let Some(rest) = path.strip_prefix("/api/tools/") else {
        return false;
    };
    let (id, action) = match rest.split_once('/') {
        Some((id, action)) => (id, Some(action)),
        None => (rest, None),
    };
    crate::server::ids::valid_id(id)
        && match action {
            None => method == Method::GET,
            Some("settings") => method == Method::GET || method == Method::POST,
            Some(
                "enable" | "disable" | "trust" | "launch" | "settings/backend" | "backend/restart"
                | "backend/data",
            ) => method == Method::POST,
            Some("backend/approval") => method == Method::POST || method == Method::DELETE,
            Some("backend/logs") => method == Method::GET,
            Some(_) => false,
        }
}

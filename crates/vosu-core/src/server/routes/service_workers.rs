//! Service worker scripts whose scope could reach a tool's pages.
//!
//! A browser keeps a service worker after the package that registered it is
//! gone. One under `/tools/` would still answer for the next tool with the
//! same id, and one directly under `/` would answer for every tool.
use super::*;

/// Served instead of the requested script. A new registration fails, because
/// evaluating this throws. An already registered worker fetches it as an
/// update, which replaces that worker and then unregisters it; a 404 would
/// leave the old worker running.
const RETIRED: &str = "\
if (!self.registration.active) throw new Error('vosu does not allow service workers for tools');
self.addEventListener('install', () => self.skipWaiting());
self.addEventListener('activate', event => event.waitUntil(self.registration.unregister()));
";

/// Answers a browser's service worker script fetch for a path whose worker
/// could control `/tools/`; `None` for every other request.
pub(super) fn retired(request: &Request) -> Option<Response> {
    let script = request
        .headers()
        .get("service-worker")
        .is_some_and(|value| value == "script");
    (script && reaches_tools(request.uri().path())).then(|| {
        (
            [
                (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                // An update is also checked against the registered scope,
                // which a 1.x tool service could widen with this header.
                (HeaderName::from_static("service-worker-allowed"), "/"),
            ],
            RETIRED,
        )
            .into_response()
    })
}

/// The widest scope a script gets by default is its own directory. Browsers
/// refuse a script URL with an encoded `/` or `\`, so the raw path decides.
fn reaches_tools(path: &str) -> bool {
    let directory = &path[..path.rfind('/').map_or(0, |slash| slash + 1)];
    directory.starts_with("/tools/") || "/tools/".starts_with(directory)
}

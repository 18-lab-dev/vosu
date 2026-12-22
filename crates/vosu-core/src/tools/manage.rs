//! Core's exact tool routes (A7.2): the dashboard-listener `/api/tools`
//! management routes and the overlay-listener launch-session exchange.
//! Routing has already matched the exact method and path, and enforced the
//! listener, dashboard provenance and `X-Vosu-CSRF` for every mutation.
use super::*;
use axum::{
    body::Bytes,
    extract::Request,
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

/// Pending launch codes; launch fails without minting at this bound.
const MAX_CODES: usize = 1024;
const CODE_LIFETIME: Duration = Duration::from_secs(60);

fn json_response(status: StatusCode, value: Value) -> Response {
    (status, axum::Json(value)).into_response()
}
fn no_store_json(status: StatusCode, value: Value) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        axum::Json(value),
    )
        .into_response()
}
fn error(status: StatusCode, message: impl AsRef<str>) -> Response {
    json_response(status, json!({"error": message.as_ref()}))
}

impl ToolRegistry {
    /// `GET /api/tools[/<id>[/settings]]`,
    /// `POST /api/tools/{open-root,rescan}`, and
    /// `POST /api/tools/<id>/{enable,disable,trust,launch,settings}`; the
    /// native backend's own routes are in `backends/routes.rs`.
    pub async fn dashboard(self: &Arc<Self>, request: Request, body: Bytes) -> Response {
        if request.method() == Method::POST {
            match request.uri().path() {
                "/api/tools/rescan" => {
                    self.rescan().await;
                    self.settle_idle_backends();
                    return no_store_json(StatusCode::OK, json!({"ok": true}));
                }
                "/api/tools/open-root" => {
                    let dir = self.data.clone();
                    let opener = Arc::clone(&self.opener.lock());
                    let opened = tokio::task::spawn_blocking(move || {
                        fs::create_dir_all(&dir)?;
                        opener.open(&dir)
                    })
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(|result| result.map_err(|error| error.to_string()));
                    return match opened {
                        Ok(()) => no_store_json(StatusCode::OK, json!({"ok": true})),
                        Err(message) => no_store_json(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            json!({"error": message}),
                        ),
                    };
                }
                _ => {}
            }
        }
        let rest = request.uri().path().strip_prefix("/api/tools/");
        if let Some((id, action)) = rest.and_then(|rest| rest.split_once('/'))
            && (action.starts_with("backend/") || action == "settings/backend")
        {
            let (owner, method) = (Arc::clone(self), request.method().clone());
            let (id, action) = (id.to_owned(), action.to_owned());
            return tokio::task::spawn_blocking(move || {
                owner.backend_route(&method, &id, &action, &body)
            })
            .await
            .unwrap_or_else(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "the request failed"));
        }
        match self.dashboard_result(request, body).await {
            Ok(value) => json_response(StatusCode::OK, value),
            Err(message) => error(StatusCode::BAD_REQUEST, message),
        }
    }

    async fn dashboard_result(
        self: &Arc<Self>,
        request: Request,
        body: Bytes,
    ) -> Result<Value, String> {
        let path = request
            .uri()
            .path()
            .strip_prefix("/api/tools")
            .unwrap_or_default()
            .trim_start_matches('/');
        if path.is_empty() && request.method() == Method::GET {
            let entries = self.entries.lock().values().cloned().collect::<Vec<_>>();
            let index = self.dependency_index().await?;
            let mut listing = json!({
                "tools": entries.iter().map(|entry| self.dashboard_view(entry, &index)).collect::<Vec<_>>()
            });
            if self.local_official() {
                // The dashboard offers "Replace with local build…" for tools
                // installed from an official catalog source.
                listing["local_official_builds"] = json!(true);
            }
            return Ok(listing);
        }
        let (id, action) = path.split_once('/').unwrap_or((path, ""));
        let entry = self.entry(id)?;
        if request.method() == Method::GET {
            return match action {
                "" => {
                    let mut view = self.dashboard_view(&entry, &self.dependency_index().await?);
                    if view.get("local_build_data").is_some() {
                        // One tool is asked for when its dialog opens, which
                        // also shows how much data it is about.
                        let (owner, id) = (Arc::clone(self), entry.id.clone());
                        let measured =
                            tokio::task::spawn_blocking(move || owner.local_data_question(&id));
                        if let Ok(Ok(Some(question))) = measured.await {
                            view["local_build_data"] = json!(question);
                        }
                    }
                    Ok(view)
                }
                "settings" => {
                    let values = self.settings(&entry)?;
                    let mut view = match &entry.settings {
                        Some(schema) => schema.dashboard(values),
                        None => json!({"settings": [], "values": {}, "secrets": {}}),
                    };
                    view["backend"] = self.backend_settings_view(&entry)?;
                    Ok(view)
                }
                _ => Err("unknown tool action".into()),
            };
        }
        if request.method() != Method::POST {
            return Err("method not allowed".into());
        }
        match action {
            "enable" | "disable" | "trust" => {
                if entry.legacy && action != "disable" {
                    return Err(NEEDS_UPDATE.into());
                }
                if action == "trust" && entry.manifest.is_none() {
                    return Err("invalid tools cannot be trusted".into());
                }
                if action == "trust" && entry.inactive_fixture {
                    return Err(FIXTURE_NOT_SELECTED.into());
                }
                #[derive(Default, Deserialize)]
                struct Reviewed {
                    /// The view's, so that trust covers what was shown.
                    manifest_sha256: Option<Sha256Digest>,
                }
                let reviewed: Reviewed = if action == "trust" && !body.is_empty() {
                    serde_json::from_slice(&body).map_err(|e| format!("trust: {e}"))?
                } else {
                    Reviewed::default()
                };
                let _gate = self.gate.lock().await;
                if action == "trust"
                    && (!entry.package.is_live()
                        || reviewed.manifest_sha256.is_some()
                            && reviewed.manifest_sha256 != entry.manifest_sha256)
                {
                    return Err("tool package changed; review it again".into());
                }
                super::replaces::edit_saved(&self.config, Some(self), |saved| {
                    let state = saved.entry(id.into()).or_default();
                    if action == "trust" {
                        state.trusted = true;
                    } else {
                        state.enabled = Some(action == "enable");
                    }
                    Ok(true)
                })
                .map_err(|e| e.to_string())?;
                if action == "disable" {
                    self.invalidate_tool(id);
                }
                drop(_gate);
                self.publish();
                if action == "disable" && entry.has_backend() {
                    // Answered once the backend is gone.
                    let (owner, id) = (Arc::clone(self), id.to_owned());
                    let _ = tokio::task::spawn_blocking(move || owner.settle_backend(&id)).await;
                } else {
                    self.settle_idle_backends();
                }
                Ok(json!({"result": "success"}))
            }
            "launch" => {
                // An old request must not mint a code after import has revoked
                // the package, even if the replacement is later trusted.
                let _gate = self.gate.lock().await;
                self.launch(&entry, &body)
            }
            "settings" => {
                let schema = entry.settings.as_ref().ok_or("tool has no settings")?;
                let inputs: Vec<settings::Input> =
                    serde_json::from_slice(&body).map_err(|e| format!("settings: {e}"))?;
                let _gate = self.gate.lock().await;
                let mut values = self.settings(&entry)?;
                schema.apply(&mut values, inputs);
                atomic_json(&self.tool_settings(id), &values).map_err(|e| e.to_string())?;
                drop(_gate);
                self.publish();
                Ok(json!({"result": "success"}))
            }
            _ => Err("unknown tool action".into()),
        }
    }

    /// Mints one single-use, 60-second launch code (API v1 "Tool launch
    /// sessions" item 1).
    fn launch(&self, entry: &Entry, body: &[u8]) -> Result<Value, String> {
        if entry.legacy {
            return Err(NEEDS_UPDATE.into());
        }
        if self.stopping.load(Ordering::Acquire) || !self.servable(entry) {
            return Err("tool is unavailable".into());
        }
        let code = self.mint(&entry.id)?;
        let theme = serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|v| v.get("theme").and_then(Value::as_str).map(str::to_owned))
            .filter(|s| matches!(s.as_str(), "dark" | "light"))
            .unwrap_or_else(|| "dark".into());
        Ok(json!({"url": format!(
            "{}/tools/_host/v1/launch?tool={}&vosu-launch={code}&theme={theme}",
            self.overlay_url(),
            entry.id
        )}))
    }

    fn mint(&self, tool: &str) -> Result<String, String> {
        let code = secret().map_err(|e| e.to_string())?;
        let mut codes = self.codes.lock();
        codes.retain(|_, c| c.expires > Instant::now());
        if codes.len() >= MAX_CODES {
            return Err("too many pending launches".into());
        }
        codes.insert(
            code.clone(),
            Code {
                tool: tool.to_owned(),
                expires: Instant::now() + CODE_LIFETIME,
            },
        );
        Ok(code)
    }

    /// Consumes `code`, whether or not it is a live code of `tool`.
    fn redeem(&self, tool: &str, code: &str) -> bool {
        let mut codes = self.codes.lock();
        let key = codes.keys().find(|key| equal(key, code)).cloned();
        key.and_then(|key| codes.remove(&key))
            .is_some_and(|code| code.tool == tool && code.expires > Instant::now())
    }

    /// `GET /tools/_host/v1/launch` (overlay listener): the page a launch URL
    /// opens. It swaps the URL's code for a fresh one before the browser
    /// shows that URL to other pages and service workers, then retires
    /// workers that cover the tool and goes there. A code that is no longer
    /// valid is passed on, for the bridge to report.
    pub fn launch_page(&self, query: &str) -> Response {
        let field = |name: &str| {
            url::form_urlencoded::parse(query.as_bytes())
                .find_map(|(key, value)| (key == name).then(|| value.into_owned()))
                .unwrap_or_default()
        };
        let Ok(entry) = self.entry(&field("tool")) else {
            return error(StatusCode::NOT_FOUND, "unknown tool");
        };
        let mut code = field("vosu-launch");
        if self.redeem(&entry.id, &code) {
            match self.mint(&entry.id) {
                Ok(fresh) => code = fresh,
                Err(message) => return error(StatusCode::SERVICE_UNAVAILABLE, message),
            }
        }
        let Ok(nonce) = secret() else {
            return error(StatusCode::INTERNAL_SERVER_ERROR, "random source failed");
        };
        let launch = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("vosu-launch", &code)
            .append_pair("theme", &field("theme"))
            .finish();
        let data = json!({"path": format!("/tools/{}/", entry.id), "launch": launch});
        let page = include_str!("launch.html")
            .replace("{nonce}", &nonce)
            .replace("{launch}", &data.to_string());
        (
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8".to_owned()),
                (header::CACHE_CONTROL, "no-store".to_owned()),
                (header::REFERRER_POLICY, "no-referrer".to_owned()),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
                (
                    header::CONTENT_SECURITY_POLICY,
                    format!("default-src 'none'; script-src 'nonce-{nonce}'; worker-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"),
                ),
            ],
            page,
        )
            .into_response()
    }

    /// `POST /tools/_host/v1/session` `{"tool","code"}` (overlay listener):
    /// the code is consumed whether or not the exchange succeeds.
    pub fn exchange_session(&self, body: &[u8]) -> Response {
        let Ok(value) = serde_json::from_slice::<Value>(body) else {
            return error(StatusCode::BAD_REQUEST, "invalid JSON");
        };
        let (Some(tool), Some(code)) = (
            value.get("tool").and_then(Value::as_str),
            value.get("code").and_then(Value::as_str),
        ) else {
            return error(StatusCode::BAD_REQUEST, "tool and code required");
        };
        if !self.redeem(tool, code) {
            return error(StatusCode::FORBIDDEN, "invalid or expired launch code");
        }
        let Ok(entry) = self.entry(tool) else {
            return error(StatusCode::FORBIDDEN, "tool is unavailable");
        };
        if self.stopping.load(Ordering::Acquire) || !self.servable(&entry) {
            return error(StatusCode::FORBIDDEN, "tool is unavailable");
        }
        let Ok(session) = secret() else {
            return error(StatusCode::INTERNAL_SERVER_ERROR, "random source failed");
        };
        {
            let mut sessions = self.sessions.lock();
            sessions.retain(|_, record| record.is_live());
            if sessions.len() >= action_authority::MAX_LAUNCH_SESSIONS {
                return error(StatusCode::TOO_MANY_REQUESTS, "too many launch sessions");
            }
            sessions.insert(
                session.clone(),
                action_authority::LaunchSession::new(&entry),
            );
        }
        (
            StatusCode::OK,
            [(header::CACHE_CONTROL, "no-store")],
            axum::Json(json!({"session": session})),
        )
            .into_response()
    }
}

impl crate::server::service::ToolRegistryRoutes for ToolRegistry {
    fn session(
        self: Arc<Self>,
        body: Bytes,
    ) -> crate::server::routes::ProviderFuture<'static, Response> {
        Box::pin(async move { self.exchange_session(&body) })
    }
    fn launch_page(&self, query: &str) -> Response {
        ToolRegistry::launch_page(self, query)
    }
    fn dashboard(
        self: Arc<Self>,
        request: Request,
        body: Bytes,
    ) -> crate::server::routes::ProviderFuture<'static, Response> {
        Box::pin(async move { ToolRegistry::dashboard(&self, request, body).await })
    }
}

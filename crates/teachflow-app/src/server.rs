//! Local HTTP server: JSON API + Server-Sent Events + embedded web UI.
//!
//! Whoever reaches this API can run commands as the user, so being on localhost
//! is not enough: every website the user visits can also send requests there.
//!  - The UI opens through a link with a random token, which becomes a cookie.
//!    Every `/api` call needs that cookie or the `X-Teachflow-Token` header.
//!  - Requests that come from another website (`Origin`) or that use another
//!    host name (`Host`, DNS rebinding) are refused.
//!  - API keys are never sent back to clients, and the saved key only ever goes
//!    to the address it was saved for.
//!  - Files are served from the workspace only, never from Teachflow's own
//!    state, and pages the agent wrote cannot run scripts in this origin.

use crate::chat_brain::CHAT_SITES;
use crate::engine::{Engine, EngineOptions, EngineSnapshot};
use crate::setup::{
    build_runtime, BrainProviderKind, BrainSettings, BrowserSettings, RuntimeRequest,
};
use axum::extract::{Path as AxumPath, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream::{self, Stream};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use teachflow_computer::FileAdapter;
use teachflow_core::intervention::InterventionKind;
use teachflow_core::permissions::is_private_state;
use teachflow_core::types::{origin_of, ApprovalMode};
use tokio::sync::{broadcast, Mutex};

const INDEX_HTML: &str = include_str!("../ui/index.html");
const APP_JS: &str = include_str!("../ui/app.js");
const STYLES_CSS: &str = include_str!("../ui/styles.css");

#[derive(Debug, Clone, serde::Serialize)]
pub struct ServerEvent {
    pub kind: String,
    pub data: Value,
}

#[derive(Debug, Clone)]
pub struct ServerDefaults {
    pub brain: BrainSettings,
    pub browser: BrowserSettings,
    pub options: EngineOptions,
    pub mock: bool,
}

pub struct AppState {
    pub workspace: PathBuf,
    pub defaults: ServerDefaults,
    pub current: Mutex<Option<Arc<Engine>>>,
    pub events: broadcast::Sender<ServerEvent>,
    token: String,
    /// Host names this server answers to; `None` when it is deliberately bound
    /// to a network address and can have any name.
    allowed_hosts: Option<Vec<&'static str>>,
}

const TOKEN_COOKIE: &str = "teachflow_token";
const TOKEN_HEADER: &str = "x-teachflow-token";

impl AppState {
    pub fn new(workspace: PathBuf, defaults: ServerDefaults) -> Arc<Self> {
        let (events, _) = broadcast::channel(512);
        Arc::new(Self {
            workspace,
            defaults,
            current: Mutex::new(None),
            events,
            token: std::env::var("TEACHFLOW_TOKEN")
                .ok()
                .map(|t| t.trim().to_string())
                .filter(|t| t.len() >= 16 && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
                .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string()),
            allowed_hosts: Some(vec!["127.0.0.1", "localhost", "[::1]"]),
        })
    }

    /// The same state for a server that listens on a network address.
    pub fn reachable_from_network(self: Arc<Self>) -> Arc<Self> {
        match Arc::try_unwrap(self) {
            Ok(mut state) => {
                state.allowed_hosts = None;
                Arc::new(state)
            }
            Err(shared) => shared,
        }
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    /// The link that opens the UI. It contains the token.
    pub fn ui_url(&self, base: &str) -> String {
        format!("{}/?token={}", base.trim_end_matches('/'), self.token)
    }

    /// A link that opens one page of this server in a browser that has not
    /// been here before.
    pub fn link_to(&self, base: &str, path: &str) -> String {
        let next: String = url::form_urlencoded::byte_serialize(path.as_bytes()).collect();
        format!("{}&next={next}", self.ui_url(base))
    }

    fn host_allowed(&self, headers: &HeaderMap) -> bool {
        let Some(allowed) = &self.allowed_hosts else {
            return true;
        };
        let host = header_str(headers, header::HOST.as_str()).unwrap_or_default();
        let name = match host.rsplit_once(':') {
            Some((name, port)) if port.chars().all(|c| c.is_ascii_digit()) => name,
            _ => host,
        };
        allowed.contains(&name)
    }

    /// Browsers send `Origin` with every request that another site could have
    /// made; it has to be this server itself.
    fn origin_allowed(&self, headers: &HeaderMap) -> bool {
        let Some(origin) = header_str(headers, header::ORIGIN.as_str()) else {
            return true;
        };
        let host = header_str(headers, header::HOST.as_str()).unwrap_or_default();
        origin
            .split_once("://")
            .map(|(_, rest)| rest == host)
            .unwrap_or(false)
    }

    fn token_matches(&self, candidate: &str) -> bool {
        // Compare every byte, so that the time taken says nothing about where
        // the first difference is.
        candidate.len() == self.token.len()
            && candidate
                .bytes()
                .zip(self.token.bytes())
                .fold(0u8, |acc, (a, b)| acc | (a ^ b))
                == 0
    }

    fn authenticated(&self, headers: &HeaderMap) -> bool {
        if let Some(token) = header_str(headers, TOKEN_HEADER) {
            return self.token_matches(token);
        }
        header_str(headers, header::COOKIE.as_str())
            .unwrap_or_default()
            .split(';')
            .filter_map(|part| part.trim().split_once('='))
            .any(|(name, value)| name == TOKEN_COOKIE && self.token_matches(value))
    }

    fn config_view(&self) -> Value {
        let o = &self.defaults.options;
        json!({
            "workspace": self.workspace.display().to_string(),
            "provider": self.defaults.brain.public_view(),
            "mock": self.defaults.mock,
            "chat_sites": CHAT_SITES
                .iter()
                .map(|s| json!({ "name": s.name, "url": s.url }))
                .collect::<Vec<_>>(),
            "browser": {
                "headless": self.defaults.browser.headless,
                "attach_port": self.defaults.browser.attach_port,
            },
            "options": {
                "approval_mode": o.approval_mode,
                "publication_budget": o.publication_budget,
                "max_actions": o.max_actions,
                "max_cycles": o.max_cycles,
                "allow_outside_workspace": o.allow_outside_workspace,
                "context_budget": o.context_budget,
                "auto_approve_terminal": o.auto_approve_terminal,
            }
        })
    }
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

type ApiError = (StatusCode, Json<Value>);
type ApiResult = Result<Json<Value>, ApiError>;

fn err(status: StatusCode, message: impl Into<String>) -> ApiError {
    (status, Json(json!({ "error": message.into() })))
}

fn body_str(body: &Value, key: &str) -> Option<String> {
    body.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn body_u32(body: &Value, key: &str) -> Option<u32> {
    body.get(key).and_then(|v| v.as_u64()).map(|n| n as u32)
}

fn body_bool(body: &Value, key: &str) -> Option<bool> {
    body.get(key).and_then(|v| v.as_bool())
}

fn body_f32(body: &Value, key: &str) -> Option<f32> {
    body.get(key).and_then(|v| v.as_f64()).map(|n| n as f32)
}

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/app.js", get(app_js))
        .route("/styles.css", get(styles_css))
        .route("/api/state", get(api_state))
        .route("/api/tasks", post(api_start_task))
        .route("/api/tasks/stop", post(api_stop_task))
        .route("/api/control/{action}", post(api_control))
        .route("/api/intervene", post(api_intervene))
        .route("/api/approvals", post(api_approval))
        .route("/api/prompts", post(api_prompt))
        .route("/api/events", get(api_events))
        .route("/api/screenshots/{name}", get(api_screenshot))
        .route("/api/files", get(api_file))
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state)
}

/// Runs before every handler.
async fn guard(State(state): State<Arc<AppState>>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    if !state.host_allowed(headers) || !state.origin_allowed(headers) {
        return err(
            StatusCode::FORBIDDEN,
            "this request did not come from the Teachflow window",
        )
        .into_response();
    }
    if request.uri().path().starts_with("/api/") && !state.authenticated(headers) {
        return err(
            StatusCode::UNAUTHORIZED,
            "open Teachflow through the link it printed when it started",
        )
        .into_response();
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    response
}

const UI_POLICY: &str = "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

const LOCKED_HTML: &str = "<!doctype html><html lang=\"ar\" dir=\"rtl\"><meta charset=\"utf-8\"><title>Teachflow</title><body style=\"font-family:sans-serif;max-width:36rem;margin:4rem auto;line-height:1.7\"><h1>Teachflow</h1><p>افتح Teachflow من الرابط الذي طبعه البرنامج عند التشغيل؛ فهو يحتوي على رمز الدخول.</p><p dir=\"ltr\">Open Teachflow through the link it printed when it started. That link contains the access token.</p></body></html>";

async fn index(
    State(state): State<Arc<AppState>>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    if let Some(token) = query.get("token") {
        if state.token_matches(token) {
            // Swap the token in the address for a cookie, so that it does not
            // stay in the history or in a screenshot.
            let cookie = format!("{TOKEN_COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict");
            let next = query
                .get("next")
                .filter(|n| n.starts_with("/api/files?") || n.starts_with("/api/screenshots/"))
                .filter(|n| HeaderValue::from_str(n).is_ok())
                .cloned()
                .unwrap_or_else(|| "/".to_string());
            return (
                StatusCode::SEE_OTHER,
                [
                    (header::SET_COOKIE, cookie),
                    (header::LOCATION, next),
                    (header::CACHE_CONTROL, "no-store".to_string()),
                ],
            )
                .into_response();
        }
    }
    let (status, html) = if state.authenticated(&headers) {
        (StatusCode::OK, INDEX_HTML)
    } else {
        (StatusCode::UNAUTHORIZED, LOCKED_HTML)
    };
    (
        status,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_SECURITY_POLICY, UI_POLICY),
        ],
        html,
    )
        .into_response()
}

async fn app_js() -> Response {
    (
        [
            (header::CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        APP_JS,
    )
        .into_response()
}

async fn styles_css() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        STYLES_CSS,
    )
        .into_response()
}

async fn api_state(State(state): State<Arc<AppState>>) -> ApiResult {
    let engine: Option<EngineSnapshot> = {
        let guard = state.current.lock().await;
        guard.as_ref().map(|e| e.snapshot())
    };
    Ok(Json(json!({
        "engine": engine,
        "config": state.config_view(),
    })))
}

async fn api_start_task(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> ApiResult {
    let goal = body_str(&body, "goal").unwrap_or_default();
    if goal.is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "a non-empty 'goal' is required"));
    }
    let mut current = state.current.lock().await;
    if let Some(engine) = current.as_ref() {
        if engine.phase().is_active() {
            return Err(err(
                StatusCode::CONFLICT,
                "a task is already running; stop it or wait for it to finish",
            ));
        }
    }

    // ---- Merge settings: defaults overridden by request body. ----
    let mut brain = state.defaults.brain.clone();
    if let Some(provider) = body_str(&body, "provider") {
        brain.kind = BrainProviderKind::parse(&provider)
            .ok_or_else(|| err(StatusCode::BAD_REQUEST, format!("unknown provider '{provider}'")))?;
    }
    if let Some(v) = body_str(&body, "base_url") {
        // The saved key belongs to the saved address. Another address has to
        // come with its own key.
        let origin = origin_of(&v);
        let same_address = v == brain.base_url
            || (!origin.is_empty() && origin == origin_of(&brain.base_url));
        if !same_address {
            brain.api_key = None;
        }
        brain.base_url = v;
    }
    if let Some(v) = body_str(&body, "api_key") {
        brain.api_key = Some(v);
    }
    if let Some(v) = body_str(&body, "model") {
        brain.model = v;
    }
    if let Some(v) = body_str(&body, "chat_url") {
        brain.chat_url = v;
    }
    if let Some(v) = body_f32(&body, "temperature") {
        brain.temperature = v.clamp(0.0, 2.0);
    }
    if let Some(v) = body_u32(&body, "max_tokens") {
        brain.max_tokens = v.clamp(64, 32_000);
    }

    let mut browser = state.defaults.browser.clone();
    if let Some(v) = body_bool(&body, "headless") {
        browser.headless = v;
    }
    if let Some(v) = body_u32(&body, "attach_port") {
        browser.attach_port = Some(v as u16);
    }

    let mut options = state.defaults.options.clone();
    options.goal = goal;
    if let Some(mode) = body_str(&body, "approval_mode") {
        options.approval_mode = match mode.to_lowercase().as_str() {
            "automatic" | "auto" => ApprovalMode::Automatic,
            "review" => ApprovalMode::Review,
            other => {
                return Err(err(
                    StatusCode::BAD_REQUEST,
                    format!("unknown approval_mode '{other}' (use 'automatic' or 'review')"),
                ))
            }
        };
    }
    if let Some(v) = body_u32(&body, "publication_budget") {
        options.publication_budget = v;
    }
    if let Some(v) = body_u32(&body, "max_actions") {
        options.max_actions = v.max(1);
    }
    if let Some(v) = body_u32(&body, "max_cycles") {
        options.max_cycles = v.max(1);
    }
    if let Some(v) = body_bool(&body, "allow_outside_workspace") {
        options.allow_outside_workspace = v;
    }
    if let Some(v) = body_bool(&body, "auto_approve_terminal") {
        options.auto_approve_terminal = v;
    }
    if let Some(v) = body_u32(&body, "context_budget") {
        options.context_budget = (v as usize).max(2_000);
    }
    if let Some(v) = body_u32(&body, "cycle_delay_ms") {
        options.cycle_delay_ms = v as u64;
    }
    options.resume_from = None;
    options.brain_tab_id = None;
    options.brain_url_markers = Vec::new();
    options.authorize_existing_tabs = false;
    options.initial_tab_ids = Vec::new();

    let mut urls: Vec<String> = Vec::new();
    if let Some(url) = body_str(&body, "url") {
        urls.push(url);
    }
    if let Some(list) = body.get("urls").and_then(|v| v.as_array()) {
        for item in list {
            if let Some(url) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                urls.push(url.to_string());
            }
        }
    }
    urls.dedup();
    options.initial_urls = urls;

    let mock = body_bool(&body, "mock").unwrap_or(state.defaults.mock)
        || brain.kind == BrainProviderKind::Demo;

    let request = RuntimeRequest {
        workspace: state.workspace.clone(),
        options,
        brain,
        browser,
        mock,
    };
    let runtime = match build_runtime(request).await {
        Ok(runtime) => runtime,
        Err(e) => {
            let text = format!("{e:#}");
            let status = if text.contains("needs a") || text.contains("unknown") {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            return Err(err(status, text));
        }
    };

    let engine = runtime.engine.clone();
    let snapshot = engine.snapshot();
    let mut rx = engine.subscribe();
    *current = Some(engine.clone());
    drop(current);

    let state_for_fwd = state.clone();
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    let finished = ev.kind == "finished";
                    let mut data = json!({ "event": ev });
                    if finished {
                        data["engine"] = serde_json::to_value(engine.snapshot()).unwrap_or(Value::Null);
                    }
                    let _ = state_for_fwd.events.send(ServerEvent {
                        kind: "engine".into(),
                        data,
                    });
                    if finished {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    let _ = state_for_fwd.events.send(ServerEvent {
                        kind: "lagged".into(),
                        data: json!({ "skipped": skipped }),
                    });
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    let _ = runtime.spawn();
    Ok(Json(json!({
        "ok": true,
        "task_id": snapshot.task_id,
        "engine": snapshot,
    })))
}

async fn api_stop_task(State(state): State<Arc<AppState>>) -> ApiResult {
    let guard = state.current.lock().await;
    match guard.as_ref() {
        Some(engine) if engine.phase().is_active() => {
            engine.request_stop();
            Ok(Json(json!({ "ok": true, "phase": engine.phase() })))
        }
        Some(_) => Err(err(StatusCode::CONFLICT, "no active task is running")),
        None => Err(err(StatusCode::CONFLICT, "no task has been started yet")),
    }
}

async fn api_control(
    State(state): State<Arc<AppState>>,
    AxumPath(action): AxumPath<String>,
) -> ApiResult {
    let guard = state.current.lock().await;
    let Some(engine) = guard.as_ref() else {
        return Err(err(StatusCode::CONFLICT, "no task has been started yet"));
    };
    if !engine.phase().is_active() {
        return Err(err(StatusCode::CONFLICT, "no active task is running"));
    }
    match action.as_str() {
        "pause" => engine.pause(),
        "resume" => engine.resume(),
        "stop" => engine.request_stop(),
        "take" => engine.take_control(),
        "return" => engine.return_control(),
        other => {
            return Err(err(
                StatusCode::BAD_REQUEST,
                format!("unknown control action '{other}'"),
            ))
        }
    }
    Ok(Json(json!({ "ok": true, "action": action, "phase": engine.phase() })))
}

async fn api_intervene(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> ApiResult {
    let kind_text = body_str(&body, "kind")
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "'kind' is required"))?;
    let kind: InterventionKind = serde_json::from_value(json!(kind_text))
        .map_err(|_| err(StatusCode::BAD_REQUEST, format!("unknown intervention kind '{kind_text}'")))?;
    let text = body
        .get("text")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let guard = state.current.lock().await;
    let Some(engine) = guard.as_ref() else {
        return Err(err(StatusCode::CONFLICT, "no task has been started yet"));
    };
    engine
        .intervene(kind, text)
        .map_err(|e| err(StatusCode::CONFLICT, e))?;
    Ok(Json(json!({ "ok": true, "kind": kind_text })))
}

async fn api_approval(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> ApiResult {
    let id = body_str(&body, "id")
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "'id' is required"))?;
    let approved = body_bool(&body, "approved")
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "'approved' (boolean) is required"))?;
    let note = body
        .get("note")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let nonce = body
        .get("nonce")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let guard = state.current.lock().await;
    let Some(engine) = guard.as_ref() else {
        return Err(err(StatusCode::CONFLICT, "no task has been started yet"));
    };
    engine
        .resolve_approval(&id, approved, &note, nonce.as_deref())
        .map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

async fn api_prompt(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> ApiResult {
    let id = body_str(&body, "id")
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "'id' is required"))?;
    let answer = body
        .get("answer")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let nonce = body
        .get("nonce")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let guard = state.current.lock().await;
    let Some(engine) = guard.as_ref() else {
        return Err(err(StatusCode::CONFLICT, "no task has been started yet"));
    };
    engine
        .answer_prompt(&id, &answer, nonce.as_deref())
        .map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

async fn api_events(
    State(state): State<Arc<AppState>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = state.events.subscribe();
    let stream = stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    let data = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".to_string());
                    return Some((Ok(Event::default().data(data)), rx));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

async fn api_screenshot(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
) -> Result<Response, ApiError> {
    let valid_name = !name.is_empty()
        && name.len() <= 200
        && name.ends_with(".png")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !valid_name || name.contains("..") {
        return Err(err(StatusCode::BAD_REQUEST, "invalid screenshot name"));
    }
    let dir = state.workspace.join(".teachflow").join("screenshots");
    let path = dir.join(&name);
    let canonical_dir = std::fs::canonicalize(&dir)
        .map_err(|_| err(StatusCode::NOT_FOUND, "no screenshots have been captured yet"))?;
    let canonical = std::fs::canonicalize(&path)
        .map_err(|_| err(StatusCode::NOT_FOUND, "screenshot not found"))?;
    if !canonical.starts_with(&canonical_dir) {
        return Err(err(StatusCode::BAD_REQUEST, "invalid screenshot path"));
    }
    let bytes = std::fs::read(&canonical)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, format!("cannot read screenshot: {e}")))?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/png".to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        bytes,
    )
        .into_response())
}

async fn api_file(
    State(state): State<Arc<AppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let raw = query
        .get("path")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "'path' query parameter is required"))?;
    let files = FileAdapter::new(&state.workspace)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let resolved = files
        .resolve(&raw, false)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    let path: &Path = resolved.path();
    if is_private_state(&state.workspace, path) {
        return Err(err(StatusCode::FORBIDDEN, "this file belongs to Teachflow itself"));
    }
    let meta = std::fs::metadata(path)
        .map_err(|_| err(StatusCode::NOT_FOUND, "file not found"))?;
    if !meta.is_file() {
        return Err(err(StatusCode::BAD_REQUEST, "path is not a regular file"));
    }
    const MAX_SERVE_BYTES: u64 = 20 * 1024 * 1024;
    if meta.len() > MAX_SERVE_BYTES {
        return Err(err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "file is too large to serve through the local API",
        ));
    }
    let bytes = std::fs::read(path)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, format!("cannot read file: {e}")))?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    let content_type = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "json" => "application/json; charset=utf-8",
        "txt" | "md" | "log" | "csv" | "tsv" => "text/plain; charset=utf-8",
        "html" | "htm" => "text/html; charset=utf-8",
        "xml" => "application/xml; charset=utf-8",
        _ => "application/octet-stream",
    };
    let mut response = Response::new(axum::body::Body::from(bytes));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if matches!(ext.as_str(), "html" | "htm" | "svg" | "xml") {
        // The agent wrote this page, possibly from text it found on the web. It
        // may be shown, but not run scripts next to the API.
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(
                "sandbox; default-src 'none'; img-src data:; style-src 'unsafe-inline'",
            ),
        );
    }
    Ok(response)
}

/// Convenience helper for embedding/tests: bind and serve until shutdown.
pub async fn serve(state: Arc<AppState>, addr: std::net::SocketAddr) -> anyhow::Result<()> {
    let state = if addr.ip().is_loopback() {
        state
    } else {
        state.reachable_from_network()
    };
    let app = router(state);
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| anyhow::anyhow!("cannot bind {addr}: {e}"))?;
    tracing::info!("Teachflow UI listening on http://{addr}");
    axum::serve(listener, app)
        .await
        .map_err(|e| anyhow::anyhow!("server error: {e}"))?;
    Ok(())
}

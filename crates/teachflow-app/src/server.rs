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
use crate::desk::{Desk, Refusal};
use crate::engine::{Engine, EngineOptions};
use crate::sessions::ModelChoice;
use crate::setup::{BrainSettings, BrowserSettings};
use crate::signin::SignInAnswer;
use crate::vault::NewSignIn;
use axum::extract::{Path as AxumPath, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures_util::stream::{self, Stream};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::convert::Infallible;
use std::future::IntoFuture;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use teachflow_computer::{FileAdapter, InputEvent, TerminalManager};
use teachflow_core::permissions::{is_private_state, STATE_DIR};
use teachflow_core::types::{ApprovalMode, ComputerAnswer};
use tokio::sync::broadcast;

const INDEX_HTML: &str = include_str!("../ui/index.html");
const APP_JS: &str = include_str!("../ui/app.js");
const WORDS_JS: &str = include_str!("../ui/words.js");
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
    /// `brain` was named by the user, so it goes before the last choice.
    pub brain_chosen: bool,
}

pub struct AppState {
    pub desk: Arc<Desk>,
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
            desk: Desk::new(workspace, defaults, events.clone()),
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

fn body_bool(body: &Value, key: &str) -> Option<bool> {
    body.get(key).and_then(|v| v.as_bool())
}

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/app.js", get(|| script(APP_JS)))
        .route("/words.js", get(|| script(WORDS_JS)))
        .route("/styles.css", get(styles_css))
        .route("/api/state", get(api_state))
        .route("/api/messages", post(api_message))
        .route("/api/sessions/{id}", get(api_session).delete(api_delete_session))
        .route("/api/sessions/{id}/changes", get(api_changes))
        .route("/api/projects", post(api_open_project))
        .route("/api/projects/forget", post(api_forget_project))
        .route("/api/folders", get(api_folders))
        .route("/api/model", post(api_model))
        .route("/api/model/connect", post(api_model_connect))
        .route("/api/plan", post(api_plan))
        .route("/api/plan/run", post(api_plan_run))
        .route(
            "/api/attach",
            post(api_attach).layer(axum::extract::DefaultBodyLimit::max(34 * 1024 * 1024)),
        )
        .route("/api/permissions", post(api_permissions))
        .route("/api/browser/view", post(api_browser_view))
        .route("/api/browser/hide", post(api_browser_hide))
        .route("/api/browser/picture", get(api_browser_picture))
        .route("/api/browser/page", get(api_browser_page))
        .route("/api/browser/input", post(api_browser_input))
        .route("/api/browser/go", post(api_browser_go))
        .route("/api/browser/separate", post(api_browser_separate))
        .route("/api/browser/chats/{id}", delete(api_close_chat))
        .route("/api/browser/open", post(api_browser_open))
        .route("/api/signins", get(api_signins).post(api_add_signin))
        .route("/api/signins/{id}", delete(api_delete_signin))
        .route("/api/signins/answer", post(api_signin_answer))
        .route("/api/signins/forget-hand", post(api_forget_hand))
        .route("/api/computer/answer", post(api_computer_answer))
        .route("/api/notice/clear", post(api_notice_clear))
        .route("/api/screen/picture", get(api_screen_picture))
        .route("/api/screen/input", post(api_screen_input))
        .route("/api/control/{action}", post(api_control))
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

const UI_POLICY: &str = "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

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

async fn script(source: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        source,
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

fn refused(refusal: Refusal) -> ApiError {
    let status = match refusal.code {
        "unknown" => StatusCode::NOT_FOUND,
        "busy" | "choose_model" => StatusCode::CONFLICT,
        _ => StatusCode::BAD_REQUEST,
    };
    (
        status,
        Json(json!({ "error": refusal.message, "code": refusal.code })),
    )
}

fn unknown_session() -> ApiError {
    err(StatusCode::NOT_FOUND, "there is no such session")
}

async fn api_state(State(state): State<Arc<AppState>>) -> ApiResult {
    let desk = &state.desk;
    Ok(Json(json!({
        "sessions": desk.sessions(),
        "running": desk.running_session(),
        "projects": desk.projects(),
        "settings": desk.settings_view(),
        "browser": desk.hub.view(),
        "chat_sites": CHAT_SITES
            .iter()
            .map(|s| json!({ "name": s.name, "url": s.url }))
            .chain(desk.custom_sites())
            .collect::<Vec<_>>(),
        "sandboxed": TerminalManager::new(desk.home()).is_sandboxed(),
        "version": crate::version_string(),
    })))
}

// ---------------------------------------------------------------------------
// Sessions and projects
// ---------------------------------------------------------------------------

async fn api_message(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    let text = body_str(&body, "text").unwrap_or_default();
    let attachment = body_str(&body, "attachment").filter(|s| !s.trim().is_empty());
    state
        .desk
        .send(
            body_str(&body, "session_id").as_deref(),
            body_str(&body, "folder").as_deref(),
            &text,
            attachment.as_deref(),
        )
        .map(Json)
        .map_err(refused)
}

async fn api_session(State(state): State<Arc<AppState>>, AxumPath(id): AxumPath<String>) -> ApiResult {
    state.desk.session_view(&id).map(Json).ok_or_else(unknown_session)
}

async fn api_delete_session(State(state): State<Arc<AppState>>, AxumPath(id): AxumPath<String>) -> ApiResult {
    state.desk.delete_session(&id).map_err(refused)?;
    Ok(Json(json!({ "ok": true })))
}

async fn api_changes(State(state): State<Arc<AppState>>, AxumPath(id): AxumPath<String>) -> ApiResult {
    let changes = state.desk.session_changes(&id).ok_or_else(unknown_session)?;
    Ok(Json(json!({ "changes": changes })))
}

async fn api_open_project(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    let path = state
        .desk
        .open_project(&body_str(&body, "path").unwrap_or_default())
        .map_err(refused)?;
    Ok(Json(json!({ "path": path.display().to_string(), "projects": state.desk.projects() })))
}

async fn api_forget_project(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    state.desk.forget_project(&body_str(&body, "path").unwrap_or_default());
    Ok(Json(json!({ "projects": state.desk.projects() })))
}

/// The folders inside a folder, for choosing a project. Names only.
async fn api_folders(Query(query): Query<HashMap<String, String>>) -> ApiResult {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
    let asked = query.get("path").map(|p| p.trim()).filter(|p| !p.is_empty());
    let path = asked.map(PathBuf::from).unwrap_or(home);
    let path = path
        .canonicalize()
        .map_err(|_| err(StatusCode::NOT_FOUND, "there is no such folder"))?;
    let entries = std::fs::read_dir(&path)
        .map_err(|_| err(StatusCode::FORBIDDEN, "this folder cannot be opened"))?;
    let mut folders: Vec<String> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|name| !name.starts_with('.'))
        .collect();
    folders.sort_by_key(|name| name.to_lowercase());
    folders.truncate(500);
    Ok(Json(json!({
        "path": path.display().to_string(),
        "parent": path.parent().map(|p| p.display().to_string()),
        "folders": folders,
    })))
}

async fn api_model(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    let choice: ModelChoice = serde_json::from_value(body.clone())
        .map_err(|e| err(StatusCode::BAD_REQUEST, format!("this is not a model: {e}")))?;
    state
        .desk
        .choose_model(choice, body_str(&body, "api_key"))
        .map_err(refused)?;
    Ok(Json(state.desk.settings_view()))
}

/// One-tap link to a local model server (Ollama by default): probes the
/// server, picks the requested model when it has one, and makes it the
/// brain — verifying first, so a dead address never becomes the choice.
async fn api_model_connect(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    let base_url = body_str(&body, "base_url")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:11434/v1".to_string());
    let model = body_str(&body, "model").filter(|s| !s.trim().is_empty());
    let view = state
        .desk
        .connect_local_model(base_url, model)
        .await
        .map_err(refused)?;
    Ok(Json(view))
}

/// Ask the chosen brain how to do something ("make a chair in
/// Blender"): returns the step-by-step plan and, when one fits, a
/// ready script. Nothing runs yet — the dashboard shows the plan first.
fn effort_of(body: &Value) -> Result<crate::pipeline::Effort, ApiError> {
    match body_str(body, "effort") {
        None => Ok(crate::pipeline::Effort::Medium),
        Some(s) => crate::pipeline::Effort::parse(&s).ok_or_else(|| {
            err(
                StatusCode::BAD_REQUEST,
                format!("unknown effort '{s}' (use low, medium, high, xhigh or max)"),
            )
        }),
    }
}

async fn api_plan(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    let goal = body_str(&body, "goal").unwrap_or_default();
    let attachment = body_str(&body, "attachment").filter(|s| !s.trim().is_empty());
    let effort = effort_of(&body)?;
    let view = state
        .desk
        .make_plan(&goal, attachment.as_deref(), effort)
        .await
        .map_err(refused)?;
    Ok(Json(view))
}

/// Do the plan on this PC: a Blender script is written, run headless
/// to verify, then opened in Blender's GUI; any other plan becomes a
/// normal task that follows the steps.
async fn api_plan_run(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> ApiResult {
    let goal = body_str(&body, "goal").unwrap_or_default();
    let text = body_str(&body, "text").unwrap_or_default();
    let script = body_str(&body, "script").filter(|s| !s.trim().is_empty());
    let attachment = body_str(&body, "attachment").filter(|s| !s.trim().is_empty());
    let view = state
        .desk
        .run_plan(&goal, &text, script.as_deref(), attachment.as_deref(), effort_of(&body)?)
        .await
        .map_err(refused)?;
    Ok(Json(view))
}

/// Receive an attached picture or file from the plan dialog: the
/// dashboard sends base64, Teachflow saves it under its own folder
/// and answers with the path the plan question can refer to.
async fn api_attach(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    use base64::Engine as _;
    let name = body_str(&body, "name").unwrap_or_else(|| "file".to_string());
    let data = body_str(&body, "data").unwrap_or_default();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.trim())
        .map_err(|_| {
            err(
                StatusCode::BAD_REQUEST,
                "that file did not arrive correctly — attach it again",
            )
        })?;
    let view = state.desk.save_attachment(&name, &bytes).map_err(refused)?;
    Ok(Json(view))
}

async fn api_permissions(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    let mode = match body_str(&body, "approval_mode") {
        None => None,
        Some(mode) => Some(serde_json::from_value::<ApprovalMode>(json!(mode)).map_err(|_| {
            err(
                StatusCode::BAD_REQUEST,
                format!("unknown approval_mode '{mode}' (use 'automatic' or 'review')"),
            )
        })?),
    };
    state.desk.change_permissions(
        mode,
        body_bool(&body, "auto_approve_terminal"),
        body_str(&body, "work_scope"),
        body_bool(&body, "allow_sign_in"),
        body_bool(&body, "allow_sign_up"),
        body_bool(&body, "advisor_first"),
    );
    if let Some(theme) = body_str(&body, "theme") {
        state.desk.set_theme(&theme);
    }
    Ok(Json(state.desk.settings_view()))
}

// ---------------------------------------------------------------------------
// The mini browser
// ---------------------------------------------------------------------------

fn no_page() -> ApiError {
    err(StatusCode::GONE, "no page is shown")
}

fn page_problem(message: String) -> ApiError {
    err(StatusCode::BAD_GATEWAY, message)
}

/// Show an open chat, or a page the agent works on, in the panel.
async fn api_browser_view(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    let hub = &state.desk.hub;
    let chat = body_str(&body, "chat");
    let tab = match &chat {
        Some(id) => hub.chat_tab(id).await,
        None => body_str(&body, "tab"),
    };
    let tab = tab.ok_or_else(no_page)?;
    let view = hub.show(&tab).await.map_err(page_problem)?;
    let size = |key: &str| body.get(key).and_then(Value::as_f64).map(|n| n as u32);
    // The agent's pages keep their size: a new layout would move things while
    // it works. A window on the user's screen is theirs to resize.
    if let (Some(_), Some(width), Some(height), false) =
        (&chat, size("width"), size("height"), hub.view().separate_window)
    {
        if let Err(e) = view.fit(width, height).await {
            tracing::debug!("cannot resize the page: {e}");
        }
    }
    Ok(Json(json!(view.info())))
}

async fn api_browser_hide(State(state): State<Arc<AppState>>) -> ApiResult {
    state.desk.hub.hide();
    Ok(Json(json!({ "ok": true })))
}

/// The next picture after number `after`. Waits for one; `204` means that the
/// page did not change for a while.
async fn api_browser_picture(
    State(state): State<Arc<AppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let after = query.get("after").and_then(|v| v.parse().ok()).unwrap_or(0);
    let view = state.desk.hub.shown().ok_or_else(no_page)?;
    let picture = view
        .next_picture(after, Duration::from_secs(8))
        .await
        .map_err(|_| no_page())?;
    let Some(picture) = picture else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    Ok((
        [
            (header::CONTENT_TYPE.as_str(), "image/jpeg".to_string()),
            (header::CACHE_CONTROL.as_str(), "no-store".to_string()),
            ("x-picture", picture.number.to_string()),
        ],
        picture.jpeg.clone(),
    )
        .into_response())
}

async fn api_browser_page(State(state): State<Arc<AppState>>) -> ApiResult {
    let view = state.desk.hub.shown().ok_or_else(no_page)?;
    Ok(Json(json!(view.info())))
}

/// Mouse and keyboard, in the order they happened.
async fn api_browser_input(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    let events: Vec<InputEvent> = serde_json::from_value(body["events"].clone())
        .map_err(|e| err(StatusCode::BAD_REQUEST, format!("unknown input: {e}")))?;
    let view = state.desk.hub.shown().ok_or_else(no_page)?;
    let mut answer = json!({ "ok": true });
    for event in events {
        let only_looking = matches!(event, InputEvent::Wheel { .. } | InputEvent::Copy);
        if !only_looking && state.desk.agent_is_busy() {
            return Err(err(StatusCode::CONFLICT, "Teachflow is using this page. Pause it first."));
        }
        if let Some(Value::Object(result)) = view.input(event).await.map_err(page_problem)? {
            for (key, value) in result {
                answer[key] = value;
            }
        }
    }
    Ok(Json(answer))
}

async fn api_browser_go(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    let view = state.desk.hub.shown().ok_or_else(no_page)?;
    if state.desk.agent_is_busy() {
        return Err(err(StatusCode::CONFLICT, "Teachflow is using this page. Pause it first."));
    }
    let done = match body_str(&body, "action").unwrap_or_default().as_str() {
        "back" => view.history(-1).await,
        "forward" => view.history(1).await,
        "reload" => view.reload().await,
        "close_popup" => view.close_popup().await,
        "open" => {
            let url = body_str(&body, "url").unwrap_or_default();
            if !url.starts_with("https://") && !url.starts_with("http://") {
                return Err(err(StatusCode::BAD_REQUEST, "the address must start with http:// or https://"));
            }
            view.navigate(&url).await
        }
        other => return Err(err(StatusCode::BAD_REQUEST, format!("unknown action '{other}'"))),
    };
    done.map_err(page_problem)?;
    Ok(Json(json!({ "ok": true })))
}

/// Show Chrome in a normal window instead of the panel, or go back.
async fn api_browser_separate(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    if state.desk.running_session().is_some() {
        return Err(err(StatusCode::CONFLICT, "Stop the task first: Chrome has to start again for this."));
    }
    let on = body_bool(&body, "on").unwrap_or(true);
    let hub = state.desk.hub.clone();
    tokio::spawn(async move {
        if let Err(e) = hub.use_separate_window(on).await {
            tracing::warn!("cannot restart Chrome: {e}");
        }
    });
    Ok(Json(json!({ "ok": true })))
}

async fn api_close_chat(State(state): State<Arc<AppState>>, AxumPath(id): AxumPath<String>) -> ApiResult {
    if state.desk.running_session().is_some() {
        return Err(err(StatusCode::CONFLICT, "a task may be using this chat; stop it first"));
    }
    state.desk.hub.close_chat(&id).await.map_err(page_problem)?;
    Ok(Json(json!({ "ok": true })))
}

/// Show a page in the panel: one the agent opened (a login page), or at an
/// address the user typed.
async fn api_browser_open(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    if let Some(tab_id) = body_str(&body, "tab_id") {
        state.desk.open_page(&tab_id).await.map_err(refused)?;
        return Ok(Json(json!({ "ok": true })));
    }
    let url = body_str(&body, "url").unwrap_or_default();
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return Err(err(StatusCode::BAD_REQUEST, "the address must start with http:// or https://"));
    }
    let tab_id = state.desk.open_url(&url).await.map_err(refused)?;
    Ok(Json(json!({ "ok": true, "tab_id": tab_id })))
}

// ---------------------------------------------------------------------------
// Saved sign-ins
// ---------------------------------------------------------------------------

async fn api_signins(State(state): State<Arc<AppState>>) -> ApiResult {
    Ok(Json(json!({ "signins": state.desk.sign_ins() })))
}

async fn api_add_signin(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    let new: NewSignIn = serde_json::from_value(body)
        .map_err(|e| err(StatusCode::BAD_REQUEST, format!("unknown sign-in: {e}")))?;
    let view = state.desk.add_sign_in(new).map_err(refused)?;
    Ok(Json(json!({ "ok": true, "signin": view })))
}

async fn api_delete_signin(State(state): State<Arc<AppState>>, AxumPath(id): AxumPath<String>) -> ApiResult {
    if state.desk.delete_sign_in(&id) {
        Ok(Json(json!({ "ok": true })))
    } else {
        Err(err(StatusCode::NOT_FOUND, "no such saved sign-in"))
    }
}

/// The user answered the sign-in card. A password in the body goes into the
/// vault and is never sent back.
async fn api_signin_answer(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    let answer: SignInAnswer = serde_json::from_value(body)
        .map_err(|e| err(StatusCode::BAD_REQUEST, format!("unknown answer: {e}")))?;
    let engine = running_engine(&state)?;
    // Signing in by hand is noted, so the settings can list and forget it.
    if matches!(answer.choice.as_str(), "by_hand" | "by_hand_done") {
        let live = engine.live_view();
        if let Some(request) = live.get("sign_in") {
            if let Some(origin) = request.get("origin").and_then(|v| v.as_str()) {
                state.desk.note_hand_sign_in(origin);
            }
        }
    }
    engine
        .answer_sign_in(answer)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

async fn api_forget_hand(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    let origin = body_str(&body, "origin")
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "'origin' is required"))?;
    state.desk.forget_hand_sign_in(&origin).await;
    Ok(Json(json!({ "ok": true })))
}

/// The user answered "may Teachflow use this computer?".
async fn api_computer_answer(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    let request_id = body_str(&body, "request_id").unwrap_or_default();
    let answer: ComputerAnswer = serde_json::from_value(body.get("answer").cloned().unwrap_or(Value::Null))
        .map_err(|e| err(StatusCode::BAD_REQUEST, format!("unknown answer: {e}")))?;
    running_engine(&state)?
        .answer_computer(&request_id, answer)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// The user looked at the notice (a page that did not load, a program).
async fn api_notice_clear(State(state): State<Arc<AppState>>) -> ApiResult {
    running_engine(&state)?.clear_notice();
    Ok(Json(json!({ "ok": true })))
}

// ---------------------------------------------------------------------------
// Teachflow's own screen
// ---------------------------------------------------------------------------

async fn api_screen_picture(State(state): State<Arc<AppState>>) -> Result<Response, ApiError> {
    let png = state.desk.screen_picture().await.map_err(refused)?;
    Ok((
        [
            (header::CONTENT_TYPE.as_str(), "image/png".to_string()),
            (header::CACHE_CONTROL.as_str(), "no-store".to_string()),
        ],
        png,
    )
        .into_response())
}

async fn api_screen_input(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    match body_str(&body, "action").unwrap_or_default().as_str() {
        "click" => {
            let x = body.get("x").and_then(|v| v.as_f64()).unwrap_or(0.5);
            let y = body.get("y").and_then(|v| v.as_f64()).unwrap_or(0.5);
            state.desk.screen_click(x, y).await.map_err(refused)?;
        }
        "key" => {
            let key = body_str(&body, "key")
                .ok_or_else(|| err(StatusCode::BAD_REQUEST, "'key' is required"))?;
            state.desk.screen_key(&key).await.map_err(refused)?;
        }
        other => {
            return Err(err(StatusCode::BAD_REQUEST, format!("unknown screen action '{other}'")));
        }
    }
    Ok(Json(json!({ "ok": true })))
}

// ---------------------------------------------------------------------------
// The running task
// ---------------------------------------------------------------------------

fn running_engine(state: &AppState) -> Result<Arc<Engine>, ApiError> {
    state
        .desk
        .engine()
        .ok_or_else(|| err(StatusCode::CONFLICT, "no task is running"))
}

async fn api_control(
    State(state): State<Arc<AppState>>,
    AxumPath(action): AxumPath<String>,
) -> ApiResult {
    if action == "stop" {
        // Also works while the task is still starting.
        return if state.desk.stop() {
            Ok(Json(json!({ "ok": true, "action": action })))
        } else {
            Err(err(StatusCode::CONFLICT, "no task is running"))
        };
    }
    let engine = running_engine(&state)?;
    match action.as_str() {
        "pause" => engine.pause(),
        "resume" => engine.resume(),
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
    running_engine(&state)?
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
    running_engine(&state)?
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
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    // The dashboard missed something and has to load it all.
                    return Some((Ok(Event::default().data("{\"kind\":\"reload\"}")), rx));
                }
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

/// The folder of the session in `?session=`, or the main one.
fn folder_of(state: &AppState, query: &HashMap<String, String>) -> Result<PathBuf, ApiError> {
    match query.get("session").filter(|id| !id.is_empty()) {
        Some(id) => state.desk.session_folder(id).ok_or_else(unknown_session),
        None => Ok(state.desk.home().to_path_buf()),
    }
}

async fn api_screenshot(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
    Query(query): Query<HashMap<String, String>>,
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
    let dir = folder_of(&state, &query)?.join(STATE_DIR).join("screenshots");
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
    let folder = folder_of(&state, &query)?;
    let files = FileAdapter::new(&folder)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let resolved = files
        .resolve(&raw, false)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    let path: &Path = resolved.path();
    if is_private_state(&folder, path) {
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
    let desk = state.desk.clone();
    let app = router(state);
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| anyhow::anyhow!("cannot bind {addr}: {e}"))?;
    tracing::info!("Teachflow UI listening on http://{addr}");
    desk.warm_up();
    tokio::select! {
        ended = axum::serve(listener, app).into_future() => ended.map_err(|e| anyhow::anyhow!("server error: {e}"))?,
        _ = asked_to_end() => {}
    }
    // Chrome saves the sign-in when it is closed properly.
    desk.shutdown().await;
    Ok(())
}

/// Resolves when the user or the system wants the program to end.
pub async fn asked_to_end() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

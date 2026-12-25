import sys
sys.path.insert(0, '/tmp/tf')
from e import apply

S = 'crates/teachflow-app/src/server.rs'
apply(S, [
    ('''use teachflow_core::types::ApprovalMode;''', '''use teachflow_core::types::{ApprovalMode, ComputerAnswer, WorkScope};'''),
    ('''        .route("/api/browser/chats/{id}", delete(api_close_chat))''',
     '''        .route("/api/browser/chats/{id}", delete(api_close_chat))
        .route("/api/browser/open", post(api_browser_open))
        .route("/api/browser/signed-in", post(api_browser_signed_in))
        .route("/api/signins", get(api_sign_ins).post(api_save_sign_in))
        .route("/api/signins/{id}", delete(api_delete_sign_in).post(api_change_sign_in))
        .route("/api/signins/hand", post(api_forget_hand_sign_in))
        .route("/api/computer", get(api_computer))
        .route("/api/computer/answer", post(api_computer_answer))
        .route("/api/signin/answer", post(api_sign_in_answer))
        .route("/api/notice", delete(api_clear_notice))'''),
    ('''        "sandboxed": TerminalManager::new(desk.home()).is_sandboxed(),
        "version": env!("CARGO_PKG_VERSION"),''',
     '''        "sandboxed": TerminalManager::new(desk.home()).is_sandboxed(),
        "screen": teachflow_computer::screen_support(),
        "version": env!("CARGO_PKG_VERSION"),'''),
    ('''    state
        .desk
        .change_permissions(mode, body_bool(&body, "auto_approve_terminal"));
    Ok(Json(state.desk.settings_view()))''',
     '''    let work_scope = match body_str(&body, "work_scope") {
        None => None,
        Some(scope) => Some(serde_json::from_value::<WorkScope>(json!(scope)).map_err(|_| {
            err(
                StatusCode::BAD_REQUEST,
                format!("unknown work_scope '{scope}' (use 'project' or 'computer')"),
            )
        })?),
    };
    state.desk.change_permissions(
        mode,
        body_bool(&body, "auto_approve_terminal"),
        work_scope,
        body_bool(&body, "allow_sign_in"),
        body_bool(&body, "allow_sign_up"),
    );
    Ok(Json(state.desk.settings_view()))'''),
    ('''        if !only_looking && state.desk.agent_is_busy() {
            return Err(err(StatusCode::CONFLICT, "Teachflow is using this page. Pause it first."));
        }''',
     '''        if !only_looking && state.desk.agent_is_busy() && !state.desk.sign_in_waits_for_hand() {
            return Err(err(StatusCode::CONFLICT, "Teachflow is using this page. Pause it first."));
        }'''),
    ('''        if state.desk.agent_is_busy() {
        return Err(err(StatusCode::CONFLICT, "Teachflow is using this page. Pause it first."));
    }''',
     '''        if state.desk.agent_is_busy() && !state.desk.sign_in_waits_for_hand() {
        return Err(err(StatusCode::CONFLICT, "Teachflow is using this page. Pause it first."));
    }'''),
    ('''async fn api_events(''', '''// ---------------------------------------------------------------------------
// Sign-ins and the computer
// ---------------------------------------------------------------------------

fn bad_request(message: impl Into<String>) -> ApiError {
    err(StatusCode::BAD_REQUEST, message)
}

/// Open a site in the browser panel so that the user can look at it or sign
/// in there.
async fn api_browser_open(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    let address = body_str(&body, "url").unwrap_or_default();
    if address.is_empty() {
        return Err(bad_request("give the address of the site, for example example.com"));
    }
    let page = state.desk.open_page(&address).await.map_err(refused)?;
    let size = |key: &str| body.get(key).and_then(Value::as_f64).map(|n| n as u32);
    if let (Some(tab), Some(width), Some(height)) =
        (page.get("tab_id").and_then(|v| v.as_str()), size("width"), size("height"))
    {
        if !state.desk.hub.view().separate_window {
            if let Ok(view) = state.desk.hub.show(tab).await {
                let _ = view.fit(width, height).await;
            }
        }
    }
    Ok(Json(page))
}

/// The user says they signed in to the page that is shown. The browser
/// profile keeps it, and the list of sign-ins shows the site.
async fn api_browser_signed_in(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    let address = match body_str(&body, "url") {
        Some(url) => url,
        None => {
            let view = state.desk.hub.shown().ok_or_else(no_page)?;
            view.info().url
        }
    };
    if !address.starts_with("http") {
        return Err(bad_request("this page is not a website"));
    }
    state.desk.note_hand_sign_in(&address);
    Ok(Json(state.desk.sign_ins()))
}

async fn api_sign_ins(State(state): State<Arc<AppState>>) -> ApiResult {
    Ok(Json(state.desk.sign_ins()))
}

fn sign_in_from(body: &Value) -> crate::vault::NewSignIn {
    let text = |key: &str| body.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string();
    crate::vault::NewSignIn {
        origin: text("origin"),
        label: text("label"),
        username: text("username"),
        email: text("email"),
        password: body.get("password").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        first_name: text("first_name"),
        last_name: text("last_name"),
    }
}

async fn api_save_sign_in(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    let saved = state.desk.save_sign_in(None, sign_in_from(&body)).map_err(refused)?;
    Ok(Json(json!({ "saved": saved, "sign_ins": state.desk.sign_ins() })))
}

async fn api_change_sign_in(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> ApiResult {
    let saved = state.desk.save_sign_in(Some(&id), sign_in_from(&body)).map_err(refused)?;
    Ok(Json(json!({ "saved": saved, "sign_ins": state.desk.sign_ins() })))
}

async fn api_delete_sign_in(State(state): State<Arc<AppState>>, AxumPath(id): AxumPath<String>) -> ApiResult {
    state.desk.delete_sign_in(&id).map_err(refused)?;
    Ok(Json(state.desk.sign_ins()))
}

/// Forget a sign-in that was made by hand: the browser signs out of the site.
async fn api_forget_hand_sign_in(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    let origin = body_str(&body, "origin").unwrap_or_default();
    state.desk.forget_hand_sign_in(&origin).await.map_err(refused)?;
    Ok(Json(state.desk.sign_ins()))
}

/// What can be done on this computer, and what the running task asked for.
async fn api_computer(State(state): State<Arc<AppState>>) -> ApiResult {
    Ok(Json(state.desk.computer_view().await))
}

/// The answer to "may Teachflow use this computer?".
async fn api_computer_answer(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    let answer = match body_str(&body, "answer").unwrap_or_default().as_str() {
        "allow" | "allow_always" => ComputerAnswer::Allow,
        "once" => ComputerAnswer::Once,
        "deny" => ComputerAnswer::Deny,
        other => return Err(bad_request(format!("unknown answer '{other}' (use 'allow', 'once' or 'deny')"))),
    };
    let id = body_str(&body, "id").unwrap_or_default();
    running_engine(&state)?
        .answer_computer(&id, answer)
        .map_err(|e| err(StatusCode::CONFLICT, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// The answer to the sign-in card. The password goes from here straight into
/// the vault; it is not logged and not sent anywhere else.
async fn api_sign_in_answer(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    let mut answer: crate::signin::SignInAnswer = serde_json::from_value(body.clone())
        .map_err(|e| bad_request(format!("this is not a sign-in answer: {e}")))?;
    answer.password = body.get("password").and_then(|v| v.as_str()).unwrap_or("").to_string();
    running_engine(&state)?
        .answer_sign_in(answer)
        .map_err(|e| err(StatusCode::CONFLICT, e))?;
    Ok(Json(json!({ "ok": true })))
}

async fn api_clear_notice(State(state): State<Arc<AppState>>) -> ApiResult {
    if let Some(engine) = state.desk.engine() {
        engine.clear_notice();
    }
    Ok(Json(json!({ "ok": true })))
}

async fn api_events('''),
])
print('ok')

import sys
sys.path.insert(0, '/tmp/tf')
from e import apply

S = 'crates/teachflow-app/src/server.rs'
apply(S, [
    ('''        .route("/api/browser/open", post(api_browser_open))''',
     '''        .route("/api/browser/open", post(api_browser_open))
        .route("/api/browser/program", post(api_start_program))
        .route("/api/screen/picture", get(api_screen_picture))'''),
    ('''    let events: Vec<InputEvent> = serde_json::from_value(body["events"].clone())
        .map_err(|e| err(StatusCode::BAD_REQUEST, format!("unknown input: {e}")))?;
    let view = state.desk.hub.shown().ok_or_else(no_page)?;
    let mut answer = json!({ "ok": true });
    for event in events {
        let only_looking = matches!(event, InputEvent::Wheel { .. } | InputEvent::Copy);
        if !only_looking && state.desk.agent_is_busy() && !state.desk.sign_in_waits_for_hand() {
            return Err(err(StatusCode::CONFLICT, "Teachflow is using this page. Pause it first."));
        }
        if let Some(Value::Object(result)) = view.input(event).await.map_err(page_problem)? {
            for (key, value) in result {
                answer[key] = value;
            }
        }
    }
    Ok(Json(answer))''',
     '''    let events: Vec<Value> = body["events"]
        .as_array()
        .cloned()
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "'events' must be a list"))?;
    let view = state.desk.hub.shown();
    let mut answer = json!({ "ok": true });
    for raw in events {
        // Keys for the program that has the focus on Teachflow's screen.
        if raw["type"] == "screen_key" {
            let key = raw["key"].as_str().unwrap_or("");
            if state.desk.agent_is_busy() {
                return Err(err(StatusCode::CONFLICT, "Teachflow is working on its screen. Pause it first."));
            }
            state.desk.screen_key(key).await.map_err(page_problem)?;
            continue;
        }
        let event: InputEvent = serde_json::from_value(raw)
            .map_err(|e| err(StatusCode::BAD_REQUEST, format!("unknown input: {e}")))?;
        let Some(view) = &view else { return Err(no_page()) };
        let only_looking = matches!(event, InputEvent::Wheel { .. } | InputEvent::Copy);
        if !only_looking && state.desk.agent_is_busy() && !state.desk.sign_in_waits_for_hand() {
            return Err(err(StatusCode::CONFLICT, "Teachflow is using this page. Pause it first."));
        }
        if let Some(Value::Object(result)) = view.input(event).await.map_err(page_problem)? {
            for (key, value) in result {
                answer[key] = value;
            }
        }
    }
    Ok(Json(answer))'''),
    ('''async fn api_sign_ins(State(state): State<Arc<AppState>>) -> ApiResult {''',
     '''/// Start a program on Teachflow's own screen, for the user.
async fn api_start_program(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> ApiResult {
    let command = body_str(&body, "command").unwrap_or_default();
    if command.is_empty() {
        return Err(bad_request("name a program, for example gnome-calculator"));
    }
    if state.desk.agent_is_busy() {
        return Err(err(StatusCode::CONFLICT, "Teachflow is working right now. Pause it first."));
    }
    state.desk.start_program(&command).await.map_err(refused)?;
    Ok(Json(json!({ "ok": true })))
}

/// The next picture of Teachflow's own screen after number `after`.
async fn api_screen_picture(
    State(state): State<Arc<AppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let after = query.get("after").and_then(|v| v.parse().ok()).unwrap_or(0);
    let wait = query.get("fresh").is_none();
    let started = std::time::Instant::now();
    let mut last: Option<(u64, Vec<u8>)> = None;
    let mut number = after;
    loop {
        let Some((digest, jpeg)) = state.desk.screen_picture().await.map_err(page_problem)? else {
            return Ok(StatusCode::NO_CONTENT.into_response());
        };
        if number != after && last.as_ref().is_none_or(|(_, old)| *old != jpeg) {
            last = Some((number, jpeg));
            break;
        }
        number += 1;
        if last.is_none() && number == after + 1 && !wait {
            last = Some((number, jpeg));
            break;
        }
        last = Some((number, jpeg));
        if !wait || started.elapsed() > Duration::from_secs(8) {
            if wait {
                return Ok(StatusCode::NO_CONTENT.into_response());
            }
            break;
        }
        let _ = digest;
        tokio::time::sleep(Duration::from_millis(450)).await;
    }
    let Some((number, jpeg)) = last else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    Ok((
        [
            (header::CONTENT_TYPE.as_str(), "image/jpeg".to_string()),
            (header::CACHE_CONTROL.as_str(), "no-store".to_string()),
            ("x-picture", number.to_string()),
        ],
        jpeg,
    )
        .into_response())
}

async fn api_sign_ins(State(state): State<Arc<AppState>>) -> ApiResult {'''),
])

D = 'crates/teachflow-app/src/desk.rs'
apply(D, [
    ('''    /// What can be done on this computer: the screen, the folders.''',
     '''    /// Start a program on Teachflow's own screen, for the user.
    pub async fn start_program(&self, command: &str) -> Result<(), Refusal> {
        if self.defaults.mock {
            return refuse("no_screen", "this Teachflow runs without a screen (--mock)");
        }
        let support = teachflow_computer::screen_support();
        if !support.available {
            return refuse("no_screen", support.reason.unwrap_or_else(|| "the screen is not available".into()));
        }
        let command = command.trim();
        if !teachflow_core::permissions::is_program(command) {
            return refuse("bad_program", "give the name of one program, without arguments");
        }
        let (program, _) = self.screen.find_launchable(command).map_err(|e| Refusal { code: "bad_program", message: e })?;
        self.screen
            .launch_on_screen(&program, &[])
            .await
            .map_err(|e| Refusal { code: "bad_program", message: e })?;
        Ok(())
    }

    /// A key pressed on the screen by the user.
    pub async fn screen_key(&self, key: &str) -> Result<(), String> {
        let allowed = ["Backspace", "Tab", "Escape", "Delete", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Home", "End", "PageUp", "PageDown", "Return"];
        if !allowed.contains(&key) {
            return Err("this key is not passed on".into());
        }
        use teachflow_core::types::Screen;
        self.screen.press_key(key).await
    }

    /// A picture of Teachflow's own screen as JPEG, with a digest of it.
    pub async fn screen_picture(&self) -> Result<Option<(String, Vec<u8>)>, String> {
        use teachflow_core::types::Screen;
        if !self.screen.is_awake() && !self.screen.started_here() && self.hub.browser().await.is_none() {
            return Ok(None);
        }
        let picture = match self.screen.picture().await {
            Ok(picture) => picture,
            Err(_) => return Ok(None),
        };
        let jpeg = png_to_jpeg(&picture.png)?;
        let digest = teachflow_computer::files::sha256_hex(&jpeg);
        Ok(Some((digest, jpeg)))
    }

    /// What can be done on this computer: the screen, the folders.'''),
    ('''fn canonical(path: &Path) -> PathBuf {''', '''/// The picture of the screen as JPEG: what the panel shows of pages too.
fn png_to_jpeg(png: &[u8]) -> Result<Vec<u8>, String> {
    // `scrot` can write JPEG itself; the caller asks for PNG only for the agent.
    let _ = png;
    Err("the screen picture is not available as JPEG".into())
}

fn canonical(path: &Path) -> PathBuf {'''),
])
print('ok')

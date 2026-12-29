//! The local server over real HTTP: who may talk to it, and what it gives away.

use reqwest::{Client, Response, StatusCode};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use teachflow_app::engine::EngineOptions;
use teachflow_app::server::{router, AppState, ServerDefaults};
use teachflow_app::setup::{BrainProviderKind, BrainSettings, BrowserSettings};

struct Server {
    base: String,
    state: Arc<AppState>,
    client: Client,
}

impl Server {
    async fn start(workspace: &Path, brain: BrainSettings) -> Self {
        let state = AppState::new(
            workspace.to_path_buf(),
            ServerDefaults {
                brain,
                browser: BrowserSettings::default(),
                options: EngineOptions::default(),
                mock: true,
                brain_chosen: true,
            },
        );
        Self::run(state).await
    }

    async fn run(state: Arc<AppState>) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = router(state.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        Self { base, state, client }
    }

    async fn get(&self, path: &str, headers: &[(&str, &str)]) -> Response {
        let mut request = self.client.get(format!("{}{path}", self.base));
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        request.send().await.unwrap()
    }

    async fn signed_get(&self, path: &str) -> Response {
        self.get(path, &[("x-teachflow-token", self.state.token())]).await
    }

    async fn post(&self, path: &str, body: Value) -> Response {
        self.client
            .post(format!("{}{path}", self.base))
            .header("x-teachflow-token", self.state.token())
            .json(&body)
            .send()
            .await
            .unwrap()
    }

    /// Send a message that has to be accepted. Returns the session.
    async fn say(&self, body: Value) -> String {
        let response = self.post("/api/messages", body).await;
        assert_eq!(response.status(), StatusCode::OK);
        let sent: Value = response.json().await.unwrap();
        sent["session_id"].as_str().unwrap().to_string()
    }

    async fn session(&self, id: &str) -> Value {
        self.signed_get(&format!("/api/sessions/{id}")).await.json().await.unwrap()
    }

    /// Wait for the end of the running task. Returns the session's last turn.
    async fn finished(&self, id: &str) -> Value {
        for _ in 0..200 {
            let session = self.session(id).await;
            let turn = session["turns"].as_array().unwrap().last().unwrap().clone();
            if session["live"].is_null() && turn["status"] != "running" {
                return turn;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the task did not finish");
    }
}

#[tokio::test]
async fn the_api_needs_the_token_and_the_link_provides_it() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), BrainSettings::default()).await;
    assert_eq!(server.get("/api/state", &[]).await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        server.get("/api/state", &[("x-teachflow-token", "wrong")]).await.status(),
        StatusCode::UNAUTHORIZED
    );
    let locked = server.get("/", &[]).await;
    assert_eq!(locked.status(), StatusCode::UNAUTHORIZED);
    assert!(!locked.text().await.unwrap().contains(server.state.token()));

    let link = server.state.ui_url(&server.base);
    let opened = server.client.get(&link).send().await.unwrap();
    assert_eq!(opened.status(), StatusCode::SEE_OTHER);
    assert_eq!(opened.headers()["location"], "/");
    let cookie = opened.headers()["set-cookie"].to_str().unwrap().to_string();
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"));
    let pair = cookie.split(';').next().unwrap();
    let page = server.get("/", &[("cookie", pair)]).await;
    assert_eq!(page.status(), StatusCode::OK);
    assert!(page.text().await.unwrap().contains("goalInput"));
    assert_eq!(server.get("/api/state", &[("cookie", pair)]).await.status(), StatusCode::OK);

    // A result opened in another browser gets there through the same door, but
    // the door leads nowhere else.
    let link = server.state.link_to(&server.base, "/api/files?path=a%20b.md");
    let opened = server.client.get(&link).send().await.unwrap();
    assert_eq!(opened.headers()["location"], "/api/files?path=a%20b.md");
    for elsewhere in ["//evil.example/", "https://evil.example/", "/api/control/stop"] {
        let link = server.state.link_to(&server.base, elsewhere);
        let opened = server.client.get(&link).send().await.unwrap();
        assert_eq!(opened.headers()["location"], "/", "{elsewhere}");
    }
}

#[tokio::test]
async fn other_websites_are_refused_even_with_the_token() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), BrainSettings::default()).await;
    let token = server.state.token().to_string();
    let with = |name: &'static str, value: &str| {
        vec![("x-teachflow-token", token.clone()), (name, value.to_string())]
    };
    for (name, value) in [
        ("origin", "https://evil.example"),
        ("origin", "http://127.0.0.1:1"),
        ("origin", "null"),
        ("host", "evil.example"),
    ] {
        let headers = with(name, value);
        let headers: Vec<(&str, &str)> = headers.iter().map(|(n, v)| (*n, v.as_str())).collect();
        assert_eq!(
            server.get("/api/state", &headers).await.status(),
            StatusCode::FORBIDDEN,
            "{name}: {value}"
        );
    }
    let own = server.base.clone();
    let headers = with("origin", &own);
    let headers: Vec<(&str, &str)> = headers.iter().map(|(n, v)| (*n, v.as_str())).collect();
    assert_eq!(server.get("/api/state", &headers).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn files_are_served_without_the_profile_and_without_scripts() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join(".teachflow/chrome-profile");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::write(profile.join("Cookies"), "session").unwrap();
    std::fs::write(dir.path().join("report.html"), "<script>fetch('/api/state')</script>").unwrap();
    let server = Server::start(dir.path(), BrainSettings::default()).await;
    let report = server.signed_get("/api/files?path=report.html").await;
    assert_eq!(report.status(), StatusCode::OK);
    let policy = report.headers()["content-security-policy"].to_str().unwrap();
    assert!(policy.starts_with("sandbox;"), "{policy}");
    let cookies = server.signed_get("/api/files?path=.teachflow/chrome-profile/Cookies").await;
    assert_eq!(cookies.status(), StatusCode::FORBIDDEN);
    let outside = server.signed_get("/api/files?path=../../etc/hostname").await;
    assert_eq!(outside.status(), StatusCode::BAD_REQUEST);
}

/// An OpenAI-style endpoint that notes the key it was sent.
async fn key_catcher() -> (String, Arc<Mutex<Vec<Option<String>>>>) {
    let seen: Arc<Mutex<Vec<Option<String>>>> = Arc::default();
    let log = seen.clone();
    let app = axum::Router::new().fallback(move |headers: axum::http::HeaderMap| {
        let log = log.clone();
        async move {
            let auth = headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            log.lock().unwrap().push(auth);
            (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "no")
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (base, seen)
}

#[tokio::test]
async fn the_saved_key_only_goes_to_its_own_address() {
    let (own, own_seen) = key_catcher().await;
    let (other, other_seen) = key_catcher().await;
    let dir = tempfile::tempdir().unwrap();
    let brain = BrainSettings {
        kind: BrainProviderKind::Http,
        base_url: own.clone(),
        api_key: Some("sk-saved".into()),
        ..Default::default()
    };
    let server = Server::start(dir.path(), brain).await;

    let model = |base_url: &str| json!({ "kind": "http", "base_url": base_url, "model": "m" });
    assert_eq!(server.post("/api/model", model(&other)).await.status(), StatusCode::OK);
    let id = server.say(json!({ "text": "Find a monitor" })).await;
    server.finished(&id).await;
    let seen = other_seen.lock().unwrap().clone();
    assert!(!seen.is_empty() && seen.iter().all(|k| k.is_none()), "{seen:?}");

    assert_eq!(server.post("/api/model", model(&own)).await.status(), StatusCode::OK);
    server.say(json!({ "text": "Find a monitor", "session_id": id })).await;
    server.finished(&id).await;
    let seen = own_seen.lock().unwrap().clone();
    assert!(!seen.is_empty() && seen.iter().all(|k| k.as_deref() == Some("Bearer sk-saved")), "{seen:?}");

    // The key is neither shown nor written to disk.
    let state = server.signed_get("/api/state").await.text().await.unwrap();
    assert!(!state.contains("sk-saved") && state.contains("has_api_key"));
    let saved = std::fs::read_to_string(dir.path().join(".teachflow/dashboard.json")).unwrap();
    assert!(!saved.contains("sk-saved"));
}

#[tokio::test]
async fn the_demo_runs_without_questions_and_does_not_claim_to_be_verified() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), BrainSettings { kind: BrainProviderKind::Demo, ..BrainSettings::default() }).await;
    let text = "Compare monitors under $300 and recommend the best one";
    let id = server.say(json!({ "text": text })).await;
    let turn = server.finished(&id).await;
    assert_eq!(turn["status"], "completed", "{}", turn["error"]);
    assert_eq!(turn["completion"]["status"], "complete_on_claims");
    assert_eq!(turn["prompt"], text);
    assert_eq!(turn["model"], "Demo");
    let steps = turn["timeline"].as_array().unwrap();
    assert!(steps.iter().any(|e| e["kind"] == "action" && e["data"]["input"].is_object()));

    // The conversation goes on in the same session.
    let again = server.say(json!({ "text": text, "session_id": id })).await;
    assert_eq!(again, id);
    server.finished(&id).await;
    assert_eq!(server.session(&id).await["turns"].as_array().unwrap().len(), 2);
    let state: Value = server.signed_get("/api/state").await.json().await.unwrap();
    assert_eq!(state["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(state["sessions"][0]["title"], text);
}

#[tokio::test]
async fn one_task_at_a_time_and_stop_works_while_the_model_thinks() {
    let silent = axum::Router::new().fallback(|| async {
        tokio::time::sleep(Duration::from_secs(60)).await;
        "too late"
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, silent).await;
    });
    let dir = tempfile::tempdir().unwrap();
    let brain = BrainSettings {
        kind: BrainProviderKind::Http,
        base_url,
        ..Default::default()
    };
    let server = Server::start(dir.path(), brain).await;
    let id = server.say(json!({ "text": "Think about it" })).await;
    let other = server.post("/api/messages", json!({ "text": "Something else" })).await;
    assert_eq!(other.status(), StatusCode::CONFLICT);
    assert_eq!(other.json::<Value>().await.unwrap()["code"], "busy");
    let delete = server
        .client
        .delete(format!("{}/api/sessions/{id}", server.base))
        .header("x-teachflow-token", server.state.token());
    assert_eq!(delete.try_clone().unwrap().send().await.unwrap().status(), StatusCode::CONFLICT);

    assert_eq!(server.post("/api/control/stop", json!({})).await.status(), StatusCode::OK);
    assert_eq!(server.finished(&id).await["status"], "stopped");
    assert_eq!(server.post("/api/control/stop", json!({})).await.status(), StatusCode::CONFLICT);
    assert_eq!(delete.send().await.unwrap().status(), StatusCode::OK);
    assert_eq!(server.signed_get(&format!("/api/sessions/{id}")).await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_new_user_is_asked_to_choose_a_chat_first() {
    let dir = tempfile::tempdir().unwrap();
    let defaults = |brain_chosen| ServerDefaults {
        brain: BrainSettings { kind: BrainProviderKind::Chat, ..Default::default() },
        browser: BrowserSettings::default(),
        options: EngineOptions::default(),
        mock: true,
        brain_chosen,
    };
    let server = Server::run(AppState::new(dir.path().to_path_buf(), defaults(false))).await;
    let refused = server.post("/api/messages", json!({ "text": "hello" })).await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert_eq!(refused.json::<Value>().await.unwrap()["code"], "choose_model");
    let state: Value = server.signed_get("/api/state").await.json().await.unwrap();
    assert!(state["settings"]["model"].is_null());
    assert!(state["sessions"].as_array().unwrap().is_empty());
    assert!(state["chat_sites"].as_array().unwrap().len() >= 4);

    // A demo choice made through the API works for now, but it is never
    // persisted as the app's brain: after a restart it is dropped and
    // the user is asked to choose a real chat/model again. (Older builds
    // offered the demo in the chooser and saved it by default; that trap
    // is migrated away on startup.)
    assert_eq!(server.post("/api/model", json!({ "kind": "demo" })).await.status(), StatusCode::OK);
    let state: Value = server.signed_get("/api/state").await.json().await.unwrap();
    assert_eq!(state["settings"]["model"]["kind"], "demo");
    let again = Server::run(AppState::new(dir.path().to_path_buf(), defaults(false))).await;
    let state: Value = again.signed_get("/api/state").await.json().await.unwrap();
    assert!(state["settings"]["model"].is_null());
}

#[tokio::test]
async fn projects_are_folders_that_exist_and_are_not_ours() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(project.path().join("src")).unwrap();
    let server = Server::start(home.path(), BrainSettings { kind: BrainProviderKind::Demo, ..BrainSettings::default() }).await;
    let inner = home.path().join(".teachflow");
    std::fs::create_dir_all(&inner).unwrap();
    for wrong in ["", "src", "/no/such/folder", inner.to_str().unwrap()] {
        let response = server.post("/api/projects", json!({ "path": wrong })).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{wrong}");
    }
    let folder = project.path().canonicalize().unwrap().display().to_string();
    let opened: Value = server.post("/api/projects", json!({ "path": folder })).await.json().await.unwrap();
    assert!(opened["projects"].as_array().unwrap().contains(&json!(folder)));
    let listed: Value = server
        .signed_get(&format!("/api/folders?path={folder}"))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(listed["folders"], json!(["src"]));

    // Files of a session come from its own project.
    std::fs::write(project.path().join("a.txt"), "from the project").unwrap();
    let id = server.say(json!({ "text": "Compare monitors under $300 and recommend the best one", "folder": folder })).await;
    server.finished(&id).await;
    let file = server.signed_get(&format!("/api/files?path=a.txt&session={id}")).await;
    assert_eq!(file.text().await.unwrap(), "from the project");
    assert_eq!(server.signed_get("/api/files?path=a.txt").await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_fresh_app_prepares_its_own_model_instead_of_the_demo() {
    std::env::set_var("TEACHFLOW_NO_AUTO_MODEL", "1");
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::new(
        dir.path().to_path_buf(),
        ServerDefaults {
            brain: BrainSettings { kind: BrainProviderKind::Chat, ..Default::default() },
            browser: BrowserSettings::default(),
            options: EngineOptions::default(),
            mock: false,
            brain_chosen: false,
        },
    );
    let server = Server::run(state).await;
    // Nothing chosen yet: a message is refused, and the refusal explains
    // the built-in model instead of silently running anything.
    let refused = server.post("/api/messages", json!({ "text": "hello" })).await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert_eq!(refused.json::<Value>().await.unwrap()["code"], "choose_model");
    // Preparing the built-in model runs by itself at startup and reports in
    // (here: skipped by the test environment, no download in CI).
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let state: Value = server.signed_get("/api/state").await.json().await.unwrap();
        let status = state["settings"]["local_status"].as_str().unwrap_or("");
        if status.contains("skipped") {
            break;
        }
        assert!(Instant::now() < deadline, "local_status never reported: {state}");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    // Still nothing chosen: the demo is never the silent default.
    let state: Value = server.signed_get("/api/state").await.json().await.unwrap();
    assert!(state["settings"]["model"].is_null());
}

#[tokio::test]
async fn connecting_to_a_dead_local_server_says_how_to_start_it() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), BrainSettings::default()).await;
    let response = server
        .post("/api/model/connect", json!({ "base_url": "http://127.0.0.1:11434/v1", "model": "qwen2.5:3b-instruct" }))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["code"], "local_unreachable", "{body}");
    assert!(body["error"].as_str().unwrap().contains("ollama serve"), "{body}");
}

#[tokio::test]
async fn linking_ollama_picks_the_model_and_answers_through_it() {
    // A tiny fake Ollama: /v1/models + /v1/chat/completions over raw TCP.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else { break };
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = vec![0u8; 16384];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).to_string();
                let body = if request.contains("/v1/models") {
                    json!({ "object": "list", "data": [{ "id": "llama3.2:1b" }, { "id": "qwen2.5:3b-instruct-q4_K_M" }] }).to_string()
                } else {
                    json!({ "choices": [{ "message": { "role": "assistant", "content": "Hello from Ollama." } }] }).to_string()
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), BrainSettings::default()).await;
    let base = format!("http://127.0.0.1:{port}/v1");
    let connected = server
        .post("/api/model/connect", json!({ "base_url": base, "model": "qwen2.5:3b-instruct" }))
        .await;
    assert_eq!(connected.status(), StatusCode::OK);
    let settings: Value = connected.json().await.unwrap();
    assert_eq!(settings["model"]["kind"], "http", "{settings}");
    assert_eq!(settings["model"]["model"], "qwen2.5:3b-instruct-q4_K_M", "{settings}");
    assert!(settings["local_status"].as_str().unwrap().contains("Connected"), "{settings}");

    // A plain question now answers through the linked local model.
    let id = server.say(json!({ "text": "hello" })).await;
    let turn = server.finished(&id).await;
    assert_eq!(turn["status"], "completed", "{turn}");
    assert_eq!(turn["answer"], "Hello from Ollama.", "{turn}");
}

#[tokio::test]
async fn a_blender_plan_is_asked_written_run_and_opened() {
    // A fake brain (a raw-TCP Ollama lookalike) whose answer is a
    // Blender plan with a Python script, and a fake `blender`
    // executable that leaves .blend/.png files next to the script,
    // like the real one.
    const PLAN: &str = "1. Open Blender\n2. Build a cube and save it\n```python\nimport bpy\nbpy.ops.mesh.primitive_cube_add()\n```";
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else { break };
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = vec![0u8; 16384];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).to_string();
                let body = if request.contains("/v1/models") {
                    json!({ "object": "list", "data": [{ "id": "qwen2.5:3b-instruct-q4_K_M" }] }).to_string()
                } else {
                    json!({ "choices": [{ "message": { "role": "assistant", "content": PLAN } }] }).to_string()
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("calls.log");
    let fake = dir.path().join("blender");
    std::fs::write(
        &fake,
        "#!/bin/sh\necho \"CALL $*\" >> \"$TEACHFLOW_FAKE_LOG\"\nprev=''; d=''\nfor a in \"$@\"; do if [ \"$prev\" = '--python' ]; then d=$(dirname \"$a\"); fi; prev=\"$a\"; done\ncase \" $* \" in *' --background '*) touch \"$d/chair.blend\" \"$d/chair.png\"; echo built; exit 0;; *) echo gui; exit 0;; esac\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::env::set_var("TEACHFLOW_BLENDER", &fake);
    std::env::set_var("TEACHFLOW_FAKE_LOG", &log);

    let server = Server::start(dir.path(), BrainSettings::default()).await;
    let base = format!("http://127.0.0.1:{port}/v1");
    let connected = server
        .post("/api/model/connect", json!({ "base_url": base, "model": "qwen2.5:3b-instruct" }))
        .await;
    assert_eq!(connected.status(), StatusCode::OK);

    let asked = server
        .post("/api/plan", json!({ "goal": "make a chair in Blender" }))
        .await;
    assert_eq!(asked.status(), StatusCode::OK);
    let plan: Value = asked.json().await.unwrap();
    assert_eq!(plan["app"], "blender", "{plan}");
    assert!(
        plan["script"].as_str().unwrap().contains("import bpy"),
        "{plan}"
    );

    let ran = server
        .post(
            "/api/plan/run",
            json!({ "goal": plan["goal"], "text": plan["text"], "script": plan["script"] }),
        )
        .await;
    assert_eq!(ran.status(), StatusCode::OK);
    let done: Value = ran.json().await.unwrap();
    assert_eq!(done["ok"], true, "{done}");
    let blend = done["blend"].as_str().unwrap();
    assert!(std::path::Path::new(blend).is_file(), "{done}");
    let png = done["png"].as_str().unwrap();
    assert!(std::path::Path::new(png).is_file(), "{done}");

    // The GUI was opened too: a detached second call, no --background.
    for _ in 0..60 {
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        if text
            .lines()
            .any(|l| l.contains("--python") && !l.contains("--background"))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(text.contains("--background --python"), "{text}");
    assert!(
        text.lines()
            .any(|l| l.contains("--python") && !l.contains("--background")),
        "{text}"
    );

    // Without Blender installed, the run says how to get it.
    std::env::set_var("TEACHFLOW_BLENDER", "/nonexistent/blender");
    let missing = server
        .post(
            "/api/plan/run",
            json!({ "goal": plan["goal"], "text": plan["text"], "script": plan["script"] }),
        )
        .await;
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
    let body: Value = missing.json().await.unwrap();
    assert_eq!(body["code"], "no_blender", "{body}");
    assert!(body["error"].as_str().unwrap().contains("install"), "{body}");
    std::env::remove_var("TEACHFLOW_BLENDER");
    std::env::remove_var("TEACHFLOW_FAKE_LOG");
}

/// A raw-TCP fake OpenAI-compatible server: lists one model, captures
/// every request, and answers chat completions through `answer`,
/// which sees the request. Returns its base URL (`…/v1`).
async fn fake_openai(
    seen: Arc<Mutex<Vec<String>>>,
    answer: impl Fn(&str) -> String + Send + Sync + 'static,
) -> String {
    let answer = Arc::new(answer);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else { break };
            let seen = seen.clone();
            let answer = answer.clone();
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = vec![0u8; 65536];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).to_string();
                seen.lock().unwrap().push(request.clone());
                let body = if request.contains("/v1/models") {
                    json!({ "object": "list", "data": [{ "id": "qwen2.5:3b-instruct-q4_K_M" }] })
                        .to_string()
                } else {
                    json!({ "choices": [{ "message": { "role": "assistant", "content": answer(&request) } }] })
                        .to_string()
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    format!("http://127.0.0.1:{port}/v1")
}

#[tokio::test]
async fn an_attached_text_file_is_quoted_in_the_plan_question() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let base = fake_openai(seen.clone(), |_| "1. follow the file".to_string()).await;
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), BrainSettings::default()).await;
    let connected = server
        .post(
            "/api/model/connect",
            json!({ "base_url": base, "model": "qwen2.5:3b-instruct" }),
        )
        .await;
    assert_eq!(connected.status(), StatusCode::OK);

    // base64 of "hello world\n", attached like the dashboard sends it.
    let attached = server
        .post("/api/attach", json!({ "name": "notes.txt", "data": "aGVsbG8gd29ybGQK" }))
        .await;
    assert_eq!(attached.status(), StatusCode::OK);
    let saved: Value = attached.json().await.unwrap();
    assert_eq!(saved["kind"], "file", "{saved}");
    let path = saved["path"].as_str().unwrap().to_string();
    assert!(std::path::Path::new(&path).is_file(), "{saved}");
    assert!(path.contains("attachments"), "{saved}");

    let asked = server
        .post(
            "/api/plan",
            json!({ "goal": "build the thing from my notes", "attachment": path }),
        )
        .await;
    assert_eq!(asked.status(), StatusCode::OK);
    let joined = seen.lock().unwrap().join("\n");
    assert!(joined.contains("hello world"), "{joined}");
    assert!(joined.contains("attached the file"), "{joined}");

    // A path Teachflow did not save itself is refused, not quoted.
    let refused = server
        .post("/api/plan", json!({ "goal": "build it", "attachment": "/etc/passwd" }))
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let body: Value = refused.json().await.unwrap();
    assert_eq!(body["code"], "attachment", "{body}");
}

#[tokio::test]
async fn an_attached_picture_is_sent_to_a_vision_model() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let base = fake_openai(seen.clone(), |req| {
        if req.contains("image_url") {
            "1. open Blender\n2. make the cube from the picture\n```python\nimport bpy\nbpy.ops.mesh.primitive_cube_add()\n```".to_string()
        } else {
            "1. plain steps without seeing anything".to_string()
        }
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), BrainSettings::default()).await;
    let connected = server
        .post(
            "/api/model/connect",
            json!({ "base_url": base, "model": "qwen2.5:3b-instruct" }),
        )
        .await;
    assert_eq!(connected.status(), StatusCode::OK);

    // The 8-byte PNG signature, base64 — enough for the picture check.
    let attached = server
        .post("/api/attach", json!({ "name": "chair.png", "data": "iVBORw0KGgo=" }))
        .await;
    assert_eq!(attached.status(), StatusCode::OK);
    let saved: Value = attached.json().await.unwrap();
    assert_eq!(saved["kind"], "image", "{saved}");

    let asked = server
        .post(
            "/api/plan",
            json!({ "goal": "make this in Blender", "attachment": saved["path"].as_str().unwrap() }),
        )
        .await;
    assert_eq!(asked.status(), StatusCode::OK);
    let plan: Value = asked.json().await.unwrap();
    assert_eq!(plan["app"], "blender", "{plan}");
    let joined = seen.lock().unwrap().join("\n");
    assert!(joined.contains("data:image/png;base64,"), "{joined}");
    assert!(joined.contains("image_url"), "{joined}");
}

#[tokio::test]
async fn plan_effort_is_recorded_and_unknown_tiers_are_refused() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let base = fake_openai(seen.clone(), |_| "1. build the chair".to_string()).await;
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), BrainSettings::default()).await;
    let connected = server
        .post(
            "/api/model/connect",
            json!({ "base_url": base, "model": "qwen2.5:3b-instruct" }),
        )
        .await;
    assert_eq!(connected.status(), StatusCode::OK);

    let asked = server
        .post(
            "/api/plan",
            json!({ "goal": "make a chair in Blender", "effort": "high" }),
        )
        .await;
    assert_eq!(asked.status(), StatusCode::OK);
    let plan: Value = asked.json().await.unwrap();
    assert_eq!(plan["effort"], "high", "{plan}");
    assert!(
        plan["criteria"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c.as_str().unwrap().contains(".blend")),
        "{plan}"
    );
    let trace = plan["trace"].as_array().unwrap();
    assert_eq!(trace.len(), 100, "{plan}");
    assert!(
        trace.iter().all(|s| s["status"] != "pending"),
        "{plan}"
    );

    let bad = server
        .post(
            "/api/plan",
            json!({ "goal": "make a chair", "effort": "turbo" }),
        )
        .await;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    let body: Value = bad.json().await.unwrap();
    assert!(body["error"].as_str().unwrap().contains("effort"), "{body}");
}

#[tokio::test]
async fn a_message_with_an_attached_text_file_quotes_it_to_the_brain() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let base = fake_openai(seen.clone(), |req| {
        if req.contains("hello world") {
            "I can see your file: it says hello world.".to_string()
        } else {
            "nothing attached".to_string()
        }
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), BrainSettings::default()).await;
    let connected = server
        .post(
            "/api/model/connect",
            json!({ "base_url": base, "model": "qwen2.5:3b-instruct" }),
        )
        .await;
    assert_eq!(connected.status(), StatusCode::OK);

    let attached = server
        .post("/api/attach", json!({ "name": "notes.txt", "data": "aGVsbG8gd29ybGQK" }))
        .await;
    assert_eq!(attached.status(), StatusCode::OK);
    let saved: Value = attached.json().await.unwrap();

    let id = server
        .say(json!({ "text": "what does my file say?", "attachment": saved["path"].as_str().unwrap() }))
        .await;
    let turn = server.finished(&id).await;
    assert_eq!(turn["status"], "completed", "{turn}");
    assert_eq!(turn["answer"], "I can see your file: it says hello world.", "{turn}");
    let joined = seen.lock().unwrap().join("\n");
    assert!(joined.contains("attached a file"), "{joined}");
}

#[tokio::test]
async fn the_browser_panel_is_empty_until_a_chat_is_open() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), BrainSettings::default()).await;
    assert_eq!(server.signed_get("/api/browser/picture?after=0").await.status(), StatusCode::GONE);
    let click = json!({ "events": [{ "type": "down", "x": 0.5, "y": 0.5, "button": "left" }] });
    assert_eq!(server.post("/api/browser/input", click).await.status(), StatusCode::GONE);
    let wrong = json!({ "events": [{ "type": "explode" }] });
    assert_eq!(server.post("/api/browser/input", wrong).await.status(), StatusCode::BAD_REQUEST);
}

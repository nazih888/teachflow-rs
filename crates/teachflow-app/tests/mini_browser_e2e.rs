//! The dashboard with a real Chrome, the way a new user meets it: pick a chat,
//! sign in to it inside the panel, and let it work on a project from then on.
//!
//! The chat signs in through a popup window with a list and a text field, which
//! is what most sign-in pages are made of.
//!
//! Without Chrome the test is skipped, unless TEACHFLOW_REQUIRE_CHROME is set.

use axum::extract::State;
use axum::response::Html;
use axum::routing::{get, post};
use axum::Router;
use regex::Regex;
use reqwest::{Client, StatusCode};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use teachflow_app::engine::EngineOptions;
use teachflow_app::server::{router, AppState, ServerDefaults};
use teachflow_app::setup::{BrainProviderKind, BrainSettings, BrowserSettings};
use teachflow_computer::{resolve_chrome, BrowserConfig};

const CHAT_PAGE: &str = r#"<!doctype html><meta charset="utf-8"><title>Test Chat</title>
<button id="login" style="position:fixed;left:0;top:0;width:100%;height:50%">Log in</button>
<div id="app" style="display:none">
  <div id="log"></div>
  <textarea id="box"></textarea>
  <button id="send" aria-label="Send message">send</button>
</div>
<script>
  const $ = (id) => document.getElementById(id);
  function show() {
    const signedIn = document.cookie.includes('signed_in=1');
    $('login').style.display = signedIn ? 'none' : 'block';
    $('app').style.display = signedIn ? 'block' : 'none';
  }
  $('login').onclick = () => window.open('/signin', 'signin', 'width=500,height=600');
  setInterval(show, 200);
  $('send').onclick = async () => {
    const text = $('box').value;
    if (!text.trim()) return;
    $('box').value = '';
    const reply = await (await fetch('/reply', { method: 'POST', body: text })).text();
    const answer = document.createElement('div');
    answer.className = 'markdown';
    const code = document.createElement('code');
    code.textContent = reply;
    const pre = document.createElement('pre');
    pre.append(code);
    answer.append(pre);
    $('log').append(answer);
  };
  show();
</script>"#;

const SIGN_IN_PAGE: &str = r#"<!doctype html><meta charset="utf-8"><title>Sign in</title>
<style>* { position: fixed; left: 0; width: 100% }</style>
<select id="city" style="top:0;height:20%"><option>Where from?</option><option>Casablanca</option></select>
<input id="name" style="top:25%;height:20%">
<button style="top:50%;height:40%" onclick="enter()">Log in</button>
<script>
  let chosen = '';
  document.getElementById('city').addEventListener('change', (e) => { chosen = e.target.value; });
  function enter() {
    if (chosen !== 'Casablanca' || document.getElementById('name').value !== 'me سلام') return;
    document.cookie = 'signed_in=1; path=/; max-age=86400';
    window.close();
  }
</script>"#;

#[derive(Clone, Default)]
struct Chat {
    messages: Arc<Mutex<Vec<String>>>,
    step: Arc<Mutex<u32>>,
}

fn find(pattern: &str, text: &str) -> Vec<String> {
    Regex::new(pattern)
        .unwrap()
        .captures_iter(text)
        .map(|c| c[1].to_string())
        .collect()
}

fn answer(chat: &Chat, message: &str) -> String {
    let turn = find(r"\[Teachflow message (t-[0-9a-z]+)\]", message)
        .first()
        .cloned()
        .unwrap_or_default();
    // Plain conversational turns (no schema prompt) are answered in
    // plain text, like a real chat would.
    if !message.contains("Intent Understanding")
        && !message.contains("## CURRENT OBJECTIVE")
        && message.contains("what did you change?")
    {
        return "The greeting in **greeting.txt**.".to_string();
    }
    if message.contains("Intent Understanding") {
        if message.contains("what did you change?") {
            return json!({ "turn": turn, "reply": "The greeting in **greeting.txt**." }).to_string();
        }
        return json!({
            "turn": turn,
            "task_spec": {
                "objective": "Greet in Arabic",
                "explicit_requirements": [{ "description": "greeting.txt greets in Arabic" }]
            },
            "initial_plan": [{ "title": "Change the greeting" }]
        })
        .to_string();
    }
    let mut step = chat.step.lock().unwrap();
    *step += 1;
    let act = |action: Value, purpose: &str| json!({ "turn": turn, "action": action, "purpose": purpose }).to_string();
    match *step {
        1 => act(json!({ "tool": "read_file", "path": "greeting.txt" }), "See the greeting"),
        2 => act(
            json!({ "tool": "edit_file", "path": "greeting.txt", "old_text": "Hello", "new_text": "سلام" }),
            "Change it",
        ),
        3 => act(json!({ "tool": "read_file", "path": "greeting.txt" }), "Check the file"),
        _ => json!({
            "turn": turn,
            "requirement_updates": find(r"- ([\w-]+) \[OPEN\]", message)
                .iter()
                .map(|id| json!({ "id": id, "satisfied": true, "evidence": "The file says «سلام world»." }))
                .collect::<Vec<Value>>(),
            "action": { "tool": "finish", "message": "greeting.txt now says سلام." },
            "purpose": "Report"
        })
        .to_string(),
    }
}

struct Dashboard {
    base: String,
    state: Arc<AppState>,
    client: Client,
}

impl Dashboard {
    async fn start(home: &Path) -> Self {
        let state = AppState::new(
            home.to_path_buf(),
            ServerDefaults {
                brain: BrainSettings {
                    kind: BrainProviderKind::Chat,
                    chat_timeout_secs: 60,
                    ..Default::default()
                },
                browser: BrowserSettings::default(),
                options: EngineOptions::default(),
                mock: false,
                brain_chosen: false,
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = router(state.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self { base, state, client: Client::new() }
    }

    async fn get(&self, path: &str) -> reqwest::Response {
        self.client
            .get(format!("{}{path}", self.base))
            .header("x-teachflow-token", self.state.token())
            .send()
            .await
            .unwrap()
    }

    async fn read(&self, path: &str) -> Value {
        self.get(path).await.json().await.unwrap()
    }

    async fn post(&self, path: &str, body: Value) -> Value {
        let response = self
            .client
            .post(format!("{}{path}", self.base))
            .header("x-teachflow-token", self.state.token())
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let answer: Value = response.json().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        answer
    }

    async fn until(&self, what: &str, path: &str, ready: impl Fn(&Value) -> bool) -> Value {
        let start = Instant::now();
        loop {
            let value = self.read(path).await;
            if ready(&value) {
                return value;
            }
            assert!(start.elapsed() < Duration::from_secs(60), "no {what}: {value:#}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn chat_status(&self, wanted: &str) -> Value {
        let state = self
            .until(&format!("chat that is {wanted}"), "/api/state", |s| {
                s["browser"]["chats"][0]["status"] == wanted
            })
            .await;
        state["browser"].clone()
    }

    /// A picture that is newer than `after`.
    async fn picture(&self, after: u64) -> u64 {
        for _ in 0..5 {
            let response = self.get(&format!("/api/browser/picture?after={after}")).await;
            if response.status() == StatusCode::NO_CONTENT {
                continue;
            }
            assert_eq!(response.status(), StatusCode::OK);
            let number = response.headers()["x-picture"].to_str().unwrap().parse().unwrap();
            let jpeg = response.bytes().await.unwrap();
            assert!(jpeg.len() > 500 && jpeg.starts_with(&[0xff, 0xd8]));
            return number;
        }
        panic!("no picture of the page");
    }

    async fn click(&self, x: f64, y: f64) -> Value {
        self.post(
            "/api/browser/input",
            json!({ "events": [
                { "type": "move", "x": x, "y": y },
                { "type": "down", "x": x, "y": y, "button": "left" },
                { "type": "up", "x": x, "y": y, "button": "left" }
            ] }),
        )
        .await
    }

    async fn finished(&self, session: &str) -> Value {
        let session = self
            .until("end of the task", &format!("/api/sessions/{session}"), |s| s["live"].is_null())
            .await;
        session["turns"].as_array().unwrap().last().unwrap().clone()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sign_in_inside_the_app_then_the_chat_works_in_the_background() {
    std::env::set_var("TEACHFLOW_NO_AUTO_MODEL", "1");
    let home = tempfile::tempdir().unwrap();
    if let Err(e) = resolve_chrome(&BrowserConfig::for_workspace(home.path(), true)) {
        assert!(std::env::var_os("TEACHFLOW_REQUIRE_CHROME").is_none(), "{e}");
        eprintln!("skipped: {e}");
        return;
    }
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("greeting.txt"), "Hello world\n").unwrap();
    let chat = Chat::default();
    let site = Router::new()
        .route("/", get(|| async { Html(CHAT_PAGE) }))
        .route("/signin", get(|| async { Html(SIGN_IN_PAGE) }))
        .route(
            "/reply",
            post(|State(chat): State<Chat>, body: String| async move {
                chat.messages.lock().unwrap().push(body.clone());
                answer(&chat, &body)
            }),
        )
        .with_state(chat.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let chat_url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, site).await;
    });

    // Pick the chat. It needs a sign-in, and the panel shows its page.
    let app = Dashboard::start(home.path()).await;
    app.post("/api/model", json!({ "kind": "chat", "url": chat_url })).await;
    let browser = app.chat_status("sign_in").await;
    if std::env::var_os("TEACHFLOW_REQUIRE_XVFB").is_some() {
        assert_eq!(browser["windowless"], false, "Chrome should use the hidden display");
    }
    let chat_id = browser["chats"][0]["id"].as_str().unwrap().to_string();
    let page = app
        .post("/api/browser/view", json!({ "chat": chat_id, "width": 640, "height": 700 }))
        .await;
    let chat_tab = page["tab_id"].as_str().unwrap().to_string();
    let seen = app.picture(0).await;

    // Sign in: the button opens a window, and the panel follows it.
    app.click(0.5, 0.25).await;
    app.until("sign-in window", "/api/browser/page", |p| p["popup"] == true && p["title"] == "Sign in")
        .await;
    app.picture(seen).await;
    let list = app.click(0.5, 0.1).await["list"].clone();
    assert_eq!(list["options"][1]["label"], "Casablanca", "{list}");
    let key = |down: bool, key: &str, code: u32| {
        json!({ "type": "key", "down": down, "key": key, "code": format!("Key{}", key.to_uppercase()), "key_code": code, "text": key })
    };
    app.post("/api/browser/input", json!({ "events": [{ "type": "pick", "index": 1 }] })).await;
    app.click(0.5, 0.35).await;
    app.post(
        "/api/browser/input",
        json!({ "events": [
            key(true, "m", 77), key(false, "m", 77), key(true, "e", 69), key(false, "e", 69),
            { "type": "text", "text": " سلام" }
        ] }),
    )
    .await;
    app.click(0.5, 0.7).await;
    app.chat_status("ready").await;
    app.until("the chat again", "/api/browser/page", |p| p["popup"] == false && p["tab_id"] == chat_tab.as_str())
        .await;

    // Nobody looks at the browser any more; the chat works anyway.
    app.post("/api/browser/hide", json!({})).await;
    let folder = project.path().display().to_string();
    let sent = app
        .post("/api/messages", json!({ "text": "Greet in Arabic", "folder": folder }))
        .await;
    let session = sent["session_id"].as_str().unwrap().to_string();
    let turn = app.finished(&session).await;
    assert_eq!(turn["status"], "completed", "{turn:#}");
    assert_eq!(turn["answer"], "greeting.txt now says سلام.");
    assert_eq!(turn["completion"]["status"], "verified_complete");
    assert_eq!(std::fs::read_to_string(project.path().join("greeting.txt")).unwrap(), "سلام world\n");
    let changes = app.read(&format!("/api/sessions/{session}/changes")).await["changes"].clone();
    assert_eq!(changes.as_array().unwrap().len(), 1);
    assert_eq!(changes[0]["path"], "greeting.txt");
    assert_eq!((&changes[0]["diff"]["added"], &changes[0]["diff"]["removed"]), (&json!(1), &json!(1)));

    // The browser is still there, and the next message continues.
    app.chat_status("ready").await;
    app.post("/api/messages", json!({ "text": "what did you change?", "session_id": session })).await;
    let turn = app.finished(&session).await;
    assert_eq!(turn["answer"], "The greeting in **greeting.txt**.");
    assert_eq!(turn["completion"]["status"], "answered");
    {
        let messages = chat.messages.lock().unwrap();
        let last = messages.last().unwrap();
        assert!(last.contains("EARLIER IN THIS SESSION") && last.contains("edited greeting.txt"), "{last}");
        assert_eq!(messages.len(), 6, "analysis, four turns and one plain answer");
    }

    // After a restart the last chat opens by itself and is still signed in.
    app.state.desk.shutdown().await;
    let app = Dashboard::start(home.path()).await;
    app.state.desk.warm_up();
    app.chat_status("ready").await;
    assert_eq!(app.read("/api/state").await["sessions"][0]["title"], "Greet in Arabic");
    app.state.desk.shutdown().await;
}

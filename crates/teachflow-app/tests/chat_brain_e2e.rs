//! A whole task with a web chat as the brain, in a real Chrome.
//!
//! The chat is a small local site that behaves like the real ones: a sign-in
//! page, a rich-text message box, a pause before it writes, a stop button while
//! it does, and an answer that arrives in pieces with small talk around it. The test plays the user who signs in.
//!
//! Without Chrome the test is skipped, unless TEACHFLOW_REQUIRE_CHROME is set.

use axum::extract::State;
use axum::response::Html;
use axum::routing::{get, post};
use axum::Router;
use regex::Regex;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use teachflow_app::chat_brain::{brain_markers_for_url, ChatBrain};
use teachflow_app::engine::{Engine, EngineOptions, EnginePhase, EngineSnapshot};
use teachflow_computer::{
    resolve_chrome, BrowserAdapter, BrowserConfig, ComputerController, FileAdapter,
};
use teachflow_core::completion::CompletionStatus;
use teachflow_core::provider::{BrainProvider, BrainReadiness};
use teachflow_core::types::ComputerAction;

const CHAT_PAGE: &str = r#"<!doctype html><meta charset="utf-8"><title>Test Chat</title>
<div id="gate"><h1>Welcome</h1><button id="login">Log in</button></div>
<div id="app" style="display:none">
  <div id="log"></div>
  <div id="box" contenteditable="true" style="min-height:40px;border:1px solid #888"></div>
  <button id="send" aria-label="Send message">send</button>
  <button id="stop" aria-label="Stop generating" style="display:none">stop</button>
</div>
<script>
  const $ = (id) => document.getElementById(id);
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  function show() {
    const signedIn = document.cookie.includes('signed_in=1');
    $('gate').style.display = signedIn ? 'none' : 'block';
    $('app').style.display = signedIn ? 'block' : 'none';
  }
  $('login').onclick = () => { document.cookie = 'signed_in=1; path=/; max-age=86400'; show(); };
  $('send').onclick = async () => {
    const text = $('box').innerText;
    if (!text.trim()) return;
    $('box').textContent = '';
    // Real chats style both sides alike; the brain must not read this back.
    const mine = document.createElement('div');
    mine.className = 'markdown';
    mine.textContent = text;
    $('log').append(mine);
    // At first the chat only thinks: the message is there, and nothing shows
    // that an answer is coming.
    if (document.querySelectorAll('.markdown').length < 2) await sleep(6500);
    $('stop').style.display = 'inline';
    const reply = await (await fetch('/reply', { method: 'POST', body: text })).text();
    const answer = document.createElement('div');
    answer.className = 'markdown';
    $('log').append(answer);
    let target = answer;
    if (reply.trim().startsWith('{')) {
      answer.append('Here is the {JSON} you asked for:');
      const pre = document.createElement('pre');
      const label = document.createElement('span');
      label.textContent = 'json';
      target = document.createElement('code');
      pre.append(label, target);
      answer.append(pre);
    }
    target.textContent = reply.slice(0, reply.length / 2);
    await sleep(900);
    target.textContent = reply;
    $('stop').style.display = 'none';
  };
  show();
</script>"#;

#[derive(Clone)]
struct Chat {
    shop: String,
    messages: Arc<Mutex<Vec<String>>>,
    /// The last message with the task state; a repair request has none.
    state: Arc<Mutex<String>>,
    step: Arc<Mutex<u32>>,
}

fn ids(pattern: &str, text: &str) -> Vec<String> {
    Regex::new(pattern)
        .unwrap()
        .captures_iter(text)
        .map(|c| c[1].to_string())
        .collect()
}

/// What a sensible model would answer at each point of the task.
fn answer(chat: &Chat, message: &str) -> String {
    let turn = ids(r"\[Teachflow message (t-[0-9a-z]+)\]", message)
        .first()
        .cloned()
        .expect("every message is numbered");
    if message.contains("Intent Understanding") {
        return json!({
            "turn": turn,
            "task_spec": {
                "objective": "Report the price of Monitor A",
                "explicit_requirements": [{ "description": "Report the price of Monitor A" }],
                "deliverables": [{ "description": "The price", "kind": "answer" }]
            },
            "initial_plan": [{ "title": "Open the shop" }, { "title": "Read the price" }],
            "needs_clarification": false
        })
        .to_string();
    }
    if message.contains("## CURRENT OBJECTIVE") {
        *chat.state.lock().unwrap() = message.to_string();
    }
    let state = chat.state.lock().unwrap().clone();
    let tab = ids(r"tab: ([0-9A-Fa-f]{8,})", &state).pop().unwrap_or_default();
    let mut step = chat.step.lock().unwrap();
    *step += 1;
    match *step {
        1 => json!({
            "turn": turn,
            "state_assessment": "Nothing is open. A \"quoted\" word and a back\\slash must survive.",
            "action": { "tool": "open_tab", "url": chat.shop },
            "purpose": "Open the shop"
        })
        .to_string(),
        2 => "Sure! I will now click on the Details link for you.".to_string(),
        3 => json!({
            "turn": turn,
            "action": { "tool": "click", "tab_id": tab, "ref": ids(r#"\[(e\d+)\] link "Details""#, &state)[0] },
            "purpose": "Open the details"
        })
        .to_string(),
        _ => {
            let evidence = "The page shows «Monitor A costs $249».";
            json!({
                "turn": turn,
                "requirement_updates": ids(r"- ([\w-]+) \[OPEN\]", &state)
                    .iter()
                    .map(|id| json!({ "id": id, "satisfied": true, "evidence": evidence }))
                    .collect::<Vec<Value>>(),
                "action": { "tool": "finish", "message": "Monitor A costs $249." },
                "purpose": "Report the price"
            })
            .to_string()
        }
    }
}

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    base
}

async fn start_browser(workspace: &Path) -> (Arc<BrowserAdapter>, FileAdapter) {
    let files = FileAdapter::new(workspace).unwrap();
    let cfg = BrowserConfig::for_workspace(files.workspace(), true);
    let browser = BrowserAdapter::start(cfg, files.clone())
        .await
        .expect("Chrome starts");
    (Arc::new(browser), files)
}

async fn wait_for(engine: &Engine, what: &str, ready: impl Fn(&EngineSnapshot) -> bool) -> EngineSnapshot {
    let start = Instant::now();
    loop {
        let snap = engine.snapshot();
        if ready(&snap) {
            return snap;
        }
        if snap.phase.is_terminal() || start.elapsed() > Duration::from_secs(90) {
            let timeline: Vec<String> = snap
                .timeline
                .iter()
                .map(|e| format!("[{}] {}: {}", e.kind, e.title, e.detail))
                .collect();
            panic!(
                "no {what}; phase {:?}, error {:?}\n{}",
                snap.phase,
                snap.error,
                timeline.join("\n")
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_signed_in_chat_runs_a_task_from_start_to_finish() {
    let dir = tempfile::tempdir().unwrap();
    if let Err(e) = resolve_chrome(&BrowserConfig::for_workspace(dir.path(), true)) {
        assert!(std::env::var_os("TEACHFLOW_REQUIRE_CHROME").is_none(), "{e}");
        eprintln!("skipped: {e}");
        return;
    }

    let details = serve(Router::new().route(
        "/",
        get(|| async { Html("<title>Details</title><h1>Details</h1><p>Monitor A costs $249</p>") }),
    ))
    .await;
    let shop_page = format!("<title>Shop</title><h1>Shop</h1><a href=\"{details}/\">Details</a>");
    let shop = serve(Router::new().route("/", get(move || async move { Html(shop_page) }))).await;
    let chat = Chat {
        shop: format!("{shop}/"),
        messages: Default::default(),
        state: Default::default(),
        step: Default::default(),
    };
    let chat_url = serve(
        Router::new()
            .route("/", get(|| async { Html(CHAT_PAGE) }))
            .route(
                "/reply",
                post(|State(chat): State<Chat>, body: String| async move {
                    chat.messages.lock().unwrap().push(body.clone());
                    answer(&chat, &body)
                }),
            )
            .with_state(chat.clone()),
    )
    .await
        + "/";

    let (browser, files) = start_browser(dir.path()).await;
    let brain = ChatBrain::open(browser.clone(), &chat_url, Duration::from_secs(60))
        .await
        .expect("the chat window opens")
        .with_user_present(true);
    let chat_tab = brain.tab_id().to_string();
    let options = EngineOptions {
        goal: format!("Report the price of Monitor A from {shop}/"),
        brain_tab_id: Some(chat_tab.clone()),
        brain_url_markers: brain_markers_for_url(&chat_url),
        max_cycles: 12,
        ..Default::default()
    };
    let computer = Arc::new(ComputerController::new(Some(browser.clone()), files.clone()));
    let engine = Arc::new(Engine::new(options, Arc::new(brain), computer, files));
    let run = tokio::spawn(engine.clone().run());

    // The user signs in; nobody presses anything in Teachflow.
    let snap = wait_for(&engine, "sign-in request", |s| s.pending_prompt.is_some()).await;
    assert_eq!(snap.pending_prompt.unwrap().reason, "brain:sign_in");
    assert!(chat.messages.lock().unwrap().is_empty());
    browser
        .evaluate(&chat_tab, "document.getElementById('login').click()")
        .await
        .unwrap();

    // The link leads to another site, which the user has to allow.
    let snap = wait_for(&engine, "approval for the new site", |s| s.pending_approval.is_some()).await;
    let pending = snap.pending_approval.unwrap();
    assert!(pending.reason.contains("new site"), "{}", pending.reason);
    assert!(matches!(&pending.action, ComputerAction::Navigate { url, .. } if url.starts_with(&details)));
    engine
        .resolve_approval(&pending.id, true, "", snap.turn_nonce.as_deref())
        .unwrap();

    let snap = wait_for(&engine, "end of the task", |s| s.phase == EnginePhase::Completed).await;
    assert_eq!(snap.final_message.as_deref(), Some("Monitor A costs $249."));
    assert_eq!(snap.completion.as_ref().unwrap().status, CompletionStatus::VerifiedComplete);
    let world = snap.world.clone().unwrap();
    assert_eq!(world.permissions.total_actions, 2, "one open_tab and one click");
    let tab = world.permissions.tab(&chat_tab).expect("the chat window is listed");
    assert!(tab.is_brain_tab && !tab.authorized);

    let messages = chat.messages.lock().unwrap().clone();
    assert_eq!(messages.len(), 5, "analysis, three turns and one repair");
    let with_rules = messages.iter().filter(|m| m.contains("DECISION SCHEMA")).count();
    assert_eq!(with_rules, 1, "the rules are sent once per conversation");
    assert!(messages[3].contains("could not be used"), "{}", messages[3]);

    let started = snap.timeline[0].at;
    for event in &snap.timeline {
        let at = (event.at - started).num_milliseconds();
        println!("TIMING {at:>6} ms  {}: {}", event.kind, event.title);
    }

    // The engine closes Chrome. The next start must still be signed in.
    run.await.unwrap();
    let (browser, _files) = start_browser(dir.path()).await;
    let brain = ChatBrain::open(browser.clone(), &chat_url, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(
        brain.readiness().await.unwrap(),
        BrainReadiness::Ready,
        "the sign-in was lost when Chrome closed"
    );
    browser.shutdown().await;
}

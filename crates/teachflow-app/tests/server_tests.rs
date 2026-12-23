//! The local server over real HTTP: who may talk to it, and what it gives away.

use reqwest::{Client, Response, StatusCode};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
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
            },
        );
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

    async fn start_task(&self, body: Value) -> Response {
        self.client
            .post(format!("{}/api/tasks", self.base))
            .header("x-teachflow-token", self.state.token())
            .json(&body)
            .send()
            .await
            .unwrap()
    }

    async fn finished(&self) -> Value {
        for _ in 0..200 {
            let state: Value = self.signed_get("/api/state").await.json().await.unwrap();
            let phase = state["engine"]["phase"].as_str().unwrap_or("").to_string();
            if ["completed", "failed", "stopped"].contains(&phase.as_str()) {
                return state["engine"].clone();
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
        base_url: own,
        api_key: Some("sk-saved".into()),
        ..Default::default()
    };
    let server = Server::start(dir.path(), brain).await;

    let started = server.start_task(json!({ "goal": "Find a monitor", "base_url": other })).await;
    assert_eq!(started.status(), StatusCode::OK);
    server.finished().await;
    let seen = other_seen.lock().unwrap().clone();
    assert!(!seen.is_empty() && seen.iter().all(|k| k.is_none()), "{seen:?}");

    let started = server.start_task(json!({ "goal": "Find a monitor" })).await;
    assert_eq!(started.status(), StatusCode::OK);
    server.finished().await;
    let seen = own_seen.lock().unwrap().clone();
    assert!(!seen.is_empty() && seen.iter().all(|k| k.as_deref() == Some("Bearer sk-saved")), "{seen:?}");
}

#[tokio::test]
async fn the_demo_runs_without_questions_and_does_not_claim_to_be_verified() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path(), BrainSettings::default()).await;
    let body = json!({ "goal": "Compare monitors under $300 and recommend the best one", "provider": "demo" });
    assert_eq!(server.start_task(body).await.status(), StatusCode::OK);
    let engine = server.finished().await;
    assert_eq!(engine["phase"], "completed", "{}", engine["error"]);
    assert_eq!(engine["completion"]["status"], "complete_on_claims");
}

//! Runtime assembly: wires a brain provider, a computer adapter (real Chrome
//! via raw CDP, or the deterministic in-memory mock) and the engine together.

use crate::brain::{ChatBrain, DemoBrain, HttpBrain};
use crate::engine::{Engine, EngineOptions};
use anyhow::{anyhow, Context};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use teachflow_computer::{
    BrowserAdapter, BrowserConfig, ComputerController, FileAdapter, MockComputer,
};
use teachflow_core::computer::AgentComputer;
use teachflow_core::provider::BrainProvider;

pub const DEFAULT_CHAT_URL: &str = "https://chatgpt.com/";
pub const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";
pub const DEFAULT_MODEL: &str = "gpt-4o-mini";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrainProviderKind {
    Http,
    Demo,
    Chat,
}

impl BrainProviderKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            BrainProviderKind::Http => "http",
            BrainProviderKind::Demo => "demo",
            BrainProviderKind::Chat => "chat",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_lowercase().as_str() {
            "http" | "openai" | "api" => Some(BrainProviderKind::Http),
            "demo" | "mock" | "scripted" => Some(BrainProviderKind::Demo),
            "chat" | "web" | "browser" => Some(BrainProviderKind::Chat),
            _ => None,
        }
    }
}

impl std::fmt::Display for BrainProviderKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrainSettings {
    pub kind: BrainProviderKind,
    pub base_url: String,
    /// Never serialized back to clients.
    #[serde(default, skip_serializing)]
    pub api_key: Option<String>,
    pub model: String,
    pub temperature: f32,
    pub max_tokens: u32,
    pub chat_url: String,
    pub chat_timeout_secs: u64,
}

impl Default for BrainSettings {
    fn default() -> Self {
        Self {
            kind: BrainProviderKind::Demo,
            base_url: DEFAULT_BASE_URL.to_string(),
            api_key: None,
            model: DEFAULT_MODEL.to_string(),
            temperature: 0.1,
            max_tokens: 2400,
            chat_url: DEFAULT_CHAT_URL.to_string(),
            chat_timeout_secs: 180,
        }
    }
}

impl BrainSettings {
    /// Client-safe description (never contains the API key).
    pub fn public_view(&self) -> Value {
        json!({
            "kind": self.kind.as_str(),
            "base_url": self.base_url,
            "model": self.model,
            "has_api_key": self.api_key.as_ref().map(|k| !k.trim().is_empty()).unwrap_or(false),
            "temperature": self.temperature,
            "max_tokens": self.max_tokens,
            "chat_url": self.chat_url,
            "chat_timeout_secs": self.chat_timeout_secs,
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct BrowserSettings {
    pub headless: bool,
    /// Attach to an already-running Chrome on this remote debugging port.
    pub attach_port: Option<u16>,
    pub chrome_path: Option<String>,
}

#[derive(Debug, Clone)]
pub struct RuntimeRequest {
    pub workspace: PathBuf,
    pub options: EngineOptions,
    pub brain: BrainSettings,
    pub browser: BrowserSettings,
    /// Force the in-memory mock computer (no Chrome).
    pub mock: bool,
}

pub struct Runtime {
    pub engine: Arc<Engine>,
    pub computer: Arc<dyn AgentComputer>,
    pub brain: Arc<dyn BrainProvider>,
    pub browser: Option<Arc<BrowserAdapter>>,
    pub workspace: PathBuf,
}

impl Runtime {
    /// Spawn the engine loop on the Tokio runtime and return the shared handle.
    pub fn spawn(self) -> Arc<Engine> {
        let engine = self.engine.clone();
        let runner = engine.clone();
        tokio::spawn(async move {
            runner.run().await;
        });
        engine
    }
}

fn build_http_brain(settings: &BrainSettings) -> anyhow::Result<Arc<dyn BrainProvider>> {
    let brain = HttpBrain::new(
        &settings.base_url,
        settings.api_key.clone(),
        settings.model.clone(),
        settings.temperature,
        settings.max_tokens,
    )
    .map_err(|e| anyhow!("{e}"))?;
    Ok(Arc::new(brain))
}

fn is_known_chat_url(url: &str) -> bool {
    let lower = url.to_lowercase();
    if !lower.starts_with("http") {
        return false;
    }
    [
        "chatgpt.com",
        "chat.openai.com",
        "gemini.google.com",
        "claude.ai",
        "chat.deepseek.com",
    ]
    .iter()
    .any(|host| lower.contains(host))
}

/// Build a ready-to-run [`Runtime`].
///
/// * `mock` or the `demo` provider → `MockComputer` + `DemoBrain` (offline).
/// * `http` → real Chrome + any OpenAI-compatible endpoint.
/// * `chat` → real Chrome + experimental web-chat brain (no API key).
pub async fn build_runtime(req: RuntimeRequest) -> anyhow::Result<Runtime> {
    let workspace = req.workspace.clone();
    std::fs::create_dir_all(&workspace)
        .with_context(|| format!("cannot create workspace {}", workspace.display()))?;
    let files = FileAdapter::new(&workspace)
        .map_err(|e| anyhow!("cannot initialise workspace files: {e}"))?;
    let mut options = req.options.clone();
    options.goal = options.goal.trim().to_string();

    let use_mock = req.mock || req.brain.kind == BrainProviderKind::Demo;
    if use_mock {
        let mock = MockComputer::new(&workspace)
            .map_err(|e| anyhow!("cannot initialise mock computer: {e}"))?;
        let computer: Arc<dyn AgentComputer> = Arc::new(mock);
        let brain: Arc<dyn BrainProvider> = match req.brain.kind {
            BrainProviderKind::Http => build_http_brain(&req.brain)?,
            _ => Arc::new(DemoBrain::new()),
        };
        let engine = Arc::new(Engine::new(
            options,
            brain.clone(),
            computer.clone(),
            files,
        ));
        return Ok(Runtime {
            engine,
            computer,
            brain,
            browser: None,
            workspace,
        });
    }

    let mut cfg = BrowserConfig::for_workspace(&workspace, req.browser.headless);
    cfg.remote_debugging_port = req.browser.attach_port;
    cfg.chrome_path = req.browser.chrome_path.clone();
    if req.browser.attach_port.is_some() {
        options.authorize_existing_tabs = true;
    }
    let browser = Arc::new(
        BrowserAdapter::start(cfg, files.clone())
            .await
            .map_err(|e| anyhow!("cannot start browser: {e}"))?,
    );

    let brain: Arc<dyn BrainProvider> = match req.brain.kind {
        BrainProviderKind::Http => build_http_brain(&req.brain)?,
        BrainProviderKind::Demo => Arc::new(DemoBrain::new()),
        BrainProviderKind::Chat => {
            let chat_url = if req.brain.chat_url.trim().is_empty() {
                DEFAULT_CHAT_URL
            } else {
                req.brain.chat_url.trim()
            };
            let tabs = browser
                .list_tabs()
                .await
                .map_err(|e| anyhow!("cannot list browser tabs: {e}"))?;
            let wanted_host = url::Url::parse(chat_url)
                .ok()
                .and_then(|u| u.host_str().map(|h| h.to_lowercase()));
            let existing = tabs.iter().find(|t| {
                let lower = t.url.to_lowercase();
                lower.starts_with("http")
                    && (wanted_host
                        .as_deref()
                        .map(|h| lower.contains(h))
                        .unwrap_or(false)
                        || is_known_chat_url(&lower))
            });
            let tab = match existing {
                Some(tab) => tab.clone(),
                None => browser
                    .open_tab(chat_url, Some("Teachflow Brain"))
                    .await
                    .map_err(|e| anyhow!("cannot open the chat page {chat_url}: {e}"))?,
            };
            browser.set_brain_tab(Some(tab.id.clone()));
            let host_marker = url::Url::parse(&tab.url)
                .ok()
                .and_then(|u| u.host_str().map(|h| h.to_lowercase()))
                .unwrap_or_default();
            let markers: Vec<String> = if host_marker.is_empty() {
                Vec::new()
            } else {
                vec![host_marker]
            };
            options.brain_tab_id = Some(tab.id.clone());
            options.brain_url_markers = markers;
            let brain = ChatBrain::new(
                browser.clone(),
                tab.id.clone(),
                &tab.url,
                Duration::from_secs(req.brain.chat_timeout_secs.max(30)),
            );
            Arc::new(brain)
        }
    };

    let controller = ComputerController::new(Some(browser.clone()), files.clone());
    let computer: Arc<dyn AgentComputer> = Arc::new(controller);
    let engine = Arc::new(Engine::new(
        options,
        brain.clone(),
        computer.clone(),
        files,
    ));
    Ok(Runtime {
        engine,
        computer,
        brain,
        browser: Some(browser),
        workspace,
    })
}

/// Resolve a Chrome path or report a helpful error.
pub fn check_chrome(chrome_path: Option<&str>) -> Result<String, String> {
    let cfg = BrowserConfig {
        chrome_path: chrome_path.map(str::to_string),
        ..BrowserConfig::for_workspace(std::path::Path::new("."), true)
    };
    teachflow_computer::resolve_chrome(&cfg).map_err(|e| e.to_string())
}

//! Runtime assembly: wires a brain provider, a computer adapter (real Chrome
//! via raw CDP, or the deterministic in-memory mock) and the engine together.

use crate::brain::{DemoBrain, HttpBrain};
use crate::chat_brain::{brain_markers_for_url, ChatBrain};
use crate::engine::{Engine, EngineOptions};
use crate::signin::SharedVault;
use anyhow::{anyhow, Context};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use teachflow_computer::{
    BrowserAdapter, BrowserConfig, ComputerController, FileAdapter, MockComputer, ScreenDesk,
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
    Embedded,
}

impl BrainProviderKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            BrainProviderKind::Http => "http",
            BrainProviderKind::Demo => "demo",
            BrainProviderKind::Chat => "chat",
            BrainProviderKind::Embedded => "embedded",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_lowercase().as_str() {
            "http" | "openai" | "api" => Some(BrainProviderKind::Http),
            "demo" | "mock" | "scripted" => Some(BrainProviderKind::Demo),
            "chat" | "web" | "browser" => Some(BrainProviderKind::Chat),
            "embedded" | "local" | "builtin" | "self" => Some(BrainProviderKind::Embedded),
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
    /// Advisor mode: a chat brain answers one best-plan question first
    /// (see `CompositeBrain`); this brain then executes its steps.
    #[serde(default)]
    pub advisor: bool,
    /// GGUF file for the built-in (embedded) brain. Empty for other kinds.
    #[serde(default)]
    pub model_path: String,
}

impl Default for BrainSettings {
    fn default() -> Self {
        Self {
            // A real chat by default. The scripted demo brain must
            // never be what a fresh install silently runs.
            kind: BrainProviderKind::Chat,
            base_url: DEFAULT_BASE_URL.to_string(),
            api_key: None,
            model: DEFAULT_MODEL.to_string(),
            temperature: 0.1,
            max_tokens: 2400,
            chat_url: DEFAULT_CHAT_URL.to_string(),
            chat_timeout_secs: 300,
            advisor: false,
            model_path: String::new(),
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
            "advisor": self.advisor,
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
    /// Knows which files the task changed.
    pub files: FileAdapter,
}

/// What a task gets from the dashboard, where the browser and the chat live
/// longer than one task.
#[derive(Default)]
pub struct Borrowed {
    pub browser: Option<Arc<BrowserAdapter>>,
    pub chat: Option<Arc<ChatBrain>>,
    /// Sites of all open chats, off-limits to the agent.
    pub chat_markers: Vec<String>,
    /// The folder with the signed-in browser profile.
    pub private_dir: Option<PathBuf>,
    /// The saved sign-ins the task may fill from.
    pub vault: Option<SharedVault>,
    /// Teachflow's own screen, shared with the dashboard.
    pub screen: Option<Arc<ScreenDesk>>,
}

/// Build a runtime around things that belong to somebody else. Ending the task
/// leaves them open.
pub fn build_borrowing_runtime(req: RuntimeRequest, borrowed: Borrowed) -> anyhow::Result<Runtime> {
    let files = FileAdapter::new(&req.workspace)
        .map_err(|e| anyhow!("cannot use the folder {}: {e}", req.workspace.display()))?;
    let mut options = req.options;
    let brain: Arc<dyn BrainProvider> = match (req.brain.kind, borrowed.chat) {
        (BrainProviderKind::Http, Some(chat)) if req.brain.advisor => {
            options.brain_tab_id = Some(chat.tab_id().to_string());
            let executor = build_http_brain(&req.brain)?;
            Arc::new(crate::brain::CompositeBrain::new(chat, executor))
        }
        (BrainProviderKind::Http, _) => build_http_brain(&req.brain)?,
        (BrainProviderKind::Chat, Some(chat)) => {
            options.brain_tab_id = Some(chat.tab_id().to_string());
            if req.brain.advisor {
                Arc::new(crate::brain::CompositeBrain::new(chat.clone(), chat))
            } else {
                chat
            }
        }
        (BrainProviderKind::Chat, None) => return Err(anyhow!("the chat is not open")),
        (BrainProviderKind::Embedded, _) => Arc::new(crate::brain::EmbeddedBrain::from_settings(&req.brain)?),
        (BrainProviderKind::Demo, _) => Arc::new(DemoBrain::new()),
    };
    options.brain_url_markers = borrowed.chat_markers;
    if let Some(browser) = &borrowed.browser {
        browser.use_files(files.clone());
    }
    let mut controller = ComputerController::new(borrowed.browser.clone(), files.clone()).borrow_browser();
    if let Some(dir) = borrowed.private_dir {
        controller = controller.hide_from_terminal(dir);
    }
    if let Some(screen) = &borrowed.screen {
        controller = controller.use_screen(screen.clone());
    }
    let computer: Arc<dyn AgentComputer> = Arc::new(controller);
    let mut engine = Engine::new(options, brain.clone(), computer.clone(), files.clone());
    if let Some(vault) = &borrowed.vault {
        engine.set_vault(vault.clone());
    }
    let engine = Arc::new(engine);
    Ok(Runtime {
        engine,
        computer,
        brain,
        browser: borrowed.browser,
        workspace: req.workspace,
        files,
    })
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

pub(crate) fn build_embedded_brain(
    settings: &BrainSettings,
) -> anyhow::Result<Arc<dyn BrainProvider>> {
    Ok(Arc::new(crate::brain::EmbeddedBrain::from_settings(settings)?))
}

pub(crate) fn build_http_brain(
    settings: &BrainSettings,
) -> anyhow::Result<Arc<dyn BrainProvider>> {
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

/// Build a ready-to-run [`Runtime`].
///
/// * `mock` or the `demo` provider → `MockComputer` + `DemoBrain` (offline).
/// * `http` → real Chrome + any OpenAI-compatible endpoint.
/// * `chat` → real Chrome + a signed-in web chat as the brain (no API key).
pub async fn build_runtime(req: RuntimeRequest, vault: Option<SharedVault>) -> anyhow::Result<Runtime> {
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
        // The same files, so that the changes made through it are known.
        let files = mock.files().clone();
        let computer: Arc<dyn AgentComputer> = Arc::new(mock);
        let brain: Arc<dyn BrainProvider> = match req.brain.kind {
            BrainProviderKind::Http => build_http_brain(&req.brain)?,
            _ => Arc::new(DemoBrain::new()),
        };
        if !matches!(req.brain.kind, BrainProviderKind::Http) {
            // The demo's shop does not exist; there is nothing to approve.
            options.trusted_origins.push(DemoBrain::SHOP_ORIGIN.to_string());
        }
        let mut engine = Engine::new(options, brain.clone(), computer.clone(), files.clone());
        if let Some(vault) = &vault {
            engine.set_vault(vault.clone());
        }
        let engine = Arc::new(engine);
        return Ok(Runtime {
            engine,
            computer,
            brain,
            browser: None,
            workspace,
            files,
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
        BrainProviderKind::Embedded => Arc::new(crate::brain::EmbeddedBrain::from_settings(&req.brain)?),
        BrainProviderKind::Demo => Arc::new(DemoBrain::new()),
        BrainProviderKind::Chat => {
            let chat_url = if req.brain.chat_url.trim().is_empty() {
                DEFAULT_CHAT_URL
            } else {
                req.brain.chat_url.trim()
            };
            let timeout = Duration::from_secs(req.brain.chat_timeout_secs.max(30));
            let brain = match ChatBrain::open(browser.clone(), chat_url, timeout).await {
                Ok(brain) => brain,
                Err(e) => {
                    browser.shutdown().await;
                    return Err(anyhow!("{e}"));
                }
            };
            options.brain_tab_id = Some(brain.tab_id().to_string());
            options.brain_url_markers = brain_markers_for_url(chat_url);
            let brain: Arc<dyn BrainProvider> = Arc::new(brain);
            if req.brain.advisor {
                Arc::new(crate::brain::CompositeBrain::new(brain.clone(), brain))
            } else {
                brain
            }
        }
    };

    let screen = Arc::new(ScreenDesk::new(
        workspace.join(teachflow_core::permissions::STATE_DIR),
        workspace.clone(),
    ));
    let controller = ComputerController::new(Some(browser.clone()), files.clone()).use_screen(screen);
    let computer: Arc<dyn AgentComputer> = Arc::new(controller);
    let mut engine = Engine::new(options, brain.clone(), computer.clone(), files.clone());
    if let Some(vault) = &vault {
        engine.set_vault(vault.clone());
    }
    let engine = Arc::new(engine);
    Ok(Runtime {
        engine,
        computer,
        brain,
        browser: Some(browser),
        workspace,
        files,
    })
}

/// Sign-ins that are gone when the run ends: the command line never saves a
/// login to disk unless the dashboard asks it to.
pub fn in_memory_vault() -> SharedVault {
    Arc::new(std::sync::Mutex::new(crate::vault::Vault::in_memory()))
}

/// Resolve a Chrome path or report a helpful error.
pub fn check_chrome(chrome_path: Option<&str>) -> Result<String, String> {
    let cfg = BrowserConfig {
        chrome_path: chrome_path.map(str::to_string),
        ..BrowserConfig::for_workspace(std::path::Path::new("."), true)
    };
    teachflow_computer::resolve_chrome(&cfg).map_err(|e| e.to_string())
}

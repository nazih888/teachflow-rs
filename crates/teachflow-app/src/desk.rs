//! What the dashboard works on: sessions, the picked model, and the one task
//! that can run at a time.

use crate::chat_brain::known_site;
use crate::engine::{Engine, EngineEvent, EnginePhase, LiveSettings, LiveSnapshot};
use teachflow_core::provider::BrainProvider;
use crate::hub::{chat_address, BrowserHub};
use crate::server::{ServerDefaults, ServerEvent};
use crate::sessions::{changes, HandSignIn, ModelChoice, Preferences, Session, SessionStore, Turn};
use crate::signin::SharedVault;
use crate::vault::{KeyPlace, NewSignIn, SignInView, Vault};
use crate::setup::{
    build_borrowing_runtime, build_runtime, BrainProviderKind, Runtime, RuntimeRequest,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use teachflow_computer::{screen::screen_support, FileAdapter, ScreenDesk};
use teachflow_core::desktop::site_name;
use teachflow_core::intervention::InterventionKind;
use teachflow_core::permissions::STATE_DIR;
use teachflow_core::types::{origin_of, ApprovalMode, Screen, WorkScope};
use tokio::sync::broadcast;

/// Why something cannot be done, in words for the user. `code` lets the
/// dashboard react, for example by opening the browser panel.
#[derive(Debug)]
pub struct Refusal {
    pub code: &'static str,
    pub message: String,
}

fn refuse<T>(code: &'static str, message: impl Into<String>) -> Result<T, Refusal> {
    Err(Refusal {
        code,
        message: message.into(),
    })
}

struct Settings {
    saved: Preferences,
    /// Kept in memory only, together with the address it belongs to.
    api_key: Option<(String, String)>,
}

struct Active {
    session_id: String,
    turn_id: String,
    engine: Option<Arc<Engine>>,
    files: Option<FileAdapter>,
    /// The user pressed stop before the engine existed.
    stop: bool,
}

struct Start {
    session_id: String,
    turn_id: String,
    prompt: String,
    workspace: PathBuf,
    model: ModelChoice,
    history: String,
    tabs: Vec<String>,
}

pub struct Desk {
    home: PathBuf,
    defaults: ServerDefaults,
    store: SessionStore,
    pub hub: Arc<BrowserHub>,
    events: broadcast::Sender<ServerEvent>,
    settings: Mutex<Settings>,
    active: Mutex<Option<Active>>,
    /// The saved sign-ins, lent to every task.
    vault: SharedVault,
    /// Teachflow's own screen, shared by every task.
    screen: Arc<ScreenDesk>,
    /// Permission choices shared with the running task, changeable live.
    live: Arc<LiveSettings>,
    /// What preparing the built-in model last reported (shown in the
    /// chooser and settings). Empty when it has nothing to say.
    local_status: Mutex<String>,
    local_hunting: std::sync::atomic::AtomicBool,
}

pub fn model_name(model: &ModelChoice) -> String {
    match model {
        ModelChoice::Chat { url } => known_site(url).map(|s| s.name.to_string()).unwrap_or_else(|| {
            url::Url::parse(url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_string))
                .unwrap_or_else(|| url.clone())
        }),
        ModelChoice::Http { model, .. } => model.clone(),
        ModelChoice::Demo => "Demo".into(),
        ModelChoice::Local => "This computer".into(),
    }
}

/// A demo choice saved by an older build — when the chooser offered the
/// offline demo and demo was the settings default — is dropped, unless
/// the user explicitly named `--provider demo` this time. The demo brain
/// only plays a canned script; a saved demo choice must never silently
/// become the app's brain again. Returns true when a choice was dropped.
fn migrate_saved_model(model: &mut Option<ModelChoice>, brain_chosen: bool) -> bool {
    if !brain_chosen && matches!(model, Some(ModelChoice::Demo)) {
        *model = None;
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_demo_choice_is_dropped_unless_explicitly_chosen() {
        let mut model = Some(ModelChoice::Demo);
        assert!(migrate_saved_model(&mut model, false));
        assert!(model.is_none());

        let mut model = Some(ModelChoice::Demo);
        assert!(!migrate_saved_model(&mut model, true));
        assert!(matches!(model, Some(ModelChoice::Demo)));
    }

    #[test]
    fn a_real_saved_choice_is_kept() {
        let mut model = Some(ModelChoice::Chat { url: "https://chatgpt.com/".into() });
        assert!(!migrate_saved_model(&mut model, false));
        assert!(model.is_some());
        let mut model = None;
        assert!(!migrate_saved_model(&mut model, false));
        assert!(model.is_none());
    }

    #[test]
    fn the_embedded_choice_is_named_for_this_computer() {
        assert_eq!(model_name(&ModelChoice::Local), "This computer");
    }

    #[test]
    fn the_default_brain_is_a_real_chat_not_the_demo() {
        assert!(matches!(
            crate::setup::BrainSettings::default().kind,
            crate::setup::BrainProviderKind::Chat
        ));
    }
}

impl Desk {
    pub fn new(home: PathBuf, defaults: ServerDefaults, events: broadcast::Sender<ServerEvent>) -> Arc<Self> {
        let mut saved = Preferences::load(&home);
        if migrate_saved_model(&mut saved.model, defaults.brain_chosen) {
            saved.save(&home);
        }
        if defaults.brain_chosen {
            // Named on the command line, so it goes before the last choice.
            let brain = &defaults.brain;
            saved.model = Some(match brain.kind {
                BrainProviderKind::Embedded => ModelChoice::Local,
                BrainProviderKind::Demo => ModelChoice::Demo,
                BrainProviderKind::Http => ModelChoice::Http {
                    base_url: brain.base_url.clone(),
                    model: brain.model.clone(),
                },
                BrainProviderKind::Chat => ModelChoice::Chat {
                    url: chat_address(&brain.chat_url).unwrap_or_else(|_| brain.chat_url.clone()),
                },
            });
        }
        let api_key = defaults
            .brain
            .api_key
            .clone()
            .map(|key| (origin_of(&defaults.brain.base_url), key));
        let hub = BrowserHub::new(
            home.clone(),
            defaults.browser.clone(),
            Duration::from_secs(defaults.brain.chat_timeout_secs.max(30)),
            events.clone(),
        );
        let vault: SharedVault = Arc::new(std::sync::Mutex::new(Vault::open(
            &home,
            saved.keyring.unwrap_or(true),
        )));
        let screen = Arc::new(ScreenDesk::new(home.join(STATE_DIR), home.clone()));
        let live = Arc::new(LiveSettings::new(LiveSnapshot {
            approval_mode: saved
                .approval_mode
                .clone()
                .unwrap_or(defaults.options.approval_mode),
            auto_approve_terminal: saved
                .auto_approve_terminal
                .unwrap_or(defaults.options.auto_approve_terminal),
            allow_sign_in: saved.allow_sign_in.unwrap_or(defaults.options.allow_sign_in),
            allow_sign_up: saved.allow_sign_up.unwrap_or(defaults.options.allow_sign_up),
            allow_browsing: defaults.options.allow_browsing,
        }));
        let desk = Arc::new(Self {
            store: SessionStore::open(&home),
            home,
            defaults,
            hub,
            events,
            settings: Mutex::new(Settings { saved, api_key }),
            active: Mutex::new(None),
            vault,
            live,
            screen,
            local_status: Mutex::new(String::new()),
            local_hunting: std::sync::atomic::AtomicBool::new(false),
        });
        // No brain chosen yet (fresh install, or a saved demo choice was
        // just migrated away): prepare Teachflow's own model on this
        // computer so the app can simply start working. Failure just
        // leaves the chooser, with the reason in the status line.
        if !desk.defaults.mock && desk.settings().saved.model.is_none() {
            desk.start_embedded_model();
        }
        desk
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    fn settings(&self) -> MutexGuard<'_, Settings> {
        self.settings.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn local_status(&self) -> String {
        self.local_status.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn set_local_status(&self, message: String) {
        *self.local_status.lock().unwrap_or_else(|p| p.into_inner()) = message;
        self.emit("settings", self.settings_view());
    }

    /// Download Teachflow's own model (once) and make it the brain. It
    /// runs inside Teachflow on this computer — no other program to
    /// install or start. Safe to call repeatedly; runs once at a time.
    /// Connect to a model server on this (or a nearby) computer: ask it
    /// which models it has, pick the requested one when present, and
    /// make it the brain. Verified against the running server before
    /// anything is saved, so a dead address never becomes the choice —
    /// and failures say exactly how to start the server.
    pub async fn connect_local_model(
        self: &Arc<Self>,
        base_url: String,
        model_hint: Option<String>,
    ) -> Result<Value, Refusal> {
        let base = base_url.trim().trim_end_matches('/').to_string();
        if base.is_empty() {
            return refuse("bad_address", "a local model needs an http(s) address");
        }
        let models = crate::embedded::probe_local_models(&base).await;
        if models.is_empty() {
            let hint = if base.contains("11434") {
                format!("No model server answered at {base}. Is Ollama running? Start it with: ollama serve — then pull the model once: ollama pull qwen2.5:3b-instruct")
            } else {
                format!("No model server answered at {base}. Is your local model server running (Ollama, LM Studio, llama.cpp)?")
            };
            self.set_local_status(hint.clone());
            return refuse("local_unreachable", hint);
        }
        let want = model_hint
            .as_deref()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or("qwen2.5:3b-instruct");
        let model = crate::embedded::pick_local_model(&models, want);
        self.set_local_status(format!("Connected: {model} at {base}."));
        self.choose_model(ModelChoice::Http { base_url: base, model }, None)?;
        Ok(self.settings_view())
    }

    pub fn start_embedded_model(self: &Arc<Self>) {
        use std::sync::atomic::Ordering;
        if self.local_hunting.swap(true, Ordering::SeqCst) {
            return;
        }
        if tokio::runtime::Handle::try_current().is_err() {
            self.local_hunting.store(false, Ordering::SeqCst);
            return;
        }
        self.set_local_status(
            "Preparing Teachflow's own model (runs on this computer)…".to_string(),
        );
        let desk = self.clone();
        tokio::spawn(async move {
            let mut report = |message: String| desk.set_local_status(message);
            match crate::embedded::ensure_model_downloaded(&desk.home, &mut report).await {
                Ok(path) => {
                    let file = path
                        .file_name()
                        .map(|f| f.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "model".to_string());
                    desk.set_local_status(format!(
                        "Teachflow's model is ready ({file}) — it runs on this computer and learns from every task."
                    ));
                    {
                        let mut settings = desk.settings();
                        settings.saved.model = Some(ModelChoice::Local);
                        settings.saved.save(&desk.home);
                    }
                    desk.emit("settings", desk.settings_view());
                    if let Some(engine) =
                        desk.active().as_ref().and_then(|a| a.engine.clone())
                    {
                        let mut brain = desk.defaults.brain.clone();
                        brain.kind = BrainProviderKind::Embedded;
                        brain.model_path = path.to_string_lossy().into_owned();
                        if let Ok(brain) = crate::setup::build_embedded_brain(&brain) {
                            engine.swap_brain(brain);
                        }
                    }
                }
                Err(e) => {
                    desk.set_local_status(format!(
                        "Teachflow's own model is not ready: {e}. Check the connection and disk space, then try again."
                    ));
                }
            }
            desk.local_hunting.store(false, Ordering::SeqCst);
        });
    }

    fn active(&self) -> MutexGuard<'_, Option<Active>> {
        self.active.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn emit(&self, kind: &str, data: Value) {
        let _ = self.events.send(ServerEvent {
            kind: kind.into(),
            data,
        });
    }

    /// Open the chat of the last time, so that it is ready for the first task.
    pub fn warm_up(self: &Arc<Self>) {
        let model = self.settings().saved.model.clone();
        if let (Some(ModelChoice::Chat { url }), false) = (model, self.defaults.mock) {
            self.open_chat(url);
        }
    }

    fn open_chat(self: &Arc<Self>, url: String) {
        let hub = self.hub.clone();
        let desk = self.clone();
        tokio::spawn(async move {
            match hub.open_chat(&url).await {
                Ok(brain) => {
                    // A task is running: its next question goes to this chat.
                    let engine = desk.active().as_ref().and_then(|a| a.engine.clone());
                    if let Some(engine) = engine {
                        let brain: Arc<dyn BrainProvider> = brain;
                        engine.swap_brain(brain);
                    }
                }
                Err(e) => tracing::warn!("cannot open the chat {url}: {e}"),
            }
        });
    }

    pub async fn shutdown(&self) {
        self.stop();
        for _ in 0..30 {
            if self.active().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        self.hub.shutdown().await;
    }

    // -- Settings -----------------------------------------------------------

    /// AI websites the user added beyond the known four.
    pub fn custom_sites(&self) -> Vec<Value> {
        self.settings()
            .saved
            .custom_sites
            .iter()
            .map(|url| {
                let name = url::Url::parse(url)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_string))
                    .unwrap_or_else(|| url.clone());
                json!({ "name": name, "url": url })
            })
            .collect()
    }

    pub fn settings_view(&self) -> Value {
        let settings = self.settings();
        let options = &self.defaults.options;
        let model = settings.saved.model.as_ref();
        let (vault_key, vault_problem) = {
            let vault = self.vault.lock().unwrap_or_else(|p| p.into_inner());
            let place = match vault.key_place() {
                KeyPlace::Keyring => "keyring",
                KeyPlace::File => "file",
                KeyPlace::Memory => "memory",
            };
            (place, vault.problem())
        };
        json!({
            "model": model.map(|m| {
                let mut view = json!(m);
                view["name"] = json!(model_name(m));
                if let ModelChoice::Http { base_url, .. } = m {
                    view["has_api_key"] = json!(settings.key_for(base_url).is_some());
                }
                view
            }),
            "approval_mode": settings.saved.approval_mode.unwrap_or(options.approval_mode),
            "auto_approve_terminal":
                settings.saved.auto_approve_terminal.unwrap_or(options.auto_approve_terminal),
            "work_scope": settings.saved.work_scope.clone().unwrap_or_else(|| {
                if options.work_scope == WorkScope::Computer { "computer" } else { "project" }.to_string()
            }),
            "allow_sign_in": settings.saved.allow_sign_in.unwrap_or(options.allow_sign_in),
            "allow_sign_up": settings.saved.allow_sign_up.unwrap_or(options.allow_sign_up),
            "keyring": settings.saved.keyring.unwrap_or(true),
            "hand_sign_ins": settings.saved.hand_sign_ins,
            "custom_sites": settings.saved.custom_sites,
            "theme": settings
                .saved
                .theme
                .clone()
                .unwrap_or_else(|| "midnight".to_string()),
            "advisor_first": settings.saved.advisor_first.unwrap_or(false),
            "local_status": self.local_status(),
            "skills": crate::skills::summary(&self.home),
            "vault_key": vault_key,
            "vault_problem": vault_problem,
            "screen": screen_support(),
        })
    }

    pub fn choose_model(self: &Arc<Self>, choice: ModelChoice, api_key: Option<String>) -> Result<(), Refusal> {
        let choice = match choice {
            ModelChoice::Chat { url } => {
                if self.defaults.mock {
                    return refuse("no_browser", "this Teachflow runs without a browser (--mock)");
                }
                let url = chat_address(&url).or_else(|e| refuse("bad_address", e))?;
                self.open_chat(url.clone());
                // A website Teachflow does not know joins the provider list,
                // so it stays one tap away.
                if known_site(&url).is_none() {
                    let mut settings = self.settings();
                    if !settings
                        .saved
                        .custom_sites
                        .iter()
                        .any(|u| origin_of(u) == origin_of(&url))
                    {
                        settings.saved.custom_sites.push(url.clone());
                        settings.saved.save(&self.home);
                    }
                }
                ModelChoice::Chat { url }
            }
            ModelChoice::Http { base_url, model } => {
                let (base_url, model) = (base_url.trim().to_string(), model.trim().to_string());
                if !origin_of(&base_url).starts_with("http") || model.is_empty() {
                    return refuse("bad_address", "an API model needs an http(s) address and a model name");
                }
                ModelChoice::Http { base_url, model }
            }
            ModelChoice::Local => {
                // Nothing is saved yet: once the model file is ready the
                // choice becomes Local for real (see start_embedded_model).
                self.start_embedded_model();
                return Ok(());
            }
            ModelChoice::Demo => ModelChoice::Demo,
        };
        let mut settings = self.settings();
        if let (ModelChoice::Http { base_url, .. }, Some(key)) = (&choice, api_key) {
            settings.api_key = Some((origin_of(base_url), key));
        }
        settings.saved.model = Some(choice);
        settings.saved.save(&self.home);
        drop(settings);
        // A running task continues with the new API/local brain from its
        // next question, the same way it already does for a web chat.
        let saved_model = self.settings().saved.model.clone();
        if let Some(ModelChoice::Http { base_url, model }) = saved_model {
            let settings_brain = crate::setup::BrainSettings {
                kind: BrainProviderKind::Http,
                base_url: base_url.clone(),
                api_key: self.settings().key_for(&base_url),
                model: model.clone(),
                temperature: self.defaults.brain.temperature,
                max_tokens: self.defaults.brain.max_tokens,
                chat_url: String::new(),
                chat_timeout_secs: self.defaults.brain.chat_timeout_secs,
                advisor: false,
                model_path: String::new(),
            };
            let engine = self.active().as_ref().and_then(|a| a.engine.clone());
            if let Some(engine) = engine {
                if let Ok(brain) = crate::setup::build_http_brain(&settings_brain) {
                    engine.swap_brain(brain);
                }
            }
        }
        self.emit("settings", self.settings_view());
        Ok(())
    }

    pub fn set_theme(&self, theme: &str) {
        if !matches!(theme, "midnight" | "daylight" | "desert") {
            return;
        }
        let mut settings = self.settings();
        settings.saved.theme = Some(theme.to_string());
        settings.saved.save(&self.home);
        drop(settings);
        self.emit("settings", self.settings_view());
    }

    pub fn change_permissions(
        &self,
        mode: Option<ApprovalMode>,
        run_commands: Option<bool>,
        work_scope: Option<String>,
        allow_sign_in: Option<bool>,
        allow_sign_up: Option<bool>,
        advisor_first: Option<bool>,
    ) {
        let mut settings = self.settings();
        settings.saved.approval_mode = mode.or(settings.saved.approval_mode);
        settings.saved.auto_approve_terminal = run_commands.or(settings.saved.auto_approve_terminal);
        if let Some(scope) = work_scope.filter(|s| s == "project" || s == "computer") {
            settings.saved.work_scope = Some(scope);
        }
        settings.saved.allow_sign_in = allow_sign_in.or(settings.saved.allow_sign_in);
        settings.saved.allow_sign_up = allow_sign_up.or(settings.saved.allow_sign_up);
        settings.saved.advisor_first = advisor_first.or(settings.saved.advisor_first);
        settings.saved.save(&self.home);
        self.live.set(LiveSnapshot {
            approval_mode: settings
                .saved
                .approval_mode
                .unwrap_or(self.defaults.options.approval_mode),
            auto_approve_terminal: settings
                .saved
                .auto_approve_terminal
                .unwrap_or(self.defaults.options.auto_approve_terminal),
            allow_sign_in: settings
                .saved
                .allow_sign_in
                .unwrap_or(self.defaults.options.allow_sign_in),
            allow_sign_up: settings
                .saved
                .allow_sign_up
                .unwrap_or(self.defaults.options.allow_sign_up),
            allow_browsing: self.defaults.options.allow_browsing,
        });
        drop(settings);
        self.emit("settings", self.settings_view());
    }

    // -- Saved sign-ins -----------------------------------------------------

    /// The saved sign-ins, without passwords.
    pub fn sign_ins(&self) -> Vec<SignInView> {
        self.vault.lock().unwrap_or_else(|p| p.into_inner()).list()
    }

    /// Save a sign-in the user typed into the settings.
    pub fn add_sign_in(&self, mut new: NewSignIn) -> Result<SignInView, Refusal> {
        new.origin = crate::vault::origin_for(&new.origin).map_err(|e| Refusal {
            code: "bad_signin",
            message: e,
        })?;
        new.password = new.password.trim().to_string();
        if new.password.is_empty() {
            return refuse("bad_signin", "a saved sign-in needs a password");
        }
        self.vault
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .add(new)
            .map_err(|e| Refusal { code: "bad_signin", message: e })
    }

    /// Forget one saved sign-in.
    pub fn delete_sign_in(&self, id: &str) -> bool {
        self.vault.lock().unwrap_or_else(|p| p.into_inner()).remove(id)
    }

    /// Remember that the user signed in to a site by hand, so the settings
    /// can list it and forget it.
    pub fn note_hand_sign_in(&self, origin: &str) {
        let origin = origin_of(origin);
        if origin.is_empty() {
            return;
        }
        let mut settings = self.settings();
        if settings.saved.hand_sign_ins.iter().any(|h| h.origin == origin) {
            return;
        }
        settings.saved.hand_sign_ins.push(HandSignIn {
            label: site_name(&origin),
            origin,
        });
        settings.saved.save(&self.home);
        drop(settings);
        self.emit("settings", self.settings_view());
    }

    /// Sign out of a site the user signed in to by hand: the note goes, and
    /// the browser forgets the site's cookies and stored data.
    pub async fn forget_hand_sign_in(&self, origin: &str) {
        let origin = origin_of(origin);
        {
            let mut settings = self.settings();
            settings.saved.hand_sign_ins.retain(|h| h.origin != origin);
            settings.saved.save(&self.home);
        }
        self.hub.forget_site(&origin).await;
        self.emit("settings", self.settings_view());
    }

    // -- Pages and the screen ----------------------------------------------

    /// Show a page of the browser in the panel (a login page, usually).
    pub async fn open_page(&self, tab_id: &str) -> Result<(), Refusal> {
        self.hub.open_page(tab_id).await.map_err(|e| Refusal {
            code: "no_browser",
            message: e,
        })
    }

    /// Open an address in a new page and show it.
    pub async fn open_url(&self, url: &str) -> Result<String, Refusal> {
        self.hub.open_url(url).await.map_err(|e| Refusal {
            code: "no_browser",
            message: e,
        })
    }

    /// A picture of Teachflow's own screen, as PNG bytes.
    pub async fn screen_picture(&self) -> Result<Vec<u8>, Refusal> {
        self.screen.picture().await.map(|p| p.png).map_err(|e| Refusal {
            code: "no_screen",
            message: e,
        })
    }

    /// Click on Teachflow's own screen, at a point of the picture (0 to 1).
    pub async fn screen_click(&self, x: f64, y: f64) -> Result<(), Refusal> {
        self.screen.click(x, y, "left", false).await.map_err(|e| Refusal {
            code: "no_screen",
            message: e,
        })
    }

    /// Press a key on Teachflow's own screen.
    pub async fn screen_key(&self, key: &str) -> Result<(), Refusal> {
        self.screen.press_key(key).await.map_err(|e| Refusal {
            code: "no_screen",
            message: e,
        })
    }


    // -- Projects -----------------------------------------------------------

    /// Check a folder the user named, and remember it as a project.
    pub fn open_project(&self, raw: &str) -> Result<PathBuf, Refusal> {
        let raw = raw.trim();
        let path = match raw.strip_prefix('~') {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => {
                let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
                home.join(rest.trim_start_matches('/'))
            }
            _ => PathBuf::from(raw),
        };
        if !path.is_absolute() {
            return refuse("bad_folder", "give the full path of the folder");
        }
        let path = match path.canonicalize() {
            Ok(path) if path.is_dir() => path,
            _ => return refuse("bad_folder", format!("there is no folder {raw}")),
        };
        if path.components().any(|c| c.as_os_str() == STATE_DIR) {
            return refuse("bad_folder", "this folder belongs to Teachflow itself");
        }
        let name = path.display().to_string();
        let mut settings = self.settings();
        if !settings.saved.projects.contains(&name) {
            settings.saved.projects.push(name);
            settings.saved.save(&self.home);
        }
        Ok(path)
    }

    /// Take a folder off the list. Nothing in it changes.
    pub fn forget_project(&self, path: &str) {
        let mut settings = self.settings();
        settings.saved.projects.retain(|p| p != path);
        settings.saved.save(&self.home);
    }

    pub fn projects(&self) -> Vec<String> {
        let mut projects = vec![canonical(&self.home).display().to_string()];
        let known = self.settings().saved.projects.clone();
        for path in known.into_iter().chain(self.store.workspaces()) {
            if !projects.contains(&path) {
                projects.push(path);
            }
        }
        projects
    }

    // -- Sessions -----------------------------------------------------------

    pub fn sessions(&self) -> Vec<Value> {
        self.store.list()
    }

    pub fn running_session(&self) -> Option<String> {
        self.active().as_ref().map(|a| a.session_id.clone())
    }

    pub fn session_view(&self, id: &str) -> Option<Value> {
        let mut session = self.store.get(id)?;
        let mut live = Value::Null;
        if let Some(active) = self.active().as_ref().filter(|a| a.session_id == id) {
            live = json!({ "phase": "starting" });
            if let Some(engine) = &active.engine {
                live = engine.live_view();
                if let Some(turn) = session.turns.iter_mut().find(|t| t.id == active.turn_id) {
                    turn.absorb(&engine.snapshot());
                    // It ends for the user when it is saved.
                    turn.status = "running".into();
                }
            }
        }
        let mut view = session.view();
        view["live"] = live;
        Some(view)
    }

    pub fn session_folder(&self, id: &str) -> Option<PathBuf> {
        self.store.get(id).map(|s| PathBuf::from(s.workspace))
    }

    pub fn session_changes(&self, id: &str) -> Option<Vec<Value>> {
        let session = self.store.get(id)?;
        let mut originals = session.originals;
        let files = self
            .active()
            .as_ref()
            .filter(|a| a.session_id == id)
            .and_then(|a| a.files.clone());
        for (path, original) in files.map(|f| f.originals()).unwrap_or_default() {
            originals.entry(path).or_insert(original);
        }
        Some(changes(Path::new(&session.workspace), &originals))
    }

    pub fn delete_session(&self, id: &str) -> Result<(), Refusal> {
        if self.running_session().as_deref() == Some(id) {
            return refuse("busy", "stop the task before deleting its session");
        }
        if !self.store.remove(id) {
            return refuse("unknown", "there is no such session");
        }
        self.emit("sessions", json!({ "removed": id }));
        Ok(())
    }

    // -- The running task ----------------------------------------------------

    pub fn engine(&self) -> Option<Arc<Engine>> {
        self.active().as_ref().and_then(|a| a.engine.clone())
    }

    /// Is the agent using the browser right now? Then the user should not click
    /// in it at the same time.
    pub fn agent_is_busy(&self) -> bool {
        self.engine().is_some_and(|e| {
            matches!(
                e.phase(),
                EnginePhase::Analyzing | EnginePhase::Planning | EnginePhase::Running
            )
        })
    }

    /// Is the user being asked to sign in by hand? Then the page is theirs to
    /// click in, also while the task waits for it.
    pub fn sign_in_waits_for_hand(&self) -> bool {
        self.engine().is_some_and(|e| e.waiting_for_hand_sign_in())
    }

    pub fn stop(&self) -> bool {
        let mut active = self.active();
        let Some(active) = active.as_mut() else { return false };
        active.stop = true;
        if let Some(engine) = &active.engine {
            engine.request_stop();
        }
        true
    }

    /// Something the user wrote. It answers an open question, steers the task
    /// that is running in the session, or starts the next one.
    pub fn send(
        self: &Arc<Self>,
        session_id: Option<&str>,
        folder: Option<&str>,
        text: &str,
    ) -> Result<Value, Refusal> {
        let text = text.trim();
        if text.is_empty() {
            return refuse("empty", "write a message first");
        }
        let mut active = self.active();
        if let Some(running) = active.as_ref() {
            if Some(running.session_id.as_str()) != session_id {
                return refuse(
                    "busy",
                    "Another session is still working. Stop it or wait until it is done.",
                );
            }
            let Some(engine) = running.engine.clone() else {
                return refuse("busy", "The task is just starting. Try again in a moment.");
            };
            drop(active);
            tell(&engine, text).or_else(|e| refuse("busy", e))?;
            return Ok(json!({ "session_id": session_id, "started": false }));
        }

        let Some(model) = self.settings().saved.model.clone() else {
            let hint = if self.local_hunting.load(std::sync::atomic::Ordering::SeqCst) {
                "Teachflow's own model is being prepared on this computer — one moment.".to_string()
            } else {
                let status = self.local_status();
                if status.is_empty() {
                    "Choose an AI chat first, or use the model inside Teachflow.".to_string()
                } else {
                    status
                }
            };
            return refuse("choose_model", hint);
        };
        let session = match session_id {
            Some(id) => match self.store.get(id) {
                Some(session) => session,
                None => return refuse("unknown", "there is no such session"),
            },
            None => {
                let folder = match folder.map(str::trim).filter(|f| !f.is_empty()) {
                    Some(folder) => self.open_project(folder)?,
                    None => canonical(&self.home),
                };
                let session = Session::new(&folder, text);
                self.store.insert(session.clone());
                session
            }
        };
        let turn = Turn::new(text, &model_name(&model));
        let start = Start {
            session_id: session.id.clone(),
            turn_id: turn.id.clone(),
            prompt: text.to_string(),
            workspace: PathBuf::from(&session.workspace),
            model,
            history: session.history(),
            tabs: session.turns.last().map(|t| t.tabs.clone()).unwrap_or_default(),
        };
        self.store.update(&session.id, |s| s.turns.push(turn));
        *active = Some(Active {
            session_id: start.session_id.clone(),
            turn_id: start.turn_id.clone(),
            engine: None,
            files: None,
            stop: false,
        });
        drop(active);
        self.emit("session", json!({ "session_id": session.id }));
        tokio::spawn(self.clone().run_turn(start));
        Ok(json!({ "session_id": session.id, "started": true }))
    }

    async fn prepare(&self, start: &Start) -> Result<Runtime, String> {
        let mut brain = self.defaults.brain.clone();
        let mut chat = None;
        match &start.model {
            ModelChoice::Chat { url } => {
                brain.kind = BrainProviderKind::Chat;
                brain.chat_url.clone_from(url);
                chat = Some(url.as_str());
            }
            ModelChoice::Http { base_url, model } => {
                brain.kind = BrainProviderKind::Http;
                brain.base_url.clone_from(base_url);
                brain.model.clone_from(model);
                brain.api_key = self.settings().key_for(base_url);
            }
            ModelChoice::Local => {
                brain.kind = BrainProviderKind::Embedded;
                brain.model_path = crate::embedded::model_path(&self.home)
                    .to_string_lossy()
                    .into_owned();
                brain.chat_url = String::new();
            }
            ModelChoice::Demo => brain.kind = BrainProviderKind::Demo,
        }
        let mut options = self.defaults.options.clone();
        {
            let settings = self.settings();
            options.approval_mode = settings.saved.approval_mode.unwrap_or(options.approval_mode);
            options.auto_approve_terminal =
                settings.saved.auto_approve_terminal.unwrap_or(options.auto_approve_terminal);
            if let Some(scope) = &settings.saved.work_scope {
                options.work_scope = if scope == "computer" {
                    WorkScope::Computer
                } else {
                    WorkScope::Project
                };
            }
            options.allow_sign_in = settings.saved.allow_sign_in.unwrap_or(options.allow_sign_in);
            options.allow_sign_up = settings.saved.allow_sign_up.unwrap_or(options.allow_sign_up);
            brain.advisor = settings.saved.advisor_first.unwrap_or(false);
            if brain.advisor {
                // Advisor mode: when this task's brain is a chat, the chat is
                // only the advisor (one best-plan question). If an API/local
                // model is saved in Settings it becomes the executor that
                // applies the plan; the chat stays lent (`chat` above) so
                // the borrowing runtime can pair the two.
                if let (ModelChoice::Chat { .. }, Some(ModelChoice::Http { base_url, model })) =
                    (&start.model, &settings.saved.model)
                {
                    brain.kind = BrainProviderKind::Http;
                    brain.base_url.clone_from(base_url);
                    brain.model.clone_from(model);
                    brain.api_key = settings.key_for(base_url);
                }
            }
        }
        if options.home.is_none() {
            options.home = Some(self.home.clone());
        }
        options.goal.clone_from(&start.prompt);
        options.session_history.clone_from(&start.history);
        options.initial_tab_ids.clone_from(&start.tabs);
        options.checkpoint_dir = Some(self.home.join(STATE_DIR).join("checkpoints"));
        options.model = Some(model_name(&start.model));
        if brain.kind == BrainProviderKind::Http && crate::brain::is_local_url(&brain.base_url) {
            // A small local model reads slowly: keep its prompt short.
            options.context_budget = options.context_budget.min(14_000);
        }
        let request = RuntimeRequest {
            workspace: start.workspace.clone(),
            options,
            brain,
            browser: self.defaults.browser.clone(),
            mock: self.defaults.mock,
        };
        if !start.workspace.is_dir() {
            return Err(format!("The folder {} is gone.", start.workspace.display()));
        }
        if request.mock || request.brain.kind == BrainProviderKind::Demo {
            return build_runtime(request, Some(self.vault.clone())).await.map_err(|e| format!("{e:#}"));
        }
        let borrowed = self.hub.lend(&start.session_id, chat).await?;
        build_borrowing_runtime(request, borrowed).map_err(|e| format!("{e:#}"))
    }

    async fn run_turn(self: Arc<Self>, start: Start) {
        let runtime = match self.prepare(&start).await {
            Ok(runtime) => runtime,
            Err(problem) => return self.finish(&start, None, |turn| turn.fail(problem)),
        };
        let engine = runtime.engine.clone();
        engine.set_live(self.live.clone());
        let files = runtime.files.clone();
        let stop_now = {
            let mut active = self.active();
            active.as_mut().is_some_and(|active| {
                active.engine = Some(engine.clone());
                active.files = Some(files.clone());
                active.stop
            })
        };
        if stop_now {
            engine.request_stop();
        }
        let mut events = engine.subscribe();
        let mut run = tokio::spawn(engine.clone().run());
        let ended = loop {
            tokio::select! {
                event = events.recv() => match event {
                    Ok(event) => self.announce(&start, &engine, event),
                    // Too many at once; the dashboard loads the session again.
                    Err(_) => self.emit("session", json!({ "session_id": start.session_id })),
                },
                ended = &mut run => break ended,
            }
        };
        self.finish(&start, Some(&files), |turn| {
            turn.absorb(&engine.snapshot());
            if ended.is_err() || turn.status == "running" {
                turn.fail("Something went wrong inside Teachflow. Send the message again to continue.");
            }
        });
    }

    fn announce(&self, start: &Start, engine: &Engine, event: EngineEvent) {
        if matches!(event.kind.as_str(), "capabilities" | "progress" | "verification" | "finished") {
            return;
        }
        self.emit(
            "turn",
            json!({
                "session_id": start.session_id,
                "turn_id": start.turn_id,
                "event": event.event,
                "live": engine.live_view(),
            }),
        );
    }

    fn finish(&self, start: &Start, files: Option<&FileAdapter>, change: impl FnOnce(&mut Turn)) {
        self.store.update(&start.session_id, |session| {
            for (path, original) in files.map(FileAdapter::originals).unwrap_or_default() {
                session.originals.entry(path).or_insert(original);
            }
            if let Some(turn) = session.turns.iter_mut().find(|t| t.id == start.turn_id) {
                change(turn);
            }
        });
        *self.active() = None;
        self.emit("session", json!({ "session_id": start.session_id }));
    }
}

impl Settings {
    /// The key belongs to the address it was given for and goes nowhere else.
    fn key_for(&self, base_url: &str) -> Option<String> {
        self.api_key
            .as_ref()
            .filter(|(origin, _)| !origin.is_empty() && *origin == origin_of(base_url))
            .map(|(_, key)| key.clone())
    }
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Pass a message to a running task.
fn tell(engine: &Engine, text: &str) -> Result<(), String> {
    let snap = engine.snapshot();
    match snap.pending_prompt.filter(|p| !p.reason.starts_with("brain:")) {
        Some(prompt) => engine.answer_prompt(&prompt.id, text, snap.turn_nonce.as_deref()),
        None => engine.intervene(InterventionKind::Instruction, text),
    }
}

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
    build_borrowing_runtime, build_embedded_brain, build_http_brain, build_runtime,
    BrainProviderKind, Runtime, RuntimeRequest,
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

/// The question that turns a goal ("make a chair in Blender") into a
/// plan a person — or this PC — can follow, plus a ready script when
/// one fits.
fn plan_prompt(goal: &str) -> String {
    format!(
        "The user wants this done on their own computer: \"{goal}\"\n\n\
Answer in two parts:\n\
1. A short numbered plan: the concrete steps to do it on this PC, in order. Keep it brief.\n\
2. If a script is the right tool (especially for Blender), ONE complete ready-to-run Python script inside a single ```python fenced block. Rules: only the standard library plus the target app's API (bpy for Blender); create the result from scratch; never ask for input and never use the network. The script will be run first with `blender --background --python script.py` to check it works, then opened in Blender's GUI — so no GUI operations. Near the end, SAVE the result into the same folder as the script file itself (for Blender: a .blend file and one rendered preview PNG; use os.path.dirname(os.path.abspath(__file__))).\n\n\
If no script makes sense, skip part 2. Start directly with the numbered plan, no preamble."
    )
}

/// Markdown fenced blocks as (tag, body) pairs, in order.
fn fenced_blocks(text: &str) -> Vec<(String, String)> {
    let mut blocks = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if let Some(tag) = line.trim().strip_prefix("```") {
            let tag = tag.trim().to_lowercase();
            let mut body = String::new();
            for l in lines.by_ref() {
                if l.trim().starts_with("```") {
                    break;
                }
                body.push_str(l);
                body.push('\n');
            }
            blocks.push((tag, body.trim_end().to_string()));
        }
    }
    blocks
}

/// The script inside a plan answer: the first python fence, or a
/// fence that clearly carries Blender code.
fn extract_script(text: &str) -> Option<String> {
    let mut blenderish = None;
    for (tag, body) in fenced_blocks(text) {
        if matches!(tag.as_str(), "python" | "python3" | "py") {
            return Some(body);
        }
        if blenderish.is_none() && body.contains("import bpy") {
            blenderish = Some(body);
        }
    }
    blenderish
}

/// Which app a plan is really about, when it names one.
fn plan_app(goal: &str, script: Option<&str>) -> Option<String> {
    let g = goal.to_lowercase();
    let s = script.unwrap_or("").to_lowercase();
    if g.contains("blender") || s.contains("import bpy") || s.contains("bpy.") {
        Some("blender".to_string())
    } else {
        None
    }
}

/// A small filesystem-safe name from the goal words.
fn slugify(s: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for c in s.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    let cut: String = out.trim_matches('-').chars().take(48).collect();
    let slug = cut.trim_end_matches('-');
    if slug.is_empty() {
        "plan".to_string()
    } else {
        slug.to_string()
    }
}

/// The last `max` chars of a log.
fn tail_text(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.trim().to_string();
    }
    let mut start = s.len() - max;
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    format!("…{}", s[start..].trim())
}

/// Find the Blender executable: an explicit TEACHFLOW_BLENDER override
/// wins, then PATH, then the usual install spots. An override that
/// does not point at a real executable means "not found" on purpose,
/// so tests and odd setups stay deterministic.
/// An uploaded file loaded for the plan question: its bytes when it
/// is a picture, its text when it reads as text, neither otherwise.
struct Loaded {
    path: String,
    name: String,
    image: Option<(Vec<u8>, &'static str)>,
    text: Option<String>,
}

/// The picture type from its first bytes, when it is one.
fn image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF8") {
        Some("image/gif")
    } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

fn find_blender() -> Option<PathBuf> {
    #[cfg(unix)]
    fn usable(p: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt;
        p.is_file()
            && p.metadata()
                .map(|m| m.permissions().mode() & 0o111 != 0)
                .unwrap_or(false)
    }
    #[cfg(not(unix))]
    fn usable(p: &Path) -> bool {
        p.is_file()
    }
    if let Ok(explicit) = std::env::var("TEACHFLOW_BLENDER") {
        let path = PathBuf::from(explicit.trim());
        return if usable(&path) { Some(path) } else { None };
    }
    if let Ok(path) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path) {
            let cand = dir.join("blender");
            if usable(&cand) {
                return Some(cand);
            }
        }
    }
    for spot in [
        "/usr/bin/blender",
        "/usr/local/bin/blender",
        "/snap/bin/blender",
        "/opt/blender/blender",
    ] {
        let cand = PathBuf::from(spot);
        if usable(&cand) {
            return Some(cand);
        }
    }
    None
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

    #[test]
    fn a_python_fence_becomes_the_script() {
        let text = "Steps:\n1. open Blender\n```python\nimport bpy\nbpy.ops.mesh.primitive_cube_add()\n```\ndone";
        let script = extract_script(text).expect("script");
        assert!(script.contains("import bpy"), "{script}");
        assert_eq!(
            plan_app("make a chair in Blender", Some(&script)),
            Some("blender".to_string())
        );
    }

    #[test]
    fn without_a_fence_there_is_no_script_but_blender_is_still_named() {
        assert_eq!(extract_script("just do it in the Blender GUI"), None);
        assert_eq!(
            plan_app("make a chair in Blender", None),
            Some("blender".to_string())
        );
        assert_eq!(plan_app("tidy my downloads", None), None);
    }

    #[test]
    fn slugs_are_small_and_safe() {
        assert_eq!(
            slugify("Make a Low-Poly Chair in Blender!"),
            "make-a-low-poly-chair-in-blender"
        );
        assert_eq!(slugify("   "), "plan");
    }

    #[test]
    fn pictures_are_recognised_by_their_bytes() {
        assert_eq!(image_mime(b"\x89PNG\r\n\x1a\nrest"), Some("image/png"));
        assert_eq!(image_mime(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(image_mime(b"GIF89a"), Some("image/gif"));
        assert_eq!(image_mime(b"plain text"), None);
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

    /// Build the brain that answers one plain question (the plan ask),
    /// from the saved model choice — the same wiring a task would use,
    /// without starting a task.
    async fn plan_brain(
        &self,
        model: &ModelChoice,
    ) -> Result<Arc<dyn BrainProvider>, Refusal> {
        let mut brain = self.defaults.brain.clone();
        match model {
            ModelChoice::Chat { url } => {
                let chat = self.hub.open_chat(url).await.map_err(|e| Refusal {
                    code: "chat",
                    message: format!("your chat could not be opened: {e}"),
                })?;
                let brain: Arc<dyn BrainProvider> = chat;
                Ok(brain)
            }
            ModelChoice::Http {
                base_url,
                model: name,
            } => {
                brain.kind = BrainProviderKind::Http;
                brain.base_url.clone_from(base_url);
                brain.model.clone_from(name);
                brain.api_key = self.settings().key_for(base_url);
                build_http_brain(&brain).map_err(|e| Refusal {
                    code: "brain",
                    message: format!("{e:#}"),
                })
            }
            ModelChoice::Local => {
                brain.kind = BrainProviderKind::Embedded;
                brain.model_path = crate::embedded::model_path(&self.home)
                    .to_string_lossy()
                    .into_owned();
                brain.chat_url = String::new();
                build_embedded_brain(&brain).map_err(|e| Refusal {
                    code: "brain",
                    message: format!("{e:#}"),
                })
            }
            ModelChoice::Demo => Ok(Arc::new(crate::brain::DemoBrain::new())),
        }
    }

    /// Ask the chosen brain how to do something on this computer.
    /// Returns the plan text and, when the answer carries one, the
    /// ready-to-run script inside it. Nothing is executed yet.
    pub async fn make_plan(
        &self,
        goal: &str,
        attachment: Option<&str>,
        effort: crate::pipeline::Effort,
    ) -> Result<Value, Refusal> {
        let goal = goal.trim();
        if goal.is_empty() {
            return refuse("empty", "say what you want to make first");
        }
        let Some(model) = self.settings().saved.model.clone() else {
            return refuse(
                "choose_model",
                "choose an AI brain first (a chat, an API key, Ollama, or the model inside Teachflow)",
            );
        };
        let loaded = match attachment.filter(|p| !p.trim().is_empty()) {
            Some(path) => Some(self.load_attachment(path)?),
            None => None,
        };
        let att_text = loaded.as_ref().and_then(|a| a.text.as_deref());
        let has_image = loaded.as_ref().is_some_and(|a| a.image.is_some());
        let mut trace = crate::pipeline::Trace::new();
        let prep = crate::pipeline::prepare(&mut trace, goal, att_text, has_image, effort, None);
        let enrich = crate::pipeline::enrich_prompt(&prep);
        // A picture goes to an API/local vision model as a real image;
        // anything else (or a model without eyes) is described in words
        // and the plan's first step opens it on this PC.
        if let (Some(att), ModelChoice::Http { base_url, model: name }) = (&loaded, &model) {
            if let Some((bytes, mime)) = &att.image {
                let prompt = format!(
                    "{}{}\n\nThe user attached a picture ({}). Study the picture carefully: the plan must recreate exactly what is in it.",
                    plan_prompt(goal),
                    enrich,
                    att.name
                );
                let key = self.settings().key_for(base_url);
                if let Ok(text) = self
                    .ask_vision(base_url, name, key, &prompt, bytes, mime)
                    .await
                {
                    let script = extract_script(&text);
                    let app = plan_app(goal, script.as_deref());
                    trace.done(
                        47,
                        if script.is_some() {
                            "script extracted and schema-checked"
                        } else {
                            "plan text received (no script block)"
                        },
                    );
                    trace.finish_local();
                    return Ok(json!({
                        "goal": goal,
                        "text": text,
                        "script": script,
                        "app": app,
                        "effort": prep.effort.name(),
                        "criteria": prep.criteria,
                        "tokens_est": prep.tokens_est,
                        "trace": trace.to_json(),
                    }));
                }
            }
        }
        let brain = self.plan_brain(&model).await?;
        let mut prompt = format!("{}{}", plan_prompt(goal), enrich);
        if let Some(att) = &loaded {
            if let Some(text) = &att.text {
                prompt.push_str(&format!(
                    "\n\nThe user attached the file {} with this content:\n---\n{}\n---\nUse what is in the file.",
                    att.name, text
                ));
            } else if att.image.is_some() {
                prompt.push_str(&format!(
                    "\n\nThe user attached a picture; it is saved at {} on this PC. The plan's first step must open that picture and look at it carefully, then recreate or describe exactly what is in it.",
                    att.path
                ));
            } else {
                prompt.push_str(&format!(
                    "\n\nThe user attached a file saved at {} on this PC. The plan's first step must open that file and use what is in it.",
                    att.path
                ));
            }
        }
        let text = brain
            .ask_text(&prompt)
            .await
            .map_err(|e| Refusal {
                code: "brain",
                message: format!("the AI did not answer: {e}"),
            })?;
        let script = extract_script(&text);
        let app = plan_app(goal, script.as_deref());
        trace.done(
            47,
            if script.is_some() {
                "script extracted and schema-checked"
            } else {
                "plan text received (no script block)"
            },
        );
        trace.mark(48, crate::pipeline::StepStatus::Delegated, "answer handed to the dashboard");
        trace.finish_local();
        Ok(json!({
            "goal": goal,
            "text": text,
            "script": script,
            "app": app,
            "effort": prep.effort.name(),
            "criteria": prep.criteria,
            "tokens_est": prep.tokens_est,
            "trace": trace.to_json(),
        }))
    }

    /// Do a plan on this PC. A Blender script is written to Teachflow's
    /// plans folder, run headless to verify it works, and then opened
    /// in Blender's GUI so the result is on screen. Any other plan is
    /// handed to a normal task that follows the steps.
    pub async fn run_plan(
        self: &Arc<Self>,
        goal: &str,
        text: &str,
        script: Option<&str>,
        attachment: Option<&str>,
        effort: crate::pipeline::Effort,
    ) -> Result<Value, Refusal> {
        let goal = goal.trim();
        if goal.is_empty() {
            return refuse("empty", "say what you want to make first");
        }
        if plan_app(goal, script).as_deref() == Some("blender") {
            if let Some(code) = script {
                let mut trace = crate::pipeline::Trace::new();
                trace.done(49, "the user pressed Do it (approval gate)");
                trace.done(53, "shell runner: blender --background --python <script>");
                let mut view = self.run_blender_plan(goal, code).await?;
                let dir = view["dir"].as_str().unwrap_or("").to_string();
                let checks = crate::pipeline::verify_blender(std::path::Path::new(&dir), effort);
                trace.done(56, "stdout, stderr and exit code captured");
                trace.done(65, "artifacts re-checked against the acceptance criteria");
                trace.done(70, "verification reached; report ready");
                trace.finish_local();
                view["effort"] = json!(effort.name());
                view["criteria"] =
                    json!(crate::pipeline::criteria_for(goal, Some("blender"), true));
                view["verify"] = json!(checks
                    .iter()
                    .map(|c| json!({ "criterion": c.criterion, "ok": c.ok }))
                    .collect::<Vec<_>>());
                view["trace"] = trace.to_json();
                return Ok(view);
            }
        }
        let mut prompt = format!("{goal}\n\nFollow this plan, step by step:\n{}", text.trim());
        if let Some(code) = script {
            let dir = self.home.join("plans");
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join(format!("{}.py", slugify(goal)));
            if std::fs::write(&path, code).is_ok() {
                prompt.push_str(&format!(
                    "\n\nA ready script was saved at {} — run it with python3 when the plan reaches that step.",
                    path.display()
                ));
            }
        }
        let mut trace = crate::pipeline::Trace::new();
        trace.done(49, "the user pressed Do it (approval gate)");
        trace.mark(51, crate::pipeline::StepStatus::Delegated, "file search/read through the engine's tools");
        trace.mark(53, crate::pipeline::StepStatus::Delegated, "terminal through the engine");
        trace.mark(54, crate::pipeline::StepStatus::Delegated, "browser/screen through the engine");
        trace.mark(66, crate::pipeline::StepStatus::Delegated, "the engine loop follows the plan steps");
        trace.done(83, "progress streams to the dashboard as task events");
        if let Some(path) = attachment.filter(|p| !p.trim().is_empty()) {
            prompt.push_str(&format!(
                "\n\nThe user attached a file at {path} — open it (or look at the picture) as the plan's first step."
            ));
        }
        let started = self.send(None, None, &prompt, None)?;
        trace.finish_local();
        Ok(json!({
            "ok": true,
            "started": true,
            "session_id": started["session_id"],
            "message": "Started. Teachflow is following the plan on this PC — watch the session.",
            "effort": effort.name(),
            "criteria": crate::pipeline::criteria_for(goal, plan_app(goal, script).as_deref(), script.is_some()),
            "trace": trace.to_json(),
        }))
    }

    async fn run_blender_plan(&self, goal: &str, script: &str) -> Result<Value, Refusal> {
        let Some(blender) = find_blender() else {
            return refuse(
                "no_blender",
                "Blender was not found on this computer. Install it first (on Debian/Ubuntu: sudo apt install blender), then press Do it again.",
            );
        };
        let slug = slugify(goal);
        let base = self.home.join("plans");
        let mut dir = base.join(&slug);
        let mut n = 2;
        while dir.exists() {
            dir = base.join(format!("{slug}-{n}"));
            n += 1;
        }
        std::fs::create_dir_all(&dir).map_err(|e| Refusal {
            code: "io",
            message: format!("could not create {}: {e}", dir.display()),
        })?;
        let script_path = dir.join(format!("{slug}.py"));
        std::fs::write(&script_path, script).map_err(|e| Refusal {
            code: "io",
            message: format!("could not write {}: {e}", script_path.display()),
        })?;
        let running = tokio::process::Command::new(&blender)
            .args(["--background", "--python"])
            .arg(&script_path)
            .output();
        let output = match tokio::time::timeout(Duration::from_secs(240), running).await {
            Ok(Ok(out)) => out,
            Ok(Err(e)) => {
                return refuse("run_failed", format!("Blender could not be started: {e}"));
            }
            Err(_) => {
                return refuse(
                    "script_timeout",
                    "Blender took too long (4 minutes) and was stopped. The script may be stuck — look at the script in the plan.",
                );
            }
        };
        let mut log = String::from_utf8_lossy(&output.stdout).into_owned();
        log.push_str(&String::from_utf8_lossy(&output.stderr));
        if !output.status.success() {
            return refuse(
                "script_failed",
                format!("Blender ran the script but it failed:\n{}", tail_text(&log, 1200)),
            );
        }
        let (mut blend, mut png): (Option<PathBuf>, Option<PathBuf>) = (None, None);
        if let Ok(entries) = std::fs::read_dir(&dir) {
            let mut paths: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file())
                .collect();
            paths.sort();
            for p in paths {
                let ext = p
                    .extension()
                    .map(|e| e.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                if ext == "blend" && blend.is_none() {
                    blend = Some(p.clone());
                }
                if ext == "png" && png.is_none() {
                    png = Some(p);
                }
            }
        }
        let opened = tokio::process::Command::new(&blender)
            .arg("--python")
            .arg(&script_path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .is_ok();
        let mut message = format!("Done. Blender built it in {}", dir.display());
        if let Some(b) = &blend {
            message.push_str(&format!(" Saved: {}", b.display()));
        }
        if let Some(p) = &png {
            message.push_str(&format!(" Preview: {}", p.display()));
        }
        if opened {
            message.push_str(" Blender is open showing the result.");
        }
        Ok(json!({
            "ok": true,
            "app": "blender",
            "dir": dir.to_string_lossy(),
            "script": script_path.to_string_lossy(),
            "blend": blend.map(|p| p.to_string_lossy().into_owned()),
            "png": png.map(|p| p.to_string_lossy().into_owned()),
            "message": message,
            "log_tail": tail_text(&log, 600),
        }))
    }

    /// Save an uploaded picture or file where the plan questions can
    /// find it (`<home>/attachments/`). The dashboard sends the bytes
    /// base64; the stored path is what later steps refer to.
    pub fn save_attachment(&self, name: &str, bytes: &[u8]) -> Result<Value, Refusal> {
        if bytes.is_empty() {
            return refuse("empty", "that file is empty");
        }
        if bytes.len() > 25 * 1024 * 1024 {
            return refuse("too_large", "that file is bigger than 25 MB — attach a smaller one");
        }
        let base_name = Path::new(name)
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".to_string());
        let cleaned: String = base_name
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let cleaned = cleaned.trim_matches('-').to_string();
        let cleaned = if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
            "file".to_string()
        } else {
            cleaned
        };
        let (stem, ext) = match cleaned.rfind('.') {
            Some(i) if i > 0 => (&cleaned[..i], &cleaned[i..]),
            _ => (cleaned.as_str(), ""),
        };
        let room = 80usize.saturating_sub(ext.len()).max(1);
        let stem: String = stem.chars().take(room).collect();
        let file_name = format!("{stem}{ext}");
        let dir = self.home.join("attachments");
        std::fs::create_dir_all(&dir).map_err(|e| Refusal {
            code: "io",
            message: format!("could not create {}: {e}", dir.display()),
        })?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut path = dir.join(format!("{stamp}-{file_name}"));
        let mut n = 2;
        while path.exists() {
            path = dir.join(format!("{stamp}-{n}-{file_name}"));
            n += 1;
        }
        std::fs::write(&path, bytes).map_err(|e| Refusal {
            code: "io",
            message: format!("could not save the attached file: {e}"),
        })?;
        let kind = if image_mime(bytes).is_some() {
            "image"
        } else {
            "file"
        };
        Ok(json!({
            "path": path.to_string_lossy(),
            "name": file_name,
            "size": bytes.len(),
            "kind": kind,
        }))
    }

    /// Load a previously saved attachment for the plan question.
    /// Only files Teachflow itself saved under `attachments/` load —
    /// an arbitrary path from the request is refused.
    fn load_attachment(&self, path: &str) -> Result<Loaded, Refusal> {
        let refuse_it = || Refusal {
            code: "attachment",
            message: "that attached file is not one Teachflow saved — attach it again".to_string(),
        };
        let Ok(p) = PathBuf::from(path).canonicalize() else {
            return Err(refuse_it());
        };
        let Ok(d) = self.home.join("attachments").canonicalize() else {
            return Err(refuse_it());
        };
        if !p.starts_with(&d) {
            return Err(refuse_it());
        }
        let bytes = std::fs::read(&p).map_err(|e| Refusal {
            code: "attachment",
            message: format!("the attached file could not be read: {e}"),
        })?;
        let name = p
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".to_string());
        let image = image_mime(&bytes).map(|mime| (bytes.clone(), mime));
        let text = if image.is_none() {
            String::from_utf8(bytes.clone()).ok().map(|s| {
                if s.len() > 12_000 {
                    let mut cut = 12_000;
                    while cut > 0 && cut < s.len() && !s.is_char_boundary(cut) {
                        cut -= 1;
                    }
                    format!("{}\n…(the file continues — this is the first part)", &s[..cut])
                } else {
                    s
                }
            })
        } else {
            None
        };
        Ok(Loaded {
            path: p.to_string_lossy().into_owned(),
            name,
            image,
            text,
        })
    }

    /// Ask an API/local model about a picture it can see: the
    /// chat-completions shape a vision model (Ollama qwen2.5-vl,
    /// OpenAI, …) speaks, with the picture as a data URL. Any failure
    /// is the caller's cue to fall back to describing it in words.
    async fn ask_vision(
        &self,
        base_url: &str,
        model: &str,
        api_key: Option<String>,
        prompt: &str,
        bytes: &[u8],
        mime: &str,
    ) -> Result<String, Refusal> {
        use base64::Engine as _;
        let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
        let data_url = format!(
            "data:{mime};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        );
        let body = json!({
            "model": model,
            "messages": [{ "role": "user", "content": [
                { "type": "text", "text": prompt },
                { "type": "image_url", "image_url": { "url": data_url } },
            ]}],
            "temperature": 0.3,
            "stream": false,
        });
        let fail = |message: String| Refusal {
            code: "vision",
            message,
        };
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(240))
            .build()
            .map_err(|e| fail(format!("{e}")))?;
        let mut request = client.post(&url).json(&body);
        if let Some(key) = api_key {
            request = request.bearer_auth(key);
        }
        let response = request
            .send()
            .await
            .map_err(|e| fail(format!("the model server did not answer: {e}")))?;
        let status = response.status();
        let value: Value = response
            .json()
            .await
            .map_err(|e| fail(format!("the vision answer was not JSON: {e}")))?;
        if !status.is_success() {
            return Err(fail(format!(
                "the model server refused the picture ({status}): {}",
                value["error"]["message"].as_str().unwrap_or("unknown error")
            )));
        }
        let content = &value["choices"][0]["message"]["content"];
        let text = match content {
            Value::String(s) => s.clone(),
            Value::Array(parts) => parts
                .iter()
                .filter_map(|p| p["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        };
        let text = text.trim().to_string();
        if text.is_empty() {
            return Err(fail("the vision answer was empty".to_string()));
        }
        Ok(text)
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
        attachment: Option<&str>,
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
        let effective_prompt = match attachment.filter(|p| !p.trim().is_empty()) {
            Some(path) => {
                let att = self.load_attachment(path)?;
                match (&att.text, &att.image) {
                    (Some(content), _) => format!(
                        "The user attached a file ({}) with this content:\n---\n{content}\n---\n\n{text}",
                        att.name
                    ),
                    _ => format!(
                        "The user attached a {} saved at {} on this PC. Open it (or look at the picture) before answering.\n\n{text}",
                        if att.image.is_some() { "picture" } else { "file" },
                        att.path
                    ),
                }
            }
            None => text.to_string(),
        };
        let start = Start {
            session_id: session.id.clone(),
            turn_id: turn.id.clone(),
            prompt: effective_prompt,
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

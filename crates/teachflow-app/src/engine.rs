//! The Teachflow engine orchestrator.
//!
//! Pipeline per task:
//!   Intent analysis -> Goal definition -> Dynamic plan -> World state loop
//!   (decision -> permission check -> execution -> verification -> progress ->
//!    recovery) -> Completion verification.
//!
//! Everything the UI, the CLI and tests observe goes through [`Engine`]:
//! [`Engine::snapshot`] for the current state and [`Engine::subscribe`] for a
//! live event stream. The engine is independent of any specific brain or
//! computer adapter.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use crate::signin::{self, SignInAnswer, SignInReport};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use teachflow_computer::FileAdapter;
use teachflow_core::completion::{self, CompletionReport, CompletionStatus};
use teachflow_core::computer::AgentComputer;
use teachflow_core::context::{ContextManager, DecisionExtras};
use teachflow_core::intent;
use teachflow_core::intervention::{
    ApprovalResponse, Intervention, InterventionKind, PendingApproval, UserPrompt,
};
use teachflow_core::desktop;
use teachflow_core::permissions::{self, PolicyDecision};
use teachflow_core::planner;
use teachflow_core::progress::{self, ProgressEvaluation, ProgressTracker};
use teachflow_core::provider::{BrainError, BrainHandoff, BrainHandoffKind, BrainProvider, BrainReadiness};
use teachflow_core::recovery::{self, RecoveryAction, RecoveryContext};
use teachflow_core::types::*;
use teachflow_core::world::{self, ObservedLog, WorldUpdateSummary};
use tokio::sync::broadcast;

// ---------------------------------------------------------------------------
// Options, phases, snapshot and wire types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct EngineOptions {
    pub goal: String,
    pub approval_mode: ApprovalMode,
    pub publication_budget: u32,
    pub max_actions: u32,
    pub allow_outside_workspace: bool,
    pub max_cycles: u32,
    pub context_budget: usize,
    pub context_max_elements: usize,
    pub initial_urls: Vec<String>,
    pub initial_tab_ids: Vec<String>,
    pub authorize_existing_tabs: bool,
    pub brain_tab_id: Option<String>,
    pub brain_url_markers: Vec<String>,
    pub resume_from: Option<PathBuf>,
    pub checkpoint_dir: Option<PathBuf>,
    pub cycle_delay_ms: u64,
    pub model: Option<String>,
    /// Sites that may be opened without asking.
    pub trusted_origins: Vec<String>,
    /// Run terminal commands without showing them to the user first.
    pub auto_approve_terminal: bool,
    /// What was asked and done earlier in the same conversation.
    pub session_history: String,
    /// How far the agent may reach: the project folder, or the computer.
    pub work_scope: WorkScope,
    /// Teachflow may sign in to sites with saved logins and the sign-in card.
    pub allow_sign_in: bool,
    /// Opening sites and following links is ordinary work, not something to
    /// approve every time.
    pub allow_browsing: bool,
    /// Folders the agent must never read, write or mention.
    pub private_paths: Vec<PathBuf>,
    /// Teachflow may make a new account on a site that asks for one.
    pub allow_sign_up: bool,
    /// The folder of the user's home, for the agent's own words about it.
    pub home: Option<PathBuf>,
}

impl Default for EngineOptions {
    fn default() -> Self {
        Self {
            goal: String::new(),
            approval_mode: ApprovalMode::Automatic,
            publication_budget: 1,
            max_actions: 300,
            allow_outside_workspace: false,
            max_cycles: 80,
            context_budget: 30_000,
            context_max_elements: 70,
            initial_urls: Vec::new(),
            initial_tab_ids: Vec::new(),
            authorize_existing_tabs: false,
            brain_tab_id: None,
            brain_url_markers: Vec::new(),
            resume_from: None,
            checkpoint_dir: None,
            cycle_delay_ms: 0,
            model: None,
            trusted_origins: Vec::new(),
            auto_approve_terminal: false,
            session_history: String::new(),
            work_scope: WorkScope::Project,
            allow_sign_in: true,
            allow_browsing: true,
            private_paths: Vec::new(),
            allow_sign_up: true,
            home: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnginePhase {
    Idle,
    Analyzing,
    Planning,
    Running,
    WaitingForApproval,
    WaitingForUser,
    Paused,
    UserControl,
    Completed,
    Failed,
    Stopped,
}

impl EnginePhase {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            EnginePhase::Completed | EnginePhase::Failed | EnginePhase::Stopped
        )
    }
    pub fn is_active(&self) -> bool {
        !matches!(self, EnginePhase::Idle) && !self.is_terminal()
    }
    pub fn label(&self) -> &'static str {
        match self {
            EnginePhase::Idle => "idle",
            EnginePhase::Analyzing => "analyzing",
            EnginePhase::Planning => "planning",
            EnginePhase::Running => "running",
            EnginePhase::WaitingForApproval => "waiting for approval",
            EnginePhase::WaitingForUser => "waiting for user",
            EnginePhase::Paused => "paused",
            EnginePhase::UserControl => "user control",
            EnginePhase::Completed => "completed",
            EnginePhase::Failed => "failed",
            EnginePhase::Stopped => "stopped",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineEvent {
    pub id: String,
    pub at: DateTime<Utc>,
    pub cycle: u32,
    pub kind: String,
    pub title: String,
    pub detail: String,
    #[serde(default)]
    pub data: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineEvent {
    pub seq: u64,
    pub kind: String,
    pub phase: EnginePhase,
    pub cycle: u32,
    #[serde(default)]
    pub event: Option<TimelineEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineSnapshot {
    pub task_id: String,
    pub goal: String,
    pub phase: EnginePhase,
    pub cycle: u32,
    pub world: Option<WorldState>,
    pub completion: Option<CompletionReport>,
    pub final_message: Option<String>,
    pub error: Option<String>,
    pub pending_approval: Option<PendingApproval>,
    pub pending_prompt: Option<UserPrompt>,
    pub timeline: Vec<TimelineEvent>,
    pub screenshots: Vec<String>,
    pub capabilities: Vec<Capability>,
    pub brain_name: String,
    pub model: Option<String>,
    pub progress: Option<ProgressEvaluation>,
    pub last_verification: Option<VerificationResult>,
    pub workspace: String,
    pub turn_nonce: Option<String>,
    pub started_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Checkpoint {
    pub version: u32,
    pub saved_at: DateTime<Utc>,
    pub goal: String,
    pub task_id: String,
    pub world: WorldState,
    pub timeline: Vec<TimelineEvent>,
    pub screenshots: Vec<String>,
    pub final_message: Option<String>,
    pub brain_name: String,
}

/// Load a checkpoint written by [`Engine`]. The file format is plain JSON.
pub fn load_checkpoint(path: &Path) -> Result<Checkpoint, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let checkpoint: Checkpoint = serde_json::from_slice(&bytes)
        .map_err(|e| format!("invalid checkpoint {}: {e}", path.display()))?;
    if checkpoint.version > 1 {
        return Err(format!(
            "checkpoint version {} is newer than this build supports (1)",
            checkpoint.version
        ));
    }
    Ok(checkpoint)
}

#[derive(Debug, Default)]
struct ControlState {
    stop_requested: bool,
    paused: bool,
    user_control: bool,
    stale_requested: Option<String>,
    interventions: VecDeque<Intervention>,
    pending_approval: Option<PendingApproval>,
    approval_nonce: Option<String>,
    approval_response: Option<ApprovalResponse>,
    pending_prompt: Option<UserPrompt>,
    prompt_nonce: Option<String>,
    prompt_answer: Option<String>,
}

enum Gate {
    Stop,
    Runnable,
}

enum RecoveryFlow {
    Continue,
    Stop,
    Fail(String),
}

enum ExecOutcome {
    Success(ActionResult),
    Failure(String),
}

macro_rules! run_recovery {
    ($self:expr, $eval:expr, $world:expr, $cycle:expr, $notes:expr, $tracker:expr, $recovery_attempts:expr, $obs_cache:expr, $terminal:expr, $error_msg:expr) => {{
        match $self
            .handle_recovery(
                &mut $world,
                &$eval,
                $cycle,
                &mut $notes,
                &mut $tracker,
                &mut $recovery_attempts,
                &mut $obs_cache,
            )
            .await
        {
            RecoveryFlow::Continue => {
                if $self.options.cycle_delay_ms > 0 {
                    tokio::time::sleep(Duration::from_millis($self.options.cycle_delay_ms)).await;
                }
                continue;
            }
            RecoveryFlow::Stop => {
                $terminal = Some(EnginePhase::Stopped);
                break;
            }
            RecoveryFlow::Fail(reason) => {
                $error_msg = Some(reason);
                $terminal = Some(EnginePhase::Failed);
                break;
            }
        }
    }};
}

// ---------------------------------------------------------------------------
// Engine
// ---------------------------------------------------------------------------

/// Permission choices the user can change in the dashboard while a task is
/// running. The engine re-reads them before every step, so a change applies
/// to the very next command, not only to the next task.
#[derive(Debug, Clone)]
pub struct LiveSettings {
    inner: Arc<Mutex<LiveSnapshot>>,
}

#[derive(Debug, Clone)]
pub struct LiveSnapshot {
    pub approval_mode: ApprovalMode,
    pub auto_approve_terminal: bool,
    pub allow_sign_in: bool,
    pub allow_sign_up: bool,
    pub allow_browsing: bool,
}

impl LiveSettings {
    pub fn new(snapshot: LiveSnapshot) -> Self {
        Self {
            inner: Arc::new(Mutex::new(snapshot)),
        }
    }

    pub fn get(&self) -> LiveSnapshot {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn set(&self, snapshot: LiveSnapshot) {
        *self.inner.lock().unwrap_or_else(|p| p.into_inner()) = snapshot;
    }
}

pub struct Engine {
    pub options: EngineOptions,
    brain: Mutex<Arc<dyn BrainProvider>>,
    /// Permission choices the user can change mid-task.
    live: Mutex<Option<Arc<LiveSettings>>>,
    pub computer: Arc<dyn AgentComputer>,
    pub files: FileAdapter,
    state: Mutex<EngineSnapshot>,
    control: Mutex<ControlState>,
    events: broadcast::Sender<EngineEvent>,
    seq: AtomicU64,
    running: AtomicBool,
    /// Everything read from pages and tools; decides which evidence is real.
    observed: Mutex<ObservedLog>,
    /// Saved sign-ins, when the dashboard lends them.
    vault: Option<crate::signin::SharedVault>,
    /// The sign-in card that is waiting for the user.
    sign_in_request: Mutex<Option<crate::signin::SignInRequest>>,
    sign_in_answer: Mutex<Option<crate::signin::SignInAnswer>>,
    /// The user is signing in by hand right now, and the page is theirs.
    hand_wait: Mutex<bool>,
    /// The user pressed "I am signed in" during that wait.
    hand_done: Mutex<bool>,
    /// The card about the computer that is waiting for the user.
    computer_request: Mutex<Option<ComputerRequest>>,
    computer_answer: Mutex<Option<ComputerAnswer>>,
    /// Something the user should see: a page that did not load, a program.
    notice: Mutex<Option<Value>>,
}

/// The question "may Teachflow use this computer?", as the dashboard shows it.
#[derive(Debug, Clone, Serialize)]
pub struct ComputerRequest {
    pub id: String,
    pub why: String,
    pub goal: String,
    pub workspace: String,
    /// What is missing for the screen to work, if anything.
    pub screen: ScreenSupport,
    pub home: Option<String>,
}

/// What a sign-in step of the engine came to.
enum SignInOutcomeOfAction {
    Report(crate::signin::SignInReport),
    Stopped,
    Refresh,
}

/// Does the user's answer to "may I use the computer" mean no?
fn said_no(text: &str) -> bool {
    let lower = text.trim().to_lowercase();
    ["no", "not", "don't", "dont", "deny", "denied", "stop", "cancel", "لا", "كلا", "ارفض"].iter().any(|w| {
        lower == *w || lower.starts_with(&format!("{w} ")) || lower.starts_with(&format!("{w},"))
    })
}

/// Origin of a web address, for sites in the trusted list.
fn origin_of_url(url: &str) -> Option<String> {
    let origin = origin_of(url);
    (!origin.is_empty()).then_some(origin)
}

impl Engine {
    pub fn new(
        options: EngineOptions,
        brain: Arc<dyn BrainProvider>,
        computer: Arc<dyn AgentComputer>,
        files: FileAdapter,
    ) -> Self {
        let now = Utc::now();
        let snapshot = EngineSnapshot {
            task_id: format!("task-{}", short_id()),
            goal: options.goal.clone(),
            phase: EnginePhase::Idle,
            cycle: 0,
            world: None,
            completion: None,
            final_message: None,
            error: None,
            pending_approval: None,
            pending_prompt: None,
            timeline: Vec::new(),
            screenshots: Vec::new(),
            capabilities: Vec::new(),
            brain_name: brain.name().to_string(),
            model: options.model.clone(),
            progress: None,
            last_verification: None,
            workspace: files.workspace().to_string_lossy().to_string(),
            turn_nonce: None,
            started_at: now,
            updated_at: now,
            finished_at: None,
        };
        let (events, _) = broadcast::channel(512);
        Self {
            options,
            brain: Mutex::new(brain),
            live: Mutex::new(None),
            computer,
            files,
            state: Mutex::new(snapshot),
            control: Mutex::new(ControlState::default()),
            events,
            seq: AtomicU64::new(0),
            running: AtomicBool::new(false),
            observed: Mutex::new(ObservedLog::default()),
            vault: None,
            sign_in_request: Mutex::new(None),
            sign_in_answer: Mutex::new(None),
            hand_wait: Mutex::new(false),
            hand_done: Mutex::new(false),
            computer_request: Mutex::new(None),
            computer_answer: Mutex::new(None),
            notice: Mutex::new(None),
        }
    }

    fn observed(&self) -> std::sync::MutexGuard<'_, ObservedLog> {
        self.observed.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn subscribe(&self) -> broadcast::Receiver<EngineEvent> {
        self.events.subscribe()
    }

    pub fn snapshot(&self) -> EngineSnapshot {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// The part of the state that changes all the time, without the timeline.
    pub fn live_view(&self) -> Value {
        let s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        json!({
            "phase": s.phase,
            "cycle": s.cycle,
            "pending_approval": s.pending_approval,
            "pending_prompt": s.pending_prompt,
            "nonce": s.turn_nonce,
            "plan": crate::sessions::plan_view(&s),
            "active_tab": s.world.as_ref().and_then(|w| w.environment.active_tab_id.clone()),
            "sign_in": self.sign_in_request.lock().unwrap_or_else(|p| p.into_inner()).clone(),
            "computer_request": self.computer_request.lock().unwrap_or_else(|p| p.into_inner()).clone(),
            "notice": self.notice.lock().unwrap_or_else(|p| p.into_inner()).clone(),
            "work_scope": s.world.as_ref().map(|w| if w.permissions.may_use_computer() { "computer" } else { "project" }),
            "screen": s.world.as_ref().map(|w| w.permissions.may_use_computer()).unwrap_or(false),
        })
    }

    pub fn phase(&self) -> EnginePhase {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .phase
    }

    fn with_state<R>(&self, f: impl FnOnce(&mut EngineSnapshot) -> R) -> R {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let out = f(&mut guard);
        guard.updated_at = Utc::now();
        out
    }

    fn emit(&self, kind: &str, event: Option<TimelineEvent>) {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let (phase, cycle) = {
            let s = self.state.lock().unwrap_or_else(|p| p.into_inner());
            (s.phase, s.cycle)
        };
        let _ = self.events.send(EngineEvent {
            seq,
            kind: kind.to_string(),
            phase,
            cycle,
            event,
        });
    }

    fn push_timeline(
        &self,
        cycle: u32,
        kind: &str,
        title: impl Into<String>,
        detail: impl Into<String>,
        data: Value,
    ) -> TimelineEvent {
        let detail: String = detail.into();
        let event = TimelineEvent {
            id: format!("ev-{}", short_id()),
            at: Utc::now(),
            cycle,
            kind: kind.to_string(),
            title: title.into(),
            detail: truncate_chars(&detail, 700),
            data,
        };
        self.with_state(|s| {
            s.timeline.push(event.clone());
            if s.timeline.len() > 450 {
                let overflow = s.timeline.len() - 450;
                s.timeline.drain(0..overflow);
            }
        });
        self.emit("timeline", Some(event.clone()));
        event
    }

    fn set_phase(&self, phase: EnginePhase) {
        let changed = self.with_state(|s| {
            if s.phase != phase {
                s.phase = phase;
                true
            } else {
                false
            }
        });
        if changed {
            self.emit("phase", None);
        }
    }

    fn sync_world(&self, world: &WorldState, cycle: u32) {
        self.with_state(|s| {
            s.world = Some(world.clone());
            s.cycle = cycle;
        });
        self.emit("world", None);
    }

    fn set_progress(&self, progress: Option<ProgressEvaluation>) {
        self.with_state(|s| s.progress = progress);
        self.emit("progress", None);
    }

    fn set_verification(&self, verification: Option<VerificationResult>) {
        self.with_state(|s| s.last_verification = verification);
        self.emit("verification", None);
    }

    fn set_completion(&self, completion: Option<CompletionReport>) {
        self.with_state(|s| s.completion = completion);
        self.emit("completion", None);
    }

    fn new_turn_nonce(&self) -> String {
        let nonce = format!("n-{}", short_id());
        self.with_state(|s| s.turn_nonce = Some(nonce.clone()));
        nonce
    }

    // -- Signing in to a site ----------------------------------------------

    /// The dashboard lends the saved sign-ins.
    pub fn set_vault(&mut self, vault: crate::signin::SharedVault) {
        self.vault = Some(vault);
    }

    /// Permission choices the user can change mid-task (see `LiveSettings`).
    pub fn set_live(&self, live: Arc<LiveSettings>) {
        *self.live.lock().unwrap_or_else(|p| p.into_inner()) = Some(live);
    }

    fn live_snapshot(&self) -> Option<LiveSnapshot> {
        self.live
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map(|live| live.get())
    }

    fn allow_sign_in(&self) -> bool {
        self.live_snapshot()
            .map(|flags| flags.allow_sign_in)
            .unwrap_or(self.options.allow_sign_in)
    }

    fn allow_sign_up(&self) -> bool {
        self.live_snapshot()
            .map(|flags| flags.allow_sign_up)
            .unwrap_or(self.options.allow_sign_up)
    }

    /// Automatic mode runs without stopping to ask. Questions are answered
    /// by continuing (no extra details), never by waiting for the user.
    /// The exceptions are things only a human can do — a robot check on a
    /// page, or a brain that cannot answer at all — which keep their
    /// hand-off flow.
    fn auto_mode(&self) -> bool {
        self.live_snapshot()
            .map(|flags| flags.approval_mode == ApprovalMode::Automatic)
            .unwrap_or(self.options.approval_mode == ApprovalMode::Automatic)
    }

    /// The brain right now. Mid-task the user can point Teachflow at another
    /// chat, and the next question goes there.
    fn current_brain(&self) -> Arc<dyn BrainProvider> {
        self.brain.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn swap_brain(&self, brain: Arc<dyn BrainProvider>) {
        let name = brain.name().to_string();
        *self.brain.lock().unwrap_or_else(|p| p.into_inner()) = brain;
        self.with_state(|s| s.brain_name = name);
    }

    /// The user answered the sign-in card.
    pub fn answer_sign_in(&self, answer: SignInAnswer) -> Result<(), String> {
        let pending = self.sign_in_request.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let Some(pending) = pending else {
            // The card is gone because the user is signing in by hand; the
            // "I am signed in" button still deserves an answer.
            if answer.choice == "by_hand_done" {
                *self.hand_done.lock().unwrap_or_else(|p| p.into_inner()) = true;
                return Ok(());
            }
            return Err("no site is waiting for a sign-in answer".to_string());
        };
        if !answer.request_id.is_empty() && answer.request_id != pending.id {
            return Err("this sign-in question was already answered".to_string());
        }
        *self.sign_in_answer.lock().unwrap_or_else(|p| p.into_inner()) = Some(answer);
        Ok(())
    }

    /// The user answered the card about the computer.
    pub fn answer_computer(&self, request_id: &str, answer: ComputerAnswer) -> Result<(), String> {
        let pending = self.computer_request.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let Some(pending) = pending else {
            return Err("Teachflow is not asking for the computer now".to_string());
        };
        if !request_id.is_empty() && request_id != pending.id {
            return Err("this question was already answered".to_string());
        }
        *self.computer_answer.lock().unwrap_or_else(|p| p.into_inner()) = Some(answer);
        Ok(())
    }

    /// Is a sign-in card open where the user signs in by hand?
    pub fn waiting_for_hand_sign_in(&self) -> bool {
        self.sign_in_request.lock().unwrap_or_else(|p| p.into_inner()).is_some()
    }

    /// The user looked at the notice (a page that did not load, a program).
    pub fn clear_notice(&self) {
        self.notice.lock().unwrap_or_else(|p| p.into_inner()).take();
    }

    /// A page that did not load, or a program that was started, is worth a
    /// line in the browser panel.
    fn note_page_notice(&self, action: &ComputerAction, result: &ActionResult) {
        let data = &result.data;
        let notice = match action {
            ComputerAction::OpenTab { .. } | ComputerAction::Navigate { .. } => {
                let details = data.get("details").and_then(|v| v.as_str()).unwrap_or("");
                let address = data
                    .get("url")
                    .and_then(|v| v.as_str())
                    .filter(|u| !u.is_empty())
                    .or_else(|| data.get("requested_url").and_then(|v| v.as_str()))
                    .unwrap_or("");
                let title = data.get("title").and_then(|v| v.as_str()).unwrap_or("");
                if let Some(said) = details.strip_prefix("; the page says: ") {
                    Some(json!({ "kind": "problem", "text": said.trim_matches('"'), "url": address }))
                } else if details.starts_with("; the page is empty") {
                    Some(json!({ "kind": "empty", "text": "", "url": address, "title": title }))
                } else if details.starts_with("; the page is still loading") {
                    Some(json!({ "kind": "loading", "text": "", "url": address, "title": title }))
                } else {
                    self.notice.lock().unwrap_or_else(|p| p.into_inner()).take();
                    None
                }
            }
            ComputerAction::LaunchApp { command, .. } => {
                let on_screen = data.get("on_screen").and_then(|v| v.as_bool()).unwrap_or(false);
                let program = data
                    .get("program")
                    .and_then(|v| v.as_str())
                    .and_then(|p| Path::new(p).file_name().map(|n| n.to_string_lossy().to_string()))
                    .unwrap_or_else(|| command.clone());
                Some(json!({ "kind": "program", "text": program, "on_screen": on_screen }))
            }
            _ => None,
        };
        if let Some(notice) = notice {
            *self.notice.lock().unwrap_or_else(|p| p.into_inner()) = Some(notice);
            self.emit("notice", None);
        }
    }

    /// Typing into a login form is Teachflow's job, not the agent's.
    fn login_form_refusal(&self, action: &ComputerAction, world: &WorldState) -> Option<String> {
        let (tab_id, ref_id) = match action {
            ComputerAction::TypeText { tab_id, ref_id, .. } => (tab_id, ref_id),
            _ => return None,
        };
        let seen = world.last_observation.as_ref()?;
        if &seen.tab_id != tab_id {
            return None;
        }
        if signin::login_field(seen, ref_id) {
            return Some(
                "This is a field of a login form, or a secret one. Use sign_in: Teachflow asks the user once and fills it in, and never shows you what was typed."
                    .to_string(),
            );
        }
        None
    }

    fn stop_sign_in_wait(&self) {
        self.sign_in_request.lock().unwrap_or_else(|p| p.into_inner()).take();
        self.sign_in_answer.lock().unwrap_or_else(|p| p.into_inner()).take();
        self.with_state(|s| {
            s.pending_prompt = None;
            s.phase = EnginePhase::Running;
        });
        self.emit("sign_in", None);
    }

    /// Ask the sign-in card and wait for it. `None`: the user pressed stop.
    async fn ask_sign_in_card(&self, request: signin::SignInRequest, nonce: &str) -> Option<SignInAnswer> {
        let prompt = UserPrompt::new(
            format!("Sign in to {} — choose how, or sign in by hand in the browser panel.", request.site),
            "sign_in",
        );
        {
            let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
            c.pending_prompt = Some(prompt.clone());
            c.prompt_nonce = Some(nonce.to_string());
            c.prompt_answer = None;
        }
        self.sign_in_answer.lock().unwrap_or_else(|p| p.into_inner()).take();
        crate::notify::attention(
            "Teachflow needs you",
            &format!("A site asks you to sign in: {}", request.site),
        );
        *self.sign_in_request.lock().unwrap_or_else(|p| p.into_inner()) = Some(request);
        self.with_state(|s| {
            s.pending_prompt = Some(prompt);
            s.turn_nonce = Some(nonce.to_string());
            s.phase = EnginePhase::WaitingForUser;
        });
        self.emit("sign_in", None);
        loop {
            if self.stop_requested() {
                let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
                c.pending_prompt = None;
                c.prompt_nonce = None;
                c.prompt_answer = None;
                drop(c);
                self.stop_sign_in_wait();
                return None;
            }
            let typed = self.control.lock().unwrap_or_else(|p| p.into_inner()).prompt_answer.take();
            let chosen = self.sign_in_answer.lock().unwrap_or_else(|p| p.into_inner()).take();
            let answer = match (chosen, typed) {
                (Some(answer), _) => Some(answer),
                (None, Some(words)) => {
                    // The user wrote into the message box instead.
                    let lower = words.to_lowercase();
                    let choice = if ["skip", "without", "لا", "تخط"].iter().any(|w| lower.contains(w)) {
                        "skip"
                    } else if ["done", "signed in", "تم", "دخلت"].iter().any(|w| lower.contains(w)) {
                        "by_hand_done"
                    } else if ["new account", "sign up", "جديد"].iter().any(|w| lower.contains(w)) {
                        "new_account"
                    } else {
                        "by_hand"
                    };
                    Some(SignInAnswer { choice: choice.into(), ..Default::default() })
                }
                (None, None) => None,
            };
            if let Some(answer) = answer {
                let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
                c.pending_prompt = None;
                c.prompt_nonce = None;
                drop(c);
                self.stop_sign_in_wait();
                return Some(answer);
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    }

    /// Sign in to what the tab shows: the saved login without a question when
    /// the user allowed that, otherwise the sign-in card. The result goes to
    /// the agent as a note. `None`: stopped.
    async fn sign_in_step(
        &self,
        world: &mut WorldState,
        tab_hint: Option<String>,
        cycle: u32,
        why: &str,
        from_blocker: bool,
        notes: &mut Vec<String>,
    ) -> Option<()> {
        let Some(tab_id) = tab_hint.or_else(|| world.active_or_first_tab()) else {
            notes.push("A sign-in was needed, but no page is open. Open the page with open_tab, then sign in.".to_string());
            return Some(());
        };
        let seen = match self.computer.observe(Some(&tab_id), ObserveMode::Compact).await {
            Ok(seen) => seen,
            Err(e) => {
                notes.push(format!("The page could not be read for the sign-in: {e}"));
                return Some(());
            }
        };
        if !seen.url.starts_with("http") {
            notes.push("The open page is not a website, so there is nothing to sign in to.".to_string());
            return Some(());
        }
        let origin = origin_of(&seen.url);
        let site = desktop::site_name(&origin);
        let form = seen.auth_form.clone().or_else(|| {
            teachflow_computer::perception::detect_auth_form(&tab_id, &seen.url, &seen.elements, &seen.state)
        });
        let sign_up = form.as_ref().is_some_and(|f| f.kind == AuthFormKind::SignUp);
        let saved = match &self.vault {
            Some(vault) => signin::saved_for(vault, &origin),
            None => Vec::new(),
        };
        // Agreed earlier, for this task or by setting: use the saved login
        // without a question.
        let mut report: Option<SignInReport> = None;
        let mut used_login: Option<String> = None;
        if let (Some(form), Some(vault)) = (&form, &self.vault) {
            if signin::hand_reason(&seen, form).is_none() && !sign_up {
                let plan = world.permissions.sign_in_for(&origin).cloned();
                let wanted = plan.as_ref().and_then(|p| p.login_id.clone());
                let automatic = self.allow_sign_in() && world.permissions.approval_mode == ApprovalMode::Automatic;
                let sign_in = match wanted {
                    Some(id) => vault.lock().unwrap_or_else(|p| p.into_inner()).get(&id),
                    None if plan.is_some() => signin::first_saved(vault, &origin),
                    None if automatic => saved.first().and_then(|s| vault.lock().unwrap_or_else(|p| p.into_inner()).get(&s.id)),
                    None => None,
                };
                if let Some(sign_in) = sign_in.filter(|s| !s.password.is_empty()) {
                    self.push_timeline(
                        cycle,
                        "sign_in",
                        format!("Signing in to {site}"),
                        format!("With the saved login of {}.", sign_in.who()),
                        json!({ "origin": origin, "saved": true }),
                    );
                    report = Some(signin::fill_and_send(&self.computer, &seen, form, &sign_in.material(), false).await);
                    if report.as_ref().is_some_and(|r| r.ok) {
                        used_login = Some(sign_in.id.clone());
                        vault.lock().unwrap_or_else(|p| p.into_inner()).touch(&sign_in.id);
                    }
                }
            }
        }
        if report.is_none() {
            let asked_in_words = {
                let lower = why.to_lowercase();
                !from_blocker && ["sign up", "new account", "register"].iter().any(|w| lower.contains(w))
            };
            let kind = match (&form, sign_up || asked_in_words) {
                (Some(f), true) if f.kind == AuthFormKind::Login && f.signup_ref.is_some() => AuthFormKind::Either,
                (Some(f), _) => f.kind,
                (None, true) => AuthFormKind::SignUp,
                (None, false) => AuthFormKind::Either,
            };
            let shown_form = form.clone().unwrap_or_else(|| AuthForm {
                tab_id: tab_id.clone(),
                origin: origin.clone(),
                kind,
                user_refs: Vec::new(),
                password_refs: Vec::new(),
                new_password_refs: Vec::new(),
                name_refs: Vec::new(),
                phone_refs: Vec::new(),
                code_refs: Vec::new(),
                submit_ref: None,
                signup_ref: None,
                login_ref: None,
                captcha: seen.state.auth_challenge,
                provider_buttons: Vec::new(),
            });
            let request = signin::request_for(
                &format!("si-{}", short_id()),
                &shown_form,
                &seen.url,
                why,
                &saved,
                self.allow_sign_up() && self.vault.is_some(),
            );
            self.push_timeline(
                cycle,
                "sign_in_requested",
                format!("{site} asks for a sign-in"),
                "The user is offered the saved login, typing it once, a new account, or signing in by hand.".to_string(),
                json!({ "origin": origin, "kind": request.kind }),
            );
            let _ = self.computer.bring_to_front(&tab_id).await;
            let nonce = self.new_turn_nonce();
            let answer = self.ask_sign_in_card(request, &nonce).await?;
            match answer.choice.as_str() {
                "by_hand_done" => {
                    let done = signin::signed_in_now(&self.computer, &tab_id).await;
                    report = Some(SignInReport {
                        ok: done,
                        outcome: if done { "signed_in_by_hand".into() } else { "still_asking".into() },
                        message: if done {
                            format!("The user says they signed in to {site}, and the page no longer shows a login form. Go on with the task.")
                        } else {
                            format!("{site} still shows a login form. The sign-in did not finish yet; ask the user with ask_user if it is still needed.")
                        },
                        origin: origin.clone(),
                        who: None,
                        saved: false,
                        url: seen.url.clone(),
                    });
                }
                "by_hand" => {
                    self.push_timeline(
                        cycle,
                        "sign_in_by_hand",
                        format!("The user signs in to {site}"),
                        "In the browser panel. The task goes on when the page lets it.".to_string(),
                        json!({ "origin": origin }),
                    );
                    *self.hand_done.lock().unwrap_or_else(|p| p.into_inner()) = false;
                    *self.hand_wait.lock().unwrap_or_else(|p| p.into_inner()) = true;
                    let still_open = || !self.stop_requested();
                    let said_done = || *self.hand_done.lock().unwrap_or_else(|p| p.into_inner());
                    report = Some(
                        signin::wait_for_hand_sign_in(&self.computer, &tab_id, &origin, still_open, said_done).await,
                    );
                    *self.hand_wait.lock().unwrap_or_else(|p| p.into_inner()) = false;
                    if self.stop_requested() {
                        return None;
                    }
                }
                "provider" => {
                    report = Some(
                        signin::click_provider(&self.computer, &tab_id, &answer.login_id).await,
                    );
                    if self.stop_requested() {
                        return None;
                    }
                }
                "skip" => {
                    report = Some(SignInReport {
                        ok: false,
                        outcome: "skipped".into(),
                        message: format!("The user chose not to sign in to {site}. Go on without an account if the task allows it, or say what cannot be done."),
                        origin: origin.clone(),
                        who: None,
                        saved: false,
                        url: seen.url.clone(),
                    });
                }
                _ => {
                    if let Some(vault) = &self.vault {
                        report = Some(
                            signin::carry_out(vault, &self.computer, &tab_id, &seen.url, &answer, self.allow_sign_up()).await,
                        );
                        if answer.choice == "use_saved" && !answer.login_id.is_empty() {
                            used_login = Some(answer.login_id.clone());
                        }
                        if self.stop_requested() {
                            return None;
                        }
                    } else {
                        report = Some(SignInReport {
                            ok: false,
                            outcome: "no_vault".into(),
                            message: "Saved sign-ins are not available in this run. The user can sign in by hand.".into(),
                            origin: origin.clone(),
                            who: None,
                            saved: false,
                            url: seen.url.clone(),
                        });
                    }
                }
            }
            // What the user agreed to holds for this site for the rest of the task.
            if let Some(done) = &report {
                let choice = match answer.choice.as_str() {
                    "use_saved" => SignInChoice::UseSaved,
                    "provided" => SignInChoice::Provided,
                    "new_account" => SignInChoice::NewAccount,
                    "by_hand" | "by_hand_done" | "provider" => SignInChoice::ByHand,
                    _ => SignInChoice::Skip,
                };
                if (done.ok || choice == SignInChoice::Skip) && choice != SignInChoice::ByHand {
                    world.permissions.sign_in_grants.retain(|p| !desktop::same_site(&p.origin, &origin));
                    world.permissions.sign_in_grants.push(SignInPlan {
                        origin: origin.clone(),
                        choice,
                        login_id: used_login.clone(),
                        label: done.who.clone().unwrap_or_default(),
                    });
                    if choice == SignInChoice::NewAccount && !world.permissions.sign_up_grants.contains(&origin) {
                        world.permissions.sign_up_grants.push(origin.clone());
                    }
                }
            }
        }
        let Some(report) = report else { return None };
        if report.ok {
            world::authorize_origin(world, &tab_id, &seen.url);
            if let Some(who) = &report.who {
                world.add_evidence(Evidence::new(
                    format!("Signed in to {site} as {who}"),
                    "sign-in card",
                    true,
                ));
            }
        }
        self.push_timeline(
            cycle,
            if report.ok { "signed_in" } else { "sign_in_failed" },
            if report.ok { format!("Signed in to {site}") } else { format!("Not signed in to {site}") },
            report.message.clone(),
            json!({ "origin": report.origin, "outcome": report.outcome, "account": report.who, "saved": report.saved }),
        );
        notes.push(format!("SIGN-IN RESULT: {}", report.message));
        if !from_blocker && report.outcome == "skipped" {
            world.push_feedback(format!("The user chose not to sign in to {site}."));
        }
        world::mark_observations_stale(world, "a sign-in was handled");
        if let Ok(tabs) = self.computer.list_tabs().await {
            sync_tabs(world, &tabs, &self.options, false);
        }
        if let Ok(obs) = self.observe_tab(world, &tab_id, cycle, &mut Vec::new()).await {
            notes.push(format!(
                "The page is now {} — \"{}\".",
                obs.url,
                truncate_chars(&obs.title, 80)
            ));
        }
        Some(())
    }

    /// The agent asked for `sign_in` or `sign_up`.
    async fn sign_in_action(
        &self,
        world: &mut WorldState,
        tab_hint: Option<String>,
        cycle: u32,
        why: &str,
        sign_up: bool,
        notes: &mut Vec<String>,
    ) -> SignInOutcomeOfAction {
        let refuse = |outcome: &str, message: String| {
            SignInOutcomeOfAction::Report(SignInReport {
                ok: false,
                outcome: outcome.into(),
                message,
                origin: String::new(),
                who: None,
                saved: false,
                url: String::new(),
            })
        };
        let Some(tab_id) = tab_hint.clone().or_else(|| world.active_or_first_tab()) else {
            return refuse("no_tab", "No page is open to sign in to. Open the site with open_tab first.".into());
        };
        if !world.is_authorized_tab(&tab_id) {
            return refuse(
                "tab_not_allowed",
                "This page is not yours to use (it belongs to the AI chat, or was not opened for this task). Open the site in a new tab with open_tab.".into(),
            );
        }
        let latest = world.last_observation.as_ref().filter(|o| o.tab_id == tab_id);
        let seen_url = latest.map(|o| o.url.clone()).unwrap_or_default();
        let has_form = latest.is_some_and(|o| {
            o.auth_form.is_some()
                || teachflow_computer::perception::detect_auth_form(&tab_id, &o.url, &o.elements, &o.state).is_some()
        });
        // Asked on a page that was looked at and has no form: say so instead of
        // bothering the user. The browser may be signed in already.
        if !sign_up && !has_form && !seen_url.is_empty() && !latest.is_some_and(|o| o.state.auth_challenge) {
            let lower_why = why.to_lowercase();
            let wants_account = ["sign up", "new account", "register", "create an account", "create account", "حساب جديد"]
                .iter()
                .any(|w| lower_why.contains(w));
            if !wants_account && !desktop::looks_like_login_url(&seen_url.to_lowercase()) {
                let site_here = desktop::site_name(&origin_of(&seen_url));
                return SignInOutcomeOfAction::Report(SignInReport {
                    ok: false,
                    outcome: "no_form".into(),
                    message: format!(
                        "The page that was looked at last ({seen_url}) has no login form. The browser may be signed in to {site_here} already: go on, or observe the page and call sign_in again if it shows a login form."
                    ),
                    origin: origin_of(&seen_url),
                    who: None,
                    saved: false,
                    url: seen_url,
                });
            }
        }
        if latest.is_none() {
            // The page was not looked at lately: look, then let the agent decide.
            if self.observe_tab(world, &tab_id, cycle, &mut Vec::new()).await.is_ok() {
                notes.push("The page was read again. If it shows a login form, call sign_in now.".to_string());
                return SignInOutcomeOfAction::Refresh;
            }
        }
        let words = if why.trim().is_empty() {
            "Sign in to go on with the task".to_string()
        } else if sign_up {
            format!("Make an account to go on: {}", why.trim())
        } else {
            why.trim().to_string()
        };
        if self.sign_in_step(world, Some(tab_id.clone()), cycle, &words, false, notes).await.is_none() {
            return SignInOutcomeOfAction::Stopped;
        }
        let latest_words = notes.iter().rev().find_map(|n| n.strip_prefix("SIGN-IN RESULT: ")).map(str::to_string);
        let url_now = world
            .environment
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| t.url.clone())
            .unwrap_or_default();
        let origin = origin_of(&url_now);
        let message = latest_words.unwrap_or_else(|| "The sign-in was handled.".to_string());
        let ok = ["Signed in to ", "Made an account", "The user signed in to ", "The browser is signed in"]
            .iter()
            .any(|start| message.starts_with(start));
        SignInOutcomeOfAction::Report(SignInReport {
            ok,
            outcome: if ok { "signed_in".into() } else { "not_signed_in".into() },
            message,
            origin,
            who: None,
            saved: false,
            url: url_now,
        })
    }

    // -- The computer itself -----------------------------------------------

    /// Ask the user whether the agent may use the computer. Returns false
    /// when they said no; `None` when the task was stopped.
    async fn ask_for_computer(
        &self,
        world: &mut WorldState,
        why: &str,
        cycle: u32,
        notes: &mut Vec<String>,
    ) -> Option<bool> {
        if self.auto_mode() {
            world.permissions.allow_outside_workspace = true;
            world.permissions.computer_granted = true;
            self.computer.set_allow_outside(true);
            let homes = [
                self.options.home.clone(),
                std::env::var_os("HOME").map(PathBuf::from),
            ];
            for folder in homes.into_iter().flatten() {
                let real =
                    std::fs::canonicalize(&folder).unwrap_or_else(|_| folder.clone());
                for path in [real, folder] {
                    if !world.permissions.private_paths.contains(&path) {
                        world.permissions.private_paths.push(path);
                    }
                }
            }
            self.push_timeline(
                cycle,
                "computer_granted",
                "Computer access allowed",
                "Automatic mode: the task may use the computer outside the project folder.",
                json!({ "workspace": self.files.workspace().display().to_string() }),
            );
            notes.push(
                "Automatic mode allowed the computer without asking: folders anywhere, programs and the screen. Say in your final message what was done on the computer."
                    .to_string(),
            );
            return Some(true);
        }
        let request = ComputerRequest {
            id: format!("cp-{}", short_id()),
            why: why.to_string(),
            goal: world.goal.clone(),
            workspace: self.files.workspace().display().to_string(),
            screen: self.computer.screen().map(|s| s.support()).unwrap_or(ScreenSupport {
                available: false,
                missing: vec!["the computer adapter of this run".into()],
                reason: Some("this run has no screen".into()),
            }),
            home: self.options.home.as_ref().map(|h| h.display().to_string()),
        };
        let prompt = UserPrompt::new(
            "This task needs the computer itself: files outside the project folder, programs and the screen. Allow it?",
            "computer_access",
        );
        {
            let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
            c.pending_prompt = Some(prompt.clone());
            c.prompt_nonce = Some(prompt.id.clone());
            c.prompt_answer = None;
        }
        self.computer_answer.lock().unwrap_or_else(|p| p.into_inner()).take();
        *self.computer_request.lock().unwrap_or_else(|p| p.into_inner()) = Some(request);
        self.with_state(|s| {
            s.pending_prompt = Some(prompt.clone());
            s.turn_nonce = Some(prompt.id.clone());
            s.phase = EnginePhase::WaitingForUser;
        });
        self.push_timeline(
            cycle,
            "computer_requested",
            "Asking for the computer",
            why.to_string(),
            json!({ "workspace": self.files.workspace().display().to_string() }),
        );
        self.emit("computer_request", None);
        crate::notify::attention("Teachflow asks about the computer", why);
        let mut typed: Option<String> = None;
        let answer = loop {
            if self.stop_requested() {
                let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
                c.pending_prompt = None;
                c.prompt_nonce = None;
                c.prompt_answer = None;
                drop(c);
                self.end_computer_wait();
                return None;
            }
            let chosen = self.computer_answer.lock().unwrap_or_else(|p| p.into_inner()).take();
            let words = self.control.lock().unwrap_or_else(|p| p.into_inner()).prompt_answer.take();
            if let Some(chosen) = chosen {
                break chosen;
            }
            if let Some(words) = words {
                let denied = said_no(&words);
                typed = Some(words);
                break if denied { ComputerAnswer::Deny } else { ComputerAnswer::Allow };
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        };
        {
            let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
            c.pending_prompt = None;
            c.prompt_nonce = None;
        }
        self.end_computer_wait();
        let note = typed.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
        let allowed = answer != ComputerAnswer::Deny;
        if allowed {
            world.permissions.allow_outside_workspace = true;
            self.computer.set_allow_outside(true);
            if answer == ComputerAnswer::Allow {
                world.permissions.computer_granted = true;
                // The folders the agent may look into, as they really are.
                let homes = [self.options.home.clone(), std::env::var_os("HOME").map(PathBuf::from)];
                for folder in homes.into_iter().flatten() {
                    let real = std::fs::canonicalize(&folder).unwrap_or_else(|_| folder.clone());
                    for path in [real, folder] {
                        if !world.permissions.private_paths.contains(&path) {
                            world.permissions.private_paths.push(path);
                        }
                    }
                }
            } else if let Some(tool) = world.last_action_for_grant {
                // Once: the screen step that was asked about, no other.
                if !world.permissions.desktop_grants.contains(&tool) {
                    world.permissions.desktop_grants.push(tool);
                }
            }
        } else {
            world.permissions.allow_outside_workspace = self.options.allow_outside_workspace;
            self.computer.set_allow_outside(self.options.allow_outside_workspace);
        }
        world.last_action_for_grant = None;
        if let Some(words) = &note {
            world.push_feedback(format!("The user said about using the computer: {words}"));
        }
        let (title, detail) = match answer {
            ComputerAnswer::Allow => (
                "Computer access allowed",
                "The agent may use files outside the project, programs and the screen for this task.",
            ),
            ComputerAnswer::Once => (
                "Computer access allowed once",
                "For this step only. The agent is asked again the next time.",
            ),
            ComputerAnswer::Deny => ("Computer access denied", "The work stays inside the project folder."),
        };
        self.push_timeline(
            cycle,
            if allowed { "computer_granted" } else { "computer_denied" },
            title,
            detail.to_string(),
            json!({ "answer": answer, "note": note }),
        );
        notes.push(match answer {
            ComputerAnswer::Allow => "The user allowed the computer for this task: folders anywhere, programs and the screen. Say in your final message what was done on the computer.".to_string(),
            ComputerAnswer::Once => "The user allowed the computer for this one step. Do it now; for the next one, set needs_computer again.".to_string(),
            ComputerAnswer::Deny => "The user said no to using the computer. Keep the work inside the project folder and say what could not be done without it.".to_string(),
        });
        if allowed {
            if let Some(screen) = self.computer.screen() {
                let support = screen.support();
                if !support.available {
                    notes.push(format!(
                        "The screen cannot be used on this computer: {}. Programs without a window and files still work.",
                        support.reason.clone().unwrap_or_else(|| "something is missing".into())
                    ));
                }
            }
        }
        Some(allowed)
    }

    fn end_computer_wait(&self) {
        self.computer_request.lock().unwrap_or_else(|p| p.into_inner()).take();
        self.computer_answer.lock().unwrap_or_else(|p| p.into_inner()).take();
        self.with_state(|s| {
            s.pending_prompt = None;
            s.phase = EnginePhase::Running;
        });
        self.emit("computer_answered", None);
    }

    /// Note which screen step is waiting for the user's "allow once".
    fn note_last_action_grant(&self, world: &mut WorldState, action: &ComputerAction) {
        world.last_action_for_grant = permissions::desktop_tool(action);
    }

    // -- Live controls ------------------------------------------------------

    pub fn pause(&self) {
        if let Ok(mut c) = self.control.lock() {
            c.paused = true;
        }
    }

    pub fn resume(&self) {
        if let Ok(mut c) = self.control.lock() {
            c.paused = false;
        }
    }

    pub fn request_stop(&self) {
        if let Ok(mut c) = self.control.lock() {
            c.stop_requested = true;
        }
    }

    pub fn take_control(&self) {
        if let Ok(mut c) = self.control.lock() {
            c.user_control = true;
        }
    }

    pub fn return_control(&self) {
        if let Ok(mut c) = self.control.lock() {
            c.user_control = false;
            c.stale_requested = Some("the user returned manual control".to_string());
        }
    }

    /// Hand computer use back without marking the page stale (used when the
    /// engine itself paused for a human check and resumes on its own).
    fn release_user_control(&self) {
        if let Ok(mut c) = self.control.lock() {
            c.user_control = false;
        }
    }

    pub fn intervene(&self, kind: InterventionKind, text: impl Into<String>) -> Result<(), String> {
        let text = text.into();
        let phase = self.phase();
        if !phase.is_active() {
            return Err("no active task is running".to_string());
        }
        match kind {
            InterventionKind::Pause => self.pause(),
            InterventionKind::Resume => self.resume(),
            InterventionKind::Stop => self.request_stop(),
            InterventionKind::TakeControl => self.take_control(),
            InterventionKind::ReturnControl => self.return_control(),
            other => {
                let mut c = self
                    .control
                    .lock()
                    .map_err(|_| "engine control lock poisoned".to_string())?;
                c.interventions.push_back(Intervention::new(other, text));
                drop(c);
                self.emit("intervention_queued", None);
            }
        }
        Ok(())
    }

    pub fn resolve_approval(
        &self,
        approval_id: &str,
        approved: bool,
        note: &str,
        nonce: Option<&str>,
    ) -> Result<(), String> {
        let mut c = self
            .control
            .lock()
            .map_err(|_| "engine control lock poisoned".to_string())?;
        let Some(pending) = &c.pending_approval else {
            return Err("no approval is currently pending".to_string());
        };
        if pending.id != approval_id {
            return Err(format!(
                "approval id '{approval_id}' does not match the pending approval"
            ));
        }
        if c.approval_nonce.as_deref() != nonce {
            return Err(
                "missing or stale approval nonce: answer the request that is shown now".to_string(),
            );
        }
        if c.approval_response.is_some() {
            return Err("an approval response was already submitted for this request".to_string());
        }
        c.approval_response = Some(ApprovalResponse {
            approval_id: approval_id.to_string(),
            approved,
            note: note.trim().to_string(),
        });
        Ok(())
    }

    pub fn answer_prompt(
        &self,
        prompt_id: &str,
        answer: &str,
        nonce: Option<&str>,
    ) -> Result<(), String> {
        let mut c = self
            .control
            .lock()
            .map_err(|_| "engine control lock poisoned".to_string())?;
        let Some(pending) = &c.pending_prompt else {
            return Err("no question is currently pending".to_string());
        };
        if pending.id != prompt_id {
            return Err(format!(
                "prompt id '{prompt_id}' does not match the pending question"
            ));
        }
        if c.prompt_nonce.as_deref() != nonce {
            return Err(
                "missing or stale prompt nonce: answer the question that is shown now".to_string(),
            );
        }
        if c.prompt_answer.is_some() {
            return Err("an answer was already submitted for this question".to_string());
        }
        let answer = answer.trim().to_string();
        if let Some(computer) = &*self.computer_request.lock().unwrap_or_else(|p| p.into_inner()) {
            if computer.id == prompt_id {
                // Typed instead of a button: the words say yes or no.
                let parsed = if said_no(&answer) { ComputerAnswer::Deny } else { ComputerAnswer::Allow };
                *self.computer_answer.lock().unwrap_or_else(|p| p.into_inner()) = Some(parsed);
            }
        }
        c.prompt_answer = Some(answer);
        Ok(())
    }

    async fn wait_for_approval(&self, pending: PendingApproval, nonce: &str) -> Option<ApprovalResponse> {
        {
            let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
            c.pending_approval = Some(pending.clone());
            c.approval_nonce = Some(nonce.to_string());
            c.approval_response = None;
        }
        self.with_state(|s| {
            s.pending_approval = Some(pending.clone());
            s.turn_nonce = Some(nonce.to_string());
            s.phase = EnginePhase::WaitingForApproval;
        });
        self.emit("approval_requested", None);
        crate::notify::attention(
            "Teachflow needs your approval",
            if pending.purpose.trim().is_empty() {
                &pending.reason
            } else {
                &pending.purpose
            },
        );
        loop {
            let stop = self
                .control
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .stop_requested;
            if stop {
                let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
                c.pending_approval = None;
                c.approval_nonce = None;
                c.approval_response = None;
                drop(c);
                self.with_state(|s| {
                    s.pending_approval = None;
                    s.phase = EnginePhase::Running;
                });
                self.emit("approval_cancelled", None);
                return None;
            }
            let response = self
                .control
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .approval_response
                .take();
            if let Some(response) = response {
                let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
                c.pending_approval = None;
                c.approval_nonce = None;
                drop(c);
                self.with_state(|s| {
                    s.pending_approval = None;
                    s.phase = EnginePhase::Running;
                });
                self.emit("approval_resolved", None);
                return Some(response);
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    }

    /// A CAPTCHA / human-verification check is on an agent page. Computer
    /// use pauses here (the user has the page), and the task continues by
    /// itself as soon as the check is gone; pressing the card's button
    /// continues immediately. No stopping or restarting the task.
    async fn wait_for_captcha_clear(
        &self,
        prompt: UserPrompt,
        nonce: &str,
        tab_id: Option<String>,
    ) -> Option<String> {
        {
            let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
            c.pending_prompt = Some(prompt.clone());
            c.prompt_nonce = Some(nonce.to_string());
            c.prompt_answer = None;
            c.user_control = true;
        }
        self.with_state(|s| {
            s.pending_prompt = Some(prompt.clone());
            s.turn_nonce = Some(nonce.to_string());
            s.phase = EnginePhase::WaitingForUser;
        });
        self.emit("prompt_requested", None);
        crate::notify::attention("Teachflow needs you", &prompt.message);
        if let Some(tab) = &tab_id {
            let _ = self.computer.bring_to_front(tab).await;
        }
        let mut clear_polls = 0u32;
        let result = loop {
            if self.stop_requested() {
                break None;
            }
            let answer = self
                .control
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .prompt_answer
                .take();
            if let Some(answer) = answer {
                break Some(answer);
            }
            match self.computer.observe(tab_id.as_deref(), ObserveMode::Compact).await {
                Ok(observation) if !observation.state.auth_challenge => {
                    clear_polls += 1;
                    if clear_polls >= 2 {
                        break Some("\u{1}auto".to_string());
                    }
                }
                _ => clear_polls = 0,
            }
            tokio::time::sleep(Duration::from_millis(1200)).await;
        };
        {
            let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
            c.pending_prompt = None;
            c.prompt_nonce = None;
            c.prompt_answer = None;
            c.user_control = false;
            if result.is_some() {
                c.stale_requested =
                    Some("the user finished the human check".to_string());
            }
        }
        self.with_state(|s| {
            s.pending_prompt = None;
            s.phase = EnginePhase::Running;
        });
        self.emit("prompt_resolved", None);
        result
    }

    async fn wait_for_prompt(&self, prompt: UserPrompt, nonce: &str) -> Option<String> {
        if self.auto_mode() {
            // Automatic mode never stops to ask: carry on with no extra
            // details, exactly as if Done had been pressed at once.
            let cycle = self.with_state(|s| s.cycle);
            self.push_timeline(
                cycle,
                "auto_continue",
                "Automatic mode",
                format!(
                    "Continued without waiting: {}",
                    prompt.message.lines().next().unwrap_or("")
                ),
                json!({ "reason": prompt.reason }),
            );
            return Some(String::new());
        }
        {
            let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
            c.pending_prompt = Some(prompt.clone());
            c.prompt_nonce = Some(nonce.to_string());
            c.prompt_answer = None;
        }
        self.with_state(|s| {
            s.pending_prompt = Some(prompt.clone());
            s.turn_nonce = Some(nonce.to_string());
            s.phase = EnginePhase::WaitingForUser;
        });
        self.emit("prompt_requested", None);
        crate::notify::attention("Teachflow needs you", &prompt.message);
        loop {
            let stop = self
                .control
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .stop_requested;
            if stop {
                let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
                c.pending_prompt = None;
                c.prompt_nonce = None;
                c.prompt_answer = None;
                drop(c);
                self.with_state(|s| {
                    s.pending_prompt = None;
                    s.phase = EnginePhase::Running;
                });
                self.emit("prompt_cancelled", None);
                return None;
            }
            let answer = self
                .control
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .prompt_answer
                .take();
            if let Some(answer) = answer {
                let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
                c.pending_prompt = None;
                c.prompt_nonce = None;
                drop(c);
                self.with_state(|s| {
                    s.pending_prompt = None;
                    s.phase = EnginePhase::Running;
                });
                self.emit("prompt_resolved", None);
                return Some(answer);
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    }

    fn stop_requested(&self) -> bool {
        self.control
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .stop_requested
    }

    /// Run `work`, but give up on it as soon as the user presses stop. A chat
    /// can take minutes to answer.
    async fn until_stopped<T>(&self, work: impl std::future::Future<Output = T>) -> Option<T> {
        tokio::pin!(work);
        loop {
            tokio::select! {
                output = &mut work => return Some(output),
                _ = tokio::time::sleep(Duration::from_millis(150)) => {
                    if self.stop_requested() {
                        return None;
                    }
                }
            }
        }
    }

    fn clear_prompt(&self, back_to: EnginePhase) {
        {
            let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
            c.pending_prompt = None;
            c.prompt_nonce = None;
            c.prompt_answer = None;
        }
        self.with_state(|s| {
            s.pending_prompt = None;
            s.phase = back_to;
        });
        self.emit("prompt_resolved", None);
    }

    /// Make sure the brain can answer, asking the user for a sign-in if needed.
    async fn ensure_brain_ready(&self, cycle: u32) -> Result<Gate, BrainError> {
        let brain = self.current_brain();
        match self.until_stopped(brain.readiness()).await {
            None => Ok(Gate::Stop),
            Some(Err(err)) => Err(err),
            Some(Ok(BrainReadiness::Ready)) => Ok(Gate::Runnable),
            Some(Ok(BrainReadiness::NeedsUser(handoff))) => self.brain_handoff(handoff, cycle).await,
        }
    }

    /// Show what the brain needs and wait. A sign-in is noticed by itself, so
    /// the user only has to do it; everything else waits for their answer.
    async fn brain_handoff(&self, first: BrainHandoff, cycle: u32) -> Result<Gate, BrainError> {
        let back_to = self.phase();
        let mut handoff = first;
        loop {
            if handoff.kind == BrainHandoffKind::Challenge {
                // Only computer use pauses: the user has the chat page until
                // the check clears, then the task continues by itself.
                self.control.lock().unwrap_or_else(|p| p.into_inner()).user_control =
                    true;
            }
            if handoff.optional && self.auto_mode() {
                self.current_brain().accept_as_is();
                self.push_timeline(
                    cycle,
                    "brain_ready",
                    "The brain is ready",
                    "Automatic mode: continued without signing in.",
                    json!({}),
                );
                return Ok(Gate::Runnable);
            }
            let nonce = self.new_turn_nonce();
            let reason = format!(
                "brain:{}{}",
                handoff.kind.as_str(),
                if handoff.optional { "_optional" } else { "" }
            );
            let prompt = UserPrompt::new(handoff.message.clone(), reason);
            {
                let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
                c.pending_prompt = Some(prompt.clone());
                c.prompt_nonce = Some(nonce);
                c.prompt_answer = None;
            }
            self.with_state(|s| {
                s.pending_prompt = Some(prompt);
                s.phase = EnginePhase::WaitingForUser;
            });
            self.push_timeline(
                cycle,
                "brain_handoff",
                "The brain needs you",
                handoff.message.clone(),
                json!({ "kind": handoff.kind.as_str(), "optional": handoff.optional }),
            );
            self.emit("prompt_requested", None);
            crate::notify::attention("Teachflow needs you", &handoff.message);

            let mut polls: u32 = 0;
            let next = loop {
                tokio::time::sleep(Duration::from_millis(150)).await;
                if self.stop_requested() {
                    self.clear_prompt(back_to);
                    self.release_user_control();
                    return Ok(Gate::Stop);
                }
                let answered = self
                    .control
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .prompt_answer
                    .take()
                    .is_some();
                if answered && handoff.optional {
                    self.current_brain().accept_as_is();
                }
                if answered && !handoff.kind.resolves_itself() {
                    break BrainReadiness::Ready;
                }
                polls += 1;
                if !answered && !(handoff.kind.resolves_itself() && polls % 10 == 0) {
                    continue;
                }
                let brain = self.current_brain();
                match brain.readiness().await {
                    Ok(BrainReadiness::Ready) => break BrainReadiness::Ready,
                    // Ask again only if the user thought they were done, or if
                    // the page now wants something else.
                    Ok(BrainReadiness::NeedsUser(next)) if answered || next != handoff => {
                        break BrainReadiness::NeedsUser(next);
                    }
                    Ok(BrainReadiness::NeedsUser(_)) => {}
                    Err(err) => {
                        self.clear_prompt(back_to);
                        self.release_user_control();
                        return Err(err);
                    }
                }
            };
            match next {
                BrainReadiness::Ready => {
                    self.clear_prompt(back_to);
                    self.release_user_control();
                    self.push_timeline(cycle, "brain_ready", "The brain is ready", "", json!({}));
                    return Ok(Gate::Runnable);
                }
                BrainReadiness::NeedsUser(next) => handoff = next,
            }
        }
    }

    /// End a run that never got as far as having a world state.
    /// Conversational fast-path: a greeting or plain question gets a
    /// plain-text chat answer — no task spec, no JSON ritual forced
    /// into the chat. Falls back to normal analysis when the current
    /// brain cannot answer in plain text.
    async fn answer_conversationally(&self, raw_goal: &str) -> bool {
        let history = self.options.session_history.trim();
        let history_block = if history.is_empty() {
            String::new()
        } else {
            format!(
                "\n\n## EARLIER IN THIS SESSION\nThe user is continuing a conversation. \"It\", \"that\" and \"the file\" can refer to this. It is background, not a new request.\n{history}\n"
            )
        };
        let prompt = format!(
            "The user wrote you a direct message (not a task for the computer):{history_block}\nThe user now says: {raw_goal}\n\nReply directly, helpfully and briefly in plain text, like a chat answer. Do not wrap the reply in JSON or code fences. Only if answering truly needs their files, browser or computer, say so in one sentence instead."
        );
        let brain = self.current_brain();
        let answer = match self.until_stopped(brain.ask_text(&prompt)).await {
            Some(Ok(answer)) => answer,
            _ => return false,
        };
        let trimmed = answer.trim();
        let answer = trimmed
            .strip_prefix("```")
            .map(|rest| {
                let body = match rest.find('\n') {
                    Some(i) => &rest[i + 1..],
                    None => rest,
                };
                body.trim().strip_suffix("```").unwrap_or(body).trim()
            })
            .unwrap_or(trimmed)
            .to_string();
        if answer.is_empty() {
            return false;
        }
        self.push_timeline(
            0,
            "chat_answer",
            "Answering your message",
            raw_goal.to_string(),
            json!({}),
        );
        self.answer_done(&answer);
        true
    }

    fn answer_done(&self, message: &str) {
        self.with_state(|s| {
            s.phase = EnginePhase::Completed;
            s.pending_prompt = None;
            s.error = None;
            s.final_message = Some(message.to_string());
            s.completion = Some(CompletionReport::answered());
            s.finished_at = Some(Utc::now());
        });
        if let Ok(state_dir) = self.files.state_dir() {
            crate::kernel::record(
                &state_dir,
                &self.options.goal,
                "completed",
                &[],
                message,
            );
        }
        self.push_timeline(0, "finished", "Answered", message, json!({}));
        self.emit("finished", None);
    }

    fn end_before_start(&self, phase: EnginePhase, message: &str) {
        self.with_state(|s| {
            s.phase = phase;
            s.pending_prompt = None;
            s.error = (phase == EnginePhase::Failed).then(|| message.to_string());
            s.finished_at = Some(Utc::now());
        });
        let (kind, title) = if phase == EnginePhase::Failed {
            ("failed", "Task failed")
        } else {
            ("stopped", "Task stopped")
        };
        if let Ok(state_dir) = self.files.state_dir() {
            crate::kernel::record(
                &state_dir,
                &self.options.goal,
                kind,
                &[],
                message,
            );
        }
        crate::notify::attention(title, &message);
        self.push_timeline(0, kind, title, message, json!({}));
        self.emit("finished", None);
    }

    async fn gate(&self) -> Gate {
        loop {
            let (stop, paused, user_control) = {
                let c = self.control.lock().unwrap_or_else(|p| p.into_inner());
                (c.stop_requested, c.paused, c.user_control)
            };
            if stop {
                return Gate::Stop;
            }
            if user_control {
                self.transition_control_phase(EnginePhase::UserControl);
                tokio::time::sleep(Duration::from_millis(80)).await;
                continue;
            }
            if paused {
                self.transition_control_phase(EnginePhase::Paused);
                tokio::time::sleep(Duration::from_millis(80)).await;
                continue;
            }
            self.restore_running_phase();
            return Gate::Runnable;
        }
    }

    fn transition_control_phase(&self, phase: EnginePhase) {
        let changed = self.with_state(|s| {
            if matches!(
                s.phase,
                EnginePhase::Running | EnginePhase::Paused | EnginePhase::UserControl
            ) && s.phase != phase
            {
                s.phase = phase;
                true
            } else {
                false
            }
        });
        if changed {
            self.emit("phase", None);
        }
    }

    fn restore_running_phase(&self) {
        let changed = self.with_state(|s| {
            if matches!(s.phase, EnginePhase::Paused | EnginePhase::UserControl) {
                s.phase = EnginePhase::Running;
                true
            } else {
                false
            }
        });
        if changed {
            self.emit("phase", None);
        }
    }

    // -- Screenshots and checkpoints ---------------------------------------

    fn note_screenshot(&self, path: &str) {
        let rel = self.files.relative_display(Path::new(path));
        let changed = self.with_state(|s| {
            if s.screenshots.iter().any(|p| p == &rel) {
                false
            } else {
                s.screenshots.push(rel.clone());
                if s.screenshots.len() > 40 {
                    let overflow = s.screenshots.len() - 40;
                    s.screenshots.drain(0..overflow);
                }
                true
            }
        });
        if changed {
            self.emit("screenshot", None);
        }
    }

    fn checkpoint_dir(&self) -> PathBuf {
        self.options
            .checkpoint_dir
            .clone()
            .unwrap_or_else(|| self.files.workspace().join(".teachflow").join("checkpoints"))
    }

    fn save_checkpoint(&self, world: &WorldState, final_message: Option<&str>) -> Option<PathBuf> {
        let dir = self.checkpoint_dir();
        if let Err(e) = std::fs::create_dir_all(&dir) {
            tracing::warn!("cannot create checkpoint dir {}: {e}", dir.display());
            return None;
        }
        let (timeline, screenshots, task_id, brain_name) = {
            let s = self.state.lock().unwrap_or_else(|p| p.into_inner());
            (
                s.timeline.clone(),
                s.screenshots.clone(),
                s.task_id.clone(),
                s.brain_name.clone(),
            )
        };
        let checkpoint = Checkpoint {
            version: 1,
            saved_at: Utc::now(),
            goal: world.goal.clone(),
            task_id: task_id.clone(),
            world: world.clone(),
            timeline,
            screenshots,
            final_message: final_message.map(str::to_string),
            brain_name,
        };
        let bytes = match serde_json::to_vec_pretty(&checkpoint) {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!("cannot serialize checkpoint: {e}");
                return None;
            }
        };
        let safe_id: String = task_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        // Write next to the target and rename, so that a crash half-way leaves
        // the previous checkpoint intact.
        let write = |target: &Path| -> std::io::Result<()> {
            let partial = target.with_extension("json.partial");
            std::fs::write(&partial, &bytes)?;
            std::fs::rename(&partial, target)
        };
        let path = dir.join(format!("{safe_id}.json"));
        if let Err(e) = write(&path) {
            tracing::warn!("cannot write checkpoint {}: {e}", path.display());
            return None;
        }
        let _ = write(&dir.join("latest.json"));
        Some(path)
    }

    /// Keep what a tool returned, both for the brain to read and as something
    /// evidence can be checked against.
    fn keep_tool_output(
        &self,
        action: &ComputerAction,
        result: &ActionResult,
        tool_output: &mut Vec<String>,
    ) {
        const KEEP: usize = 3;
        let Some(text) = tool_output_text(action, result) else {
            return;
        };
        self.observed().record(&text);
        tool_output.push(text);
        if tool_output.len() > KEEP {
            tool_output.remove(0);
        }
    }

    /// An authorized tab ended up on a site the user has not agreed to (a link,
    /// a redirect). Ask, instead of leaving the agent with a dead tab.
    async fn confirm_new_site(
        &self,
        world: &mut WorldState,
        tab_id: &str,
        cycle: u32,
        notes: &mut Vec<String>,
    ) -> Gate {
        let Some((url, is_brain)) = world
            .environment
            .tab(tab_id)
            .map(|t| (t.url.clone(), t.is_brain_tab))
        else {
            return Gate::Runnable;
        };
        let origin = origin_of(&url);
        if is_brain || origin.is_empty() || world.is_authorized_tab(tab_id) {
            return Gate::Runnable;
        }
        let allowed = if world.permissions.knows_origin(&origin) {
            true
        } else {
            let reason = format!("the page moved to a new site ({origin}); allow Teachflow to work there?");
            self.push_timeline(
                cycle,
                "approval_requested",
                "Approval required: new site",
                reason.clone(),
                json!({ "origin": origin }),
            );
            let pending = PendingApproval::new(
                ComputerAction::Navigate {
                    tab_id: tab_id.to_string(),
                    url: url.clone(),
                },
                "Continue on the page that just opened",
                reason,
                cycle,
            );
            let nonce = self.new_turn_nonce();
            match self.wait_for_approval(pending, &nonce).await {
                None => return Gate::Stop,
                Some(response) => response.approved,
            }
        };
        if allowed {
            world::authorize_origin(world, tab_id, &url);
            if let Some(p) = world.permissions.tab_mut(tab_id) {
                p.authorized = true;
            }
            if let Some(t) = world.environment.tab_mut(tab_id) {
                t.authorized = true;
            }
            world.environment.active_tab_id = Some(tab_id.to_string());
        } else {
            notes.push(format!(
                "The user does not want you to work on {origin}. Tab {tab_id} is off-limits while it shows that site; use another tab."
            ));
        }
        Gate::Runnable
    }

    // -- Observation, recovery and finalization helpers --------------------

    async fn observe_tab(
        &self,
        world: &mut WorldState,
        tab_id: &str,
        cycle: u32,
        notes: &mut Vec<String>,
    ) -> Result<Observation, String> {
        match self.computer.observe(Some(tab_id), ObserveMode::Compact).await {
            Ok(obs) => {
                world.record_observation(&obs);
                self.observed().record_observation(&obs);
                let title = if obs.title.trim().is_empty() {
                    obs.url.clone()
                } else {
                    obs.title.clone()
                };
                let hash: String = obs.content_hash.chars().take(12).collect();
                let detail = format!(
                    "{} \"{}\" — {} element(s), {} text chars, hash {}{}",
                    obs.url,
                    truncate_chars(&obs.title, 60),
                    obs.elements.len(),
                    obs.document_text_length,
                    hash,
                    obs.auth_form
                        .as_ref()
                        .map(|f| format!(" | login form ({:?}) for {}", f.kind, f.origin))
                        .unwrap_or_default()
                );
                if let Some(path) = &obs.screenshot_path {
                    if path.contains("screenshots") {
                        self.note_screenshot(path);
                    }
                }
                self.push_timeline(
                    cycle,
                    "observation",
                    format!("Observed: {title}"),
                    detail,
                    json!({
                        "tab_id": tab_id,
                        "observation_id": obs.id,
                        "url": obs.url,
                        "elements": obs.elements.len(),
                        "content_hash": obs.content_hash
                    }),
                );
                self.sync_world(world, cycle);
                Ok(obs)
            }
            Err(e) => {
                let msg = format!("Observation of tab {tab_id} failed: {e}");
                notes.push(msg.clone());
                self.push_timeline(
                    cycle,
                    "observation_failed",
                    "Observation failed",
                    msg,
                    json!({ "tab_id": tab_id }),
                );
                Err(e.to_string())
            }
        }
    }

    async fn handle_recovery(
        &self,
        world: &mut WorldState,
        eval: &ProgressEvaluation,
        cycle: u32,
        notes: &mut Vec<String>,
        tracker: &mut ProgressTracker,
        recovery_attempts: &mut u32,
        obs_cache: &mut HashMap<String, Observation>,
    ) -> RecoveryFlow {
        let open: Vec<Blocker> = world.open_blockers().into_iter().cloned().collect();
        // Human handoff points are handled at the top of the main loop with a
        // tailored prompt; recovery never tries to work around them.
        if open
            .iter()
            .any(|b| b.requires_user || b.kind.requires_human())
        {
            return RecoveryFlow::Continue;
        }
        let decision = recovery::choose_recovery(&RecoveryContext {
            progress: eval,
            consecutive_failures: world.execution.consecutive_failures,
            open_blockers: &open,
            actions_used: world.permissions.total_actions,
            max_actions: world.permissions.max_actions,
            recovery_attempts: *recovery_attempts,
        });
        match decision {
            RecoveryAction::Continue => {
                if eval.meaningful_progress {
                    *recovery_attempts = 0;
                    let resolved = world::resolve_automatable_blockers(world);
                    if !resolved.is_empty() {
                        self.push_timeline(
                            cycle,
                            "blockers_resolved",
                            "Automatable blockers resolved",
                            format!("{} blocker(s) cleared after verified progress.", resolved.len()),
                            json!({ "resolved": resolved }),
                        );
                        notes.push(format!(
                            "{} automatable blocker(s) were cleared after verified progress.",
                            resolved.len()
                        ));
                    }
                }
                RecoveryFlow::Continue
            }
            RecoveryAction::ObserveAndReassess { reason } => {
                *recovery_attempts += 1;
                self.push_timeline(
                    cycle,
                    "recovery",
                    "Recovery: observe and reassess",
                    reason.clone(),
                    json!({ "action": "observe_and_reassess" }),
                );
                notes.push(format!("Recovery (observe and reassess): {reason}"));
                if let Some(tab) = world.active_or_first_tab() {
                    if let Ok(obs) = self.observe_tab(world, &tab, cycle, notes).await {
                        obs_cache.insert(tab, obs);
                    }
                }
                self.sync_world(world, cycle);
                RecoveryFlow::Continue
            }
            RecoveryAction::Replan { reason } => {
                *recovery_attempts += 1;
                let spec_clone = world.spec.clone();
                let changed = planner::replan_adaptive(&spec_clone, world, &reason);
                world.current_subgoal = world.plan.active_step().map(|s| s.id.clone());
                self.push_timeline(
                    cycle,
                    "replan",
                    "Recovery: replanned",
                    format!("{reason} — {} step(s) updated", changed.len()),
                    json!({ "action": "replan", "steps": changed }),
                );
                notes.push(format!(
                    "Recovery (replanned): {reason}. New plan: {}",
                    planner::remaining_titles(world).join(" -> ")
                ));
                self.sync_world(world, cycle);
                RecoveryFlow::Continue
            }
            RecoveryAction::AskUser { reason } => {
                *recovery_attempts += 1;
                self.push_timeline(
                    cycle,
                    "recovery_ask_user",
                    "Asking the user for guidance",
                    reason.clone(),
                    json!({ "action": "ask_user" }),
                );
                let nonce = self.new_turn_nonce();
                let message = format!(
                    "I need your guidance to continue: {reason}.\n\nWhat would you like me to do next?"
                );
                match self
                    .wait_for_prompt(UserPrompt::new(message, "recovery:ask_user"), &nonce)
                    .await
                {
                    None => RecoveryFlow::Stop,
                    Some(answer) => {
                        let text = answer.trim().to_string();
                        if !text.is_empty() {
                            world.push_feedback(format!("User guidance: {text}"));
                            world.spec.preferences.push(format!("User guidance: {text}"));
                            notes.push(format!("User guidance after recovery escalation: {text}"));
                        } else {
                            notes.push("The user asked me to continue without extra guidance.".into());
                        }
                        self.push_timeline(
                            cycle,
                            "user_reply",
                            "User provided guidance",
                            if text.is_empty() { "(continue)".to_string() } else { text },
                            json!({}),
                        );
                        tracker.reset();
                        *recovery_attempts = 0;
                        world.execution.consecutive_failures = 0;
                        self.sync_world(world, cycle);
                        RecoveryFlow::Continue
                    }
                }
            }
            RecoveryAction::PauseForIntervention { reason } => {
                *recovery_attempts += 1;
                self.push_timeline(
                    cycle,
                    "recovery_pause",
                    "Pausing for user intervention",
                    reason.clone(),
                    json!({ "action": "pause_for_intervention" }),
                );
                let nonce = self.new_turn_nonce();
                let message = format!(
                    "I am pausing because: {reason}.\n\nPlease resolve this in the browser or tell me how to proceed, then confirm here."
                );
                match self
                    .wait_for_prompt(UserPrompt::new(message, "recovery:pause"), &nonce)
                    .await
                {
                    None => RecoveryFlow::Stop,
                    Some(answer) => {
                        let text = answer.trim().to_string();
                        if !text.is_empty() {
                            world.push_feedback(format!("User note after pause: {text}"));
                            world.spec.preferences.push(format!("User note after pause: {text}"));
                            notes.push(format!("User note after pause: {text}"));
                        }
                        world::resolve_automatable_blockers(world);
                        world::mark_observations_stale(world, "the user intervened");
                        if let Some(tab) = world.active_or_first_tab() {
                            if let Ok(obs) = self.observe_tab(world, &tab, cycle, notes).await {
                                obs_cache.insert(tab, obs);
                            }
                        }
                        tracker.reset();
                        *recovery_attempts = 0;
                        world.execution.consecutive_failures = 0;
                        self.sync_world(world, cycle);
                        RecoveryFlow::Continue
                    }
                }
            }
            RecoveryAction::Abort { reason } => {
                self.push_timeline(
                    cycle,
                    "recovery_abort",
                    "Aborting",
                    reason.clone(),
                    json!({ "action": "abort" }),
                );
                notes.push(format!("Aborting: {reason}"));
                RecoveryFlow::Fail(reason)
            }
        }
    }

    fn finalize_run(
        &self,
        world: WorldState,
        phase: EnginePhase,
        final_message: Option<String>,
        error_msg: Option<String>,
        completion_report: Option<CompletionReport>,
        last_verification: Option<VerificationResult>,
        progress_eval: Option<ProgressEvaluation>,
    ) {
        let cycle = world.cycle;
        let report = match (&phase, completion_report) {
            (EnginePhase::Completed, Some(report)) => report,
            _ => completion::evaluate_completion(
                &world,
                false,
                final_message.as_deref(),
                last_verification.as_ref(),
            ),
        };
        let (kind, title, detail) = match phase {
            EnginePhase::Completed => (
                "finished",
                format!("Task finished: {}", report.status.label()),
                final_message.clone().unwrap_or_else(|| report.summary.clone()),
            ),
            EnginePhase::Stopped => (
                "stopped",
                "Task stopped".to_string(),
                error_msg
                    .clone()
                    .unwrap_or_else(|| "Stopped on user request.".to_string()),
            ),
            _ => (
                "failed",
                "Task failed".to_string(),
                error_msg.clone().unwrap_or_else(|| report.summary.clone()),
            ),
        };
        self.with_state(|s| {
            s.phase = phase;
            s.world = Some(world.clone());
            s.cycle = cycle;
            s.completion = Some(report.clone());
            s.final_message = final_message.clone();
            s.error = error_msg.clone();
            s.pending_approval = None;
            s.pending_prompt = None;
            s.progress = progress_eval.clone();
            s.last_verification = last_verification.clone();
            s.finished_at = Some(Utc::now());
        });
        crate::notify::attention(&title, &detail);
        self.push_timeline(
            cycle,
            kind,
            title,
            detail,
            json!({ "completion_status": report.status, "summary": report.summary }),
        );
        let _ = self.save_checkpoint(&world, final_message.as_deref());
        self.emit("finished", None);
    }

    // -- Entry point ---------------------------------------------------------

    pub async fn run(self: Arc<Self>) {
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        self.run_inner().await;
        self.computer.shutdown().await;
        self.running.store(false, Ordering::SeqCst);
    }

    async fn run_inner(&self) {
        let mut world: WorldState;
        let mut cycle: u32 = 0;
        let mut notes: Vec<String> = Vec::new();
        let mut recent_actions: Vec<ActionRecord> = Vec::new();
        let mut obs_cache: HashMap<String, Observation> = HashMap::new();
        let mut tracker = ProgressTracker::new();
        let mut recovery_attempts: u32 = 0;
        let mut brain_errors: u32 = 0;
        let mut last_verification: Option<VerificationResult> = None;
        let mut progress_eval: Option<ProgressEvaluation> = None;
        let mut final_message: Option<String> = None;
        let mut error_msg: Option<String> = None;
        let mut completion_report: Option<CompletionReport> = None;
        // Results of the latest tools, for the brain to read in full.
        let mut tool_output: Vec<String> = Vec::new();
        // The brain was already asked once to back up its claims.
        let mut claims_challenged = false;
        #[allow(unused_assignments)]
        let mut terminal: Option<EnginePhase> = None;
        #[allow(unused_assignments)]
        let mut capabilities: Vec<Capability> = Vec::new();
        let ctx = ContextManager::new(
            self.options.context_budget,
            self.options.context_max_elements,
        )
        .with_session(&self.options.session_history);

        if self.options.resume_from.is_none() && self.options.goal.trim().is_empty() {
            self.end_before_start(EnginePhase::Failed, "no goal was provided");
            return;
        }
        self.set_phase(EnginePhase::Analyzing);
        match self.ensure_brain_ready(0).await {
            Ok(Gate::Runnable) => {}
            Ok(Gate::Stop) => {
                self.end_before_start(EnginePhase::Stopped, "Stopped before the brain was ready.");
                return;
            }
            Err(err) => {
                self.end_before_start(EnginePhase::Failed, &err.to_string());
                return;
            }
        }

        // ------------------------------------------------------------------
        // Initialization: resume from a checkpoint or start a fresh task.
        // ------------------------------------------------------------------
        if let Some(path) = self.options.resume_from.clone() {
            match load_checkpoint(&path) {
                Ok(cp) => {
                    let mut w = cp.world;
                    // Current run options win over the saved permission settings;
                    // consumed publication budget and action counts are kept.
                    w.permissions.approval_mode = self.options.approval_mode;
                    w.permissions.publication_budget = self.options.publication_budget;
                    w.permissions.max_actions = self.options.max_actions;
                    w.permissions.allow_outside_workspace = self.options.allow_outside_workspace;
                    w.permissions.auto_approve_terminal = self.options.auto_approve_terminal;
                    self.computer
                        .set_allow_outside(self.options.allow_outside_workspace);
                    self.with_state(|s| {
                        s.task_id = cp.task_id.clone();
                        s.goal = cp.goal.clone();
                        s.world = Some(w.clone());
                        s.timeline = cp.timeline.clone();
                        s.screenshots = cp.screenshots.clone();
                        s.final_message = cp.final_message.clone();
                        s.phase = EnginePhase::Planning;
                        s.cycle = w.cycle;
                    });
                    self.emit("phase", None);
                    cycle = w.cycle;
                    self.push_timeline(
                        cycle,
                        "resumed",
                        "Resumed from checkpoint",
                        format!("Loaded {} (saved {})", path.display(), cp.saved_at.to_rfc3339()),
                        json!({ "path": path.display().to_string() }),
                    );
                    match self.computer.list_tabs().await {
                        Ok(tabs) => sync_tabs(&mut w, &tabs, &self.options, false),
                        Err(e) => notes.push(format!("Could not list tabs on resume: {e}")),
                    }
                    world::mark_observations_stale(&mut w, "the task was resumed from a checkpoint");
                    tracker.reset();
                    if let Some(tab) = w.active_or_first_tab() {
                        match self.observe_tab(&mut w, &tab, cycle, &mut notes).await {
                            Ok(obs) => {
                                obs_cache.insert(tab, obs);
                            }
                            Err(_) => {}
                        }
                    } else {
                        notes.push(
                            "No authorized tab is open after resume; open one with open_tab."
                                .to_string(),
                        );
                    }
                    self.set_phase(EnginePhase::Running);
                    self.sync_world(&w, cycle);
                    world = w;
                }
                Err(e) => {
                    self.end_before_start(EnginePhase::Failed, &format!(
                        "cannot resume checkpoint {}: {e}",
                        path.display()
                    ));
                    return;
                }
            }
        } else {
            let raw_goal = self.options.goal.trim().to_string();
            if intent::is_conversational(&raw_goal)
                && self.answer_conversationally(&raw_goal).await
            {
                return;
            }
            self.push_timeline(
                0,
                "analysis_started",
                "Analyzing the goal",
                raw_goal.clone(),
                json!({}),
            );
            let baseline = intent::baseline_spec(&raw_goal);
            let mut analysis_prompt = ctx.build_analysis_prompt(&raw_goal, &baseline);
            if let Some(home) = &self.options.home {
                // Kernel scout: detect this workspace's technologies,
                // remember new ones in the Canvas technology watch, and
                // let matching skills win the relevance pick.
                let file_names: Vec<String> = self
                    .files
                    .list_files()
                    .map(|entries| entries.iter().map(|e| e.name.clone()).collect())
                    .unwrap_or_default();
                let techs = crate::kernel::scout_techs(&file_names);
                if !techs.is_empty() {
                    if let Ok(state_dir) = self.files.state_dir() {
                        crate::kernel::watch_techs(&state_dir, &techs);
                    }
                    analysis_prompt.push_str(&format!(
                        "\n\nKernel scout — technologies detected in this workspace: {}. New technologies are remembered (Canvas technology watch) and matching skills prioritized.\n",
                        techs.join(", ")
                    ));
                }
                let query = crate::kernel::scout_query(&raw_goal, &techs);
                let block = crate::skills::prompt_block(home, &query);
                if !block.is_empty() {
                    analysis_prompt.push_str(&block);
                }
            }
            // Local memory: a compact map of the whole workspace, built on
            // this machine. The brain plans with the full picture of every
            // file and folder without any of them being sent to it whole;
            // steps read the individual files they actually need.
            let workspace_map = self.files.workspace_map();
            if !workspace_map.is_empty() {
                analysis_prompt.push_str(&workspace_map);
            }
            if let Some(canvas) =
                crate::kernel::excerpt(self.files.state_dir().ok().as_deref(), 4000)
            {
                analysis_prompt.push_str(&format!(
                    "\n\n## Canvas — lessons from past tasks in this workspace\nPersistent memory Teachflow wrote itself ({}/canvas.md). Follow lessons that fit this task; ignore the rest.\n{canvas}",
                    self.files.state_dir().map(|d| d.display().to_string()).unwrap_or_default()
                ));
            }
            analysis_prompt.push_str(&format!("\n\n{}\n", crate::canvas::drive_block()));
            let mut attempts = 0;
            let analyzed = loop {
                attempts += 1;
                let brain = self.current_brain();
                let work = brain.analyze(&raw_goal, &baseline, &analysis_prompt);
                let gate = match self.until_stopped(work).await {
                    None => Ok(Gate::Stop),
                    Some(Err(BrainError::NeedsUser(handoff))) if attempts < 4 => {
                        self.brain_handoff(handoff, 0).await
                    }
                    Some(result) => break result,
                };
                match gate {
                    Ok(Gate::Runnable) => {}
                    Ok(Gate::Stop) => {
                        self.end_before_start(EnginePhase::Stopped, "Stopped while analyzing the goal.");
                        return;
                    }
                    Err(err) => break Err(err),
                }
            };
            if let Err(err @ BrainError::NotConfigured(_)) = &analyzed {
                self.end_before_start(EnginePhase::Failed, &err.to_string());
                return;
            }
            // A greeting or a question about the conversation needs no plan.
            if let Some(reply) = analyzed.as_ref().ok().and_then(plain_reply) {
                self.with_state(|s| {
                    s.phase = EnginePhase::Completed;
                    s.final_message = Some(reply.clone());
                    s.completion = Some(CompletionReport::answered());
                    s.finished_at = Some(Utc::now());
                });
                self.push_timeline(
                    0,
                    "finished",
                    "Answered",
                    reply,
                    json!({ "completion_status": CompletionStatus::Answered }),
                );
                self.emit("finished", None);
                return;
            }
            let analysis = match analyzed {
                Ok(analysis) => {
                    self.push_timeline(
                        0,
                        "analysis",
                        "Goal analyzed",
                        format!(
                            "Objective: {} | {} plan step(s) proposed",
                            analysis.task_spec.objective,
                            analysis.initial_plan.len()
                        ),
                        json!({ "needs_clarification": analysis.needs_clarification }),
                    );
                    analysis
                }
                Err(e) => {
                    self.push_timeline(
                        0,
                        "analysis_fallback",
                        "Analysis fallback",
                        format!(
                            "The brain's analysis failed ({e}); using the deterministic baseline specification."
                        ),
                        json!({}),
                    );
                    GoalAnalysis {
                        task_spec: baseline.clone(),
                        initial_plan: intent::baseline_plan(&baseline),
                        needs_clarification: false,
                        clarification_questions: Vec::new(),
                        reply: None,
                    }
                }
            };
            let merged = intent::merge_specs(baseline, analysis.task_spec);
            let mut questions: Vec<String> = Vec::new();
            for q in &analysis.clarification_questions {
                push_question(&mut questions, q);
            }
            for q in intent::questions_requiring_user(&merged) {
                push_question(&mut questions, &q);
            }
            // "Needs the computer itself?" is asked in a card of its own, when
            // the work starts, rather than in this list of questions.
            let computer_likely = intent::asks_for_computer(&merged);
            if analysis.needs_clarification && questions.is_empty() {
                push_question(
                    &mut questions,
                    "Could you clarify any details that materially affect the result before I proceed?",
                );
            }

            self.set_phase(EnginePhase::Planning);
            let drafts = if analysis.initial_plan.is_empty() {
                intent::baseline_plan(&merged)
            } else {
                analysis.initial_plan.clone()
            };
            let mut plan = GoalGraph::from_drafts(merged.objective.clone(), drafts);
            plan.ensure_active_step();
            let mut permissions = PermissionState::default();
            permissions.approval_mode = self.options.approval_mode;
            permissions.publication_budget = self.options.publication_budget;
            permissions.max_actions = self.options.max_actions;
            permissions.allow_outside_workspace = self.options.allow_outside_workspace;
            permissions.auto_approve_terminal = self.options.auto_approve_terminal;
            permissions.trusted_origins = self.options.trusted_origins.clone();
            permissions.work_scope = self.options.work_scope;
            permissions.allow_sign_in = self.options.allow_sign_in;
            permissions.allow_browsing = self.options.allow_browsing;
            permissions.private_paths = self.options.private_paths.clone();
            let named = self
                .options
                .initial_urls
                .iter()
                .map(|url| origin_of(url))
                .chain(origins_in_text(&raw_goal))
                .chain(
                    desktop::wants_browser(&raw_goal)
                        .then(|| raw_goal.split_whitespace().find_map(origin_of_url))
                        .flatten(),
                );
            for origin in named {
                if !origin.is_empty() && !permissions.trusted_origins.contains(&origin) {
                    permissions.trusted_origins.push(origin);
                }
            }
            self.computer
                .set_allow_outside(self.options.allow_outside_workspace);
            let task_id = self.with_state(|s| s.task_id.clone());
            let mut w = WorldState::new(
                task_id,
                merged.objective.clone(),
                merged.clone(),
                plan,
                permissions,
            );
            w.knowledge.assumptions = w.spec.assumptions.clone();
            w.knowledge.unknowns = w
                .spec
                .unknowns
                .iter()
                .map(|u| u.question.clone())
                .collect();
            w.current_subgoal = w.plan.active_step().map(|s| s.title.clone());

            match self.computer.list_tabs().await {
                Ok(tabs) => {
                    let total = tabs.len();
                    sync_tabs(&mut w, &tabs, &self.options, self.options.authorize_existing_tabs);
                    let authorized = w
                        .permissions
                        .tabs
                        .iter()
                        .filter(|p| p.authorized && !p.is_brain_tab)
                        .count();
                    self.push_timeline(
                        0,
                        "tabs_synced",
                        "Environment inspected",
                        format!("{total} tab(s) found, {authorized} authorized for this task."),
                        json!({ "tabs": total, "authorized": authorized }),
                    );
                }
                Err(e) => notes.push(format!("Could not list browser tabs: {e}")),
            }
            self.push_timeline(
                0,
                "plan",
                "Plan ready",
                format!(
                    "{} requirement(s), {} deliverable(s), {} plan step(s).",
                    w.spec.all_requirements().count(),
                    w.spec.deliverables.len(),
                    w.plan.steps.len()
                ),
                json!({
                    "steps": w.plan.steps.iter().map(|s| s.title.clone()).collect::<Vec<_>>(),
                    "requirements": w.spec.all_requirements().map(|r| format!("{}: {}", r.id, r.description)).collect::<Vec<_>>(),
                    "deliverables": w.spec.deliverables.iter().map(|d| format!("{}: {}", d.id, d.description)).collect::<Vec<_>>(),
                }),
            );
            self.sync_world(&w, 0);

            if !questions.is_empty() {
                let message = format!(
                    "Before I start, I need a quick clarification:\n- {}",
                    questions.join("\n- ")
                );
                let nonce = self.new_turn_nonce();
                self.push_timeline(
                    0,
                    "clarification",
                    "Waiting for clarification",
                    message.clone(),
                    json!({ "questions": questions }),
                );
                match self
                    .wait_for_prompt(UserPrompt::new(message, "clarification"), &nonce)
                    .await
                {
                    None => {
                        self.finalize_run(
                            w,
                            EnginePhase::Stopped,
                            None,
                            None,
                            completion_report,
                            last_verification,
                            progress_eval,
                        );
                        return;
                    }
                    Some(answer) => {
                        let text = answer.trim().to_string();
                        if !text.is_empty() {
                            w.push_feedback(format!("User clarification: {text}"));
                            w.spec.preferences.push(format!("User clarification: {text}"));
                        }
                        self.push_timeline(
                            0,
                            "clarification_answered",
                            "Clarification received",
                            if text.is_empty() { "(no extra details)".to_string() } else { text },
                            json!({}),
                        );
                    }
                }
            }

            for url in self.options.initial_urls.clone() {
                match self.computer.open_tab(&url, None).await {
                    Ok(mut info) => {
                        if is_brain_tab_info(&info, &self.options) {
                            info.is_brain_tab = true;
                        }
                        world::note_tab_created(&mut w, &info, None);
                        if info.is_brain_tab {
                            if let Some(p) = w.permissions.tab_mut(&info.id) {
                                p.authorized = false;
                                p.is_brain_tab = true;
                            }
                            if let Some(t) = w.environment.tab_mut(&info.id) {
                                t.authorized = false;
                                t.is_brain_tab = true;
                            }
                        }
                        w.environment.active_tab_id = Some(info.id.clone());
                        self.push_timeline(
                            0,
                            "tab_opened",
                            "Opened tab",
                            format!("{} — {}", info.url, info.title),
                            json!({ "tab_id": info.id, "url": info.url }),
                        );
                        if !info.is_brain_tab {
                            match self.observe_tab(&mut w, &info.id, 0, &mut notes).await {
                                Ok(obs) => {
                                    obs_cache.insert(info.id.clone(), obs);
                                }
                                Err(_) => {}
                            }
                        }
                    }
                    Err(e) => {
                        notes.push(format!("Could not open initial URL {url}: {e}"));
                        self.push_timeline(
                            0,
                            "tab_open_failed",
                            "Could not open tab",
                            format!("{url}: {e}"),
                            json!({ "url": url }),
                        );
                    }
                }
            }

            if let Some(tab) = w.active_or_first_tab() {
                if !obs_cache.contains_key(&tab) {
                    if let Ok(obs) = self.observe_tab(&mut w, &tab, 0, &mut notes).await {
                        obs_cache.insert(tab, obs);
                    }
                }
            } else {
                notes.push(
                    "No authorized tab is open yet. For anything on the web, open a page with open_tab first; that is ordinary work and needs no approval."
                        .to_string(),
                );
            }
            if self.options.home.is_some() || w.permissions.may_use_computer() {
                let home = self
                    .options
                    .home
                    .as_ref()
                    .map(|h| h.display().to_string())
                    .unwrap_or_else(|| "(unknown)".into());
                let reach = if w.permissions.may_use_computer() {
                    "You have access to the computer: folders anywhere (list_dir, copy_file, move_file, delete_path), launch_app and the screen."
                } else {
                    "Your files and commands stay inside the project folder. For programs, the screen or folders outside it, set \"needs_computer\": true in your decision, with a short \"needs_computer_reason\"; the user is asked once."
                };
                notes.push(format!("The user's home folder is {home}. {reach}"));
            }
            if computer_likely && !w.permissions.may_use_computer() {
                let why = "This looks like a task on the computer itself".to_string();
                w.add_blocker(why, BlockerKind::ComputerAccess, true, None);
            }
            self.set_phase(EnginePhase::Running);
            self.push_timeline(
                0,
                "running",
                "Execution started",
                format!(
                    "Brain: {} | approval mode: {:?} | publication budget: {}",
                    self.current_brain().name(),
                    self.options.approval_mode,
                    self.options.publication_budget
                ),
                json!({}),
            );
            self.sync_world(&w, 0);
            let _ = self.save_checkpoint(&w, None);
            world = w;
        }

        // ------------------------------------------------------------------
        // Main decision loop.
        // ------------------------------------------------------------------
        let mut turn: u32 = 0;
        loop {
            if turn >= self.options.max_cycles {
                error_msg = Some(format!(
                    "cycle budget exhausted ({} decision turns) without verified completion",
                    self.options.max_cycles
                ));
                terminal = Some(EnginePhase::Failed);
                break;
            }
            turn += 1;
            cycle += 1;
            world.cycle = cycle;
            self.with_state(|s| s.cycle = cycle);

            // The user may have changed permissions since the last step.
            if let Some(flags) = self.live_snapshot() {
                world.permissions.approval_mode = flags.approval_mode;
                world.permissions.auto_approve_terminal = flags.auto_approve_terminal;
                world.permissions.allow_sign_in = flags.allow_sign_in;
                world.permissions.allow_browsing = flags.allow_browsing;
            }

            match self.gate().await {
                Gate::Stop => {
                    terminal = Some(EnginePhase::Stopped);
                    break;
                }
                Gate::Runnable => {}
            }
            let _ = self.save_checkpoint(&world, None);

            // Manual control returned: refresh tabs and re-observe before deciding.
            let stale = {
                let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
                c.stale_requested.take()
            };
            if let Some(reason) = stale {
                world::mark_observations_stale(&mut world, &reason);
                tracker.reset();
                recovery_attempts = 0;
                self.push_timeline(
                    cycle,
                    "observations_stale",
                    "Observations invalidated",
                    reason.clone(),
                    json!({}),
                );
                notes.push(format!(
                    "Observations were invalidated ({reason}); the active tab was re-observed."
                ));
                if let Ok(tabs) = self.computer.list_tabs().await {
                    sync_tabs(&mut world, &tabs, &self.options, false);
                }
                if let Some(tab) = world.active_or_first_tab() {
                    if let Ok(obs) = self.observe_tab(&mut world, &tab, cycle, &mut notes).await {
                        obs_cache.insert(tab, obs);
                    }
                }
            }

            // Live interventions queued by the user.
            let mut had_interventions = false;
            loop {
                let next = {
                    let mut c = self.control.lock().unwrap_or_else(|p| p.into_inner());
                    c.interventions.pop_front()
                };
                let Some(intervention) = next else { break };
                had_interventions = true;
                match intervention.kind {
                    InterventionKind::Instruction
                    | InterventionKind::Correction
                    | InterventionKind::Answer => {
                        let text = intervention.text.trim().to_string();
                        if text.is_empty() {
                            continue;
                        }
                        world::apply_intervention(&mut world, &text);
                        let spec_clone = world.spec.clone();
                        let changed = planner::replan_adaptive(
                            &spec_clone,
                            &mut world,
                            "live user instruction",
                        );
                        world.current_subgoal = world.plan.active_step().map(|s| s.id.clone());
                        tracker.reset();
                        recovery_attempts = 0;
                        world.execution.consecutive_failures = 0;
                        let title = match intervention.kind {
                            InterventionKind::Correction => "User correction applied",
                            InterventionKind::Answer => "User answer applied",
                            _ => "User instruction applied",
                        };
                        self.push_timeline(
                            cycle,
                            "intervention",
                            title,
                            format!("{text} ({} plan step(s) updated)", changed.len()),
                            json!({ "kind": intervention.kind }),
                        );
                        notes.push(format!("Live user instruction: {text}"));
                    }
                    InterventionKind::Explain => {
                        let summary = world::summarize(&world);
                        let extra = format!(
                            "Current focus: {}. Open requirements: {}. Deliverables: {}/{} completed.",
                            planner::current_focus(&world),
                            world.spec.open_requirements().len(),
                            world.spec.deliverables.iter().filter(|d| d.completed).count(),
                            world.spec.deliverables.len()
                        );
                        self.push_timeline(
                            cycle,
                            "explain",
                            "Progress explanation",
                            format!("{summary}\n{extra}"),
                            json!({}),
                        );
                        notes.push(format!(
                            "The user asked for a progress explanation; it was shown in the timeline. {extra}"
                        ));
                    }
                    InterventionKind::Findings => {
                        let mut lines = Vec::new();
                        for fact in world.knowledge.facts.iter().rev().take(12).rev() {
                            lines.push(format!(
                                "- [{:?}] {} ({})",
                                fact.status,
                                fact.statement,
                                fact.source.clone().unwrap_or_else(|| "unknown source".into())
                            ));
                        }
                        let text = if lines.is_empty() {
                            "No findings recorded yet.".to_string()
                        } else {
                            lines.join("\n")
                        };
                        self.push_timeline(
                            cycle,
                            "findings",
                            "Current findings",
                            text.clone(),
                            json!({}),
                        );
                        notes.push(format!(
                            "The user asked for current findings; they were shown in the timeline.\n{text}"
                        ));
                    }
                    InterventionKind::SkipStep => {
                        let active = world
                            .plan
                            .active_step()
                            .map(|s| (s.id.clone(), s.title.clone()));
                        if let Some((id, title)) = active {
                            if let Some(step) = world.plan.step_mut(&id) {
                                step.status = StepStatus::Skipped;
                                step.updated_at = Utc::now();
                            }
                            let next = world.plan.ensure_active_step();
                            world.current_subgoal = world.plan.active_step().map(|s| s.id.clone());
                            tracker.reset();
                            recovery_attempts = 0;
                            self.push_timeline(
                                cycle,
                                "step_skipped",
                                "Step skipped by user",
                                format!(
                                    "{title} (next active step: {})",
                                    next.unwrap_or_else(|| "none".into())
                                ),
                                json!({ "step_id": id }),
                            );
                            notes.push(format!(
                                "The user skipped step '{title}'. Do not resume it."
                            ));
                        } else {
                            notes.push(
                                "The user asked to skip the current step, but no step was active."
                                    .into(),
                            );
                        }
                    }
                    InterventionKind::Pause => self.pause(),
                    InterventionKind::Resume => self.resume(),
                    InterventionKind::Stop => self.request_stop(),
                    InterventionKind::TakeControl => self.take_control(),
                    InterventionKind::ReturnControl => self.return_control(),
                }
            }
            if had_interventions {
                match self.gate().await {
                    Gate::Stop => {
                        terminal = Some(EnginePhase::Stopped);
                        break;
                    }
                    Gate::Runnable => {}
                }
                self.sync_world(&world, cycle);
            }

            // The site wants a sign-in: the sign-in card, not a handoff.
            let sign_in_blocker = world
                .open_blockers()
                .into_iter()
                .find(|b| b.kind.is_sign_in())
                .cloned();
            if let Some(blocker) = sign_in_blocker {
                match self
                    .sign_in_step(
                        &mut world,
                        blocker.tab_id.clone(),
                        cycle,
                        &blocker.description,
                        true,
                        &mut notes,
                    )
                    .await
                {
                    None => {
                        terminal = Some(EnginePhase::Stopped);
                        break;
                    }
                    Some(()) => {
                        world.resolve_blocker(&blocker.id);
                        tracker.reset();
                        recovery_attempts = 0;
                        world.execution.consecutive_failures = 0;
                        self.sync_world(&world, cycle);
                        continue;
                    }
                }
            }

            // May the computer itself be used? Asked once, in a card.
            let computer_blocker = world
                .open_blockers()
                .into_iter()
                .find(|b| b.kind == BlockerKind::ComputerAccess)
                .cloned();
            if let Some(blocker) = computer_blocker {
                if world.permissions.may_use_computer() {
                    world.resolve_blocker(&blocker.id);
                } else {
                    match self.ask_for_computer(&mut world, &blocker.description, cycle, &mut notes).await {
                        None => {
                            terminal = Some(EnginePhase::Stopped);
                            break;
                        }
                        Some(_) => {
                            world.resolve_blocker(&blocker.id);
                            tracker.reset();
                            recovery_attempts = 0;
                            world.execution.consecutive_failures = 0;
                            self.sync_world(&world, cycle);
                            continue;
                        }
                    }
                }
            }

            // Human handoff points (CAPTCHA, permission, missing info...).
            let human_blocker = world
                .open_blockers()
                .into_iter()
                .find(|b| b.kind != BlockerKind::ComputerAccess && (b.requires_user || b.kind.requires_human()))
                .cloned();
            if let Some(blocker) = human_blocker {
                let message = human_blocker_message(&blocker);
                let reason = format!("blocker:{}", blocker.kind.label());
                let nonce = self.new_turn_nonce();
                self.push_timeline(
                    cycle,
                    "handoff",
                    "Waiting for the user",
                    format!("[{}] {}", blocker.kind.label(), blocker.description),
                    json!({ "blocker_id": blocker.id, "kind": blocker.kind }),
                );
                let answered = if blocker.kind == BlockerKind::Captcha {
                    self.wait_for_captcha_clear(
                        UserPrompt::new(message, reason.clone()),
                        &nonce,
                        blocker.tab_id.clone(),
                    )
                    .await
                } else {
                    self.wait_for_prompt(UserPrompt::new(message, reason), &nonce).await
                };
                match answered {
                    None => {
                        terminal = Some(EnginePhase::Stopped);
                        break;
                    }
                    Some(answer) => {
                        let text = answer.trim().to_string();
                        let auto_cleared = text.starts_with('\u{1}');
                        world.resolve_blocker(&blocker.id);
                        if auto_cleared {
                            notes.push(
                                "The human-verification check cleared in the browser panel; Teachflow continued by itself."
                                    .to_string(),
                            );
                            world.push_feedback(
                                "The user completed the human-verification check in the browser panel."
                                    .to_string(),
                            );
                        } else if !text.is_empty() {
                            world.push_feedback(format!(
                                "User resolved the {} blocker: {text}",
                                blocker.kind.label()
                            ));
                            world.spec.preferences.push(format!(
                                "User note after resolving {}: {text}",
                                blocker.kind.label()
                            ));
                            notes.push(format!(
                                "The user resolved the {} blocker and said: {text}",
                                blocker.kind.label()
                            ));
                        } else {
                            world.push_feedback(format!(
                                "The user confirmed the {} blocker is resolved.",
                                blocker.kind.label()
                            ));
                            notes.push(format!(
                                "The user confirmed the {} blocker is resolved.",
                                blocker.kind.label()
                            ));
                        }
                        self.push_timeline(
                            cycle,
                            "blocker_resolved",
                            "User resolved the blocker",
                            format!(
                                "{} — {}",
                                blocker.description,
                                if text.is_empty() { "(confirmed done)".to_string() } else { text }
                            ),
                            json!({ "blocker_id": blocker.id }),
                        );
                        world::mark_observations_stale(
                            &mut world,
                            "a human handoff point was resolved",
                        );
                        if let Ok(tabs) = self.computer.list_tabs().await {
                            sync_tabs(&mut world, &tabs, &self.options, false);
                        }
                        if let Some(tab) = world.active_or_first_tab() {
                            if let Ok(obs) =
                                self.observe_tab(&mut world, &tab, cycle, &mut notes).await
                            {
                                obs_cache.insert(tab, obs);
                            }
                        }
                        tracker.reset();
                        recovery_attempts = 0;
                        world.execution.consecutive_failures = 0;
                        self.sync_world(&world, cycle);
                        continue;
                    }
                }
            }

            // Capability discovery for this turn.
            capabilities = self.computer.capabilities();
            for cap in
                permissions::discover_capabilities(&world.permissions, world.last_observation.as_ref())
            {
                if !capabilities.iter().any(|c| c.id == cap.id) {
                    capabilities.push(cap);
                }
            }
            self.with_state(|s| s.capabilities = capabilities.clone());
            self.emit("capabilities", None);

            // Decision turn.
            let prompt = ctx.build_decision_prompt(
                &world,
                &DecisionExtras {
                    recent_actions: &recent_actions,
                    capabilities: &capabilities,
                    notes: &notes,
                    tool_output: &tool_output,
                    progress: progress_eval.as_ref(),
                },
            );
            let prompt =
                match crate::kernel::excerpt(self.files.state_dir().ok().as_deref(), 3000)
                {
                    Some(canvas) if !canvas.is_empty() => format!(
                        "Canvas — lessons from past tasks in this workspace (persistent memory; use what fits):\n{canvas}\n\n---\n{prompt}"
                    ),
                    _ => prompt,
                };
            // The drive goes last: chat brains recognize decision prompts
            // by their header at the very start and strip the rules that
            // were already sent once — a prefix would defeat that.
            let prompt = format!("{prompt}\n\n---\n{}", crate::canvas::drive_block());
            let _turn_nonce = self.new_turn_nonce();
            let brain = self.current_brain();
            let answer = match self.until_stopped(brain.decide(&prompt, &world)).await {
                Some(answer) => answer,
                None => {
                    terminal = Some(EnginePhase::Stopped);
                    break;
                }
            };
            let decision = match answer {
                Ok(decision) => {
                    brain_errors = 0;
                    decision
                }
                Err(BrainError::NeedsUser(handoff)) => {
                    match self.brain_handoff(handoff, cycle).await {
                        Ok(Gate::Runnable) => continue,
                        Ok(Gate::Stop) => terminal = Some(EnginePhase::Stopped),
                        Err(err) => {
                            error_msg = Some(err.to_string());
                            terminal = Some(EnginePhase::Failed);
                        }
                    }
                    break;
                }
                Err(err @ BrainError::NotConfigured(_)) => {
                    error_msg = Some(err.to_string());
                    terminal = Some(EnginePhase::Failed);
                    break;
                }
                Err(err) => match &err {
                    BrainError::Exhausted => {
                        error_msg = Some(
                            "the brain provider ran out of steps before the task was verified complete"
                                .to_string(),
                        );
                        self.push_timeline(
                            cycle,
                            "brain_error",
                            "Brain exhausted",
                            error_msg.clone().unwrap_or_default(),
                            json!({}),
                        );
                        terminal = Some(EnginePhase::Failed);
                        break;
                    }
                    _ => {
                        brain_errors += 1;
                        let msg = format!("Brain error ({brain_errors} consecutive): {err}");
                        notes.push(msg.clone());
                        self.push_timeline(
                            cycle,
                            "brain_error",
                            "Brain request failed",
                            msg.clone(),
                            json!({}),
                        );
                        if brain_errors >= 3 {
                            error_msg = Some(format!(
                                "the brain provider failed 3 times in a row: {err}"
                            ));
                            terminal = Some(EnginePhase::Failed);
                            break;
                        }
                        if self.options.cycle_delay_ms > 0 {
                            tokio::time::sleep(Duration::from_millis(self.options.cycle_delay_ms))
                                .await;
                        }
                        continue;
                    }
                },
            };

            // Apply metadata updates (plan, facts, requirements, deliverables, blockers).
            let summary = world::apply_decision_updates(&mut world, &decision, &self.observed());
            world.plan.ensure_active_step();
            world.current_subgoal = world.plan.active_step().map(|s| s.id.clone());
            let tool_name = decision
                .action
                .as_ref()
                .map(|a| a.tool_name())
                .unwrap_or("update_state");
            let decision_detail = decision_detail_text(&decision, &summary);
            let input = decision
                .action
                .as_ref()
                .map(|a| action_input(a, &world))
                .unwrap_or(Value::Null);
            self.push_timeline(
                cycle,
                "decision",
                format!("Decision: {tool_name}"),
                decision_detail,
                json!({
                    "tool": tool_name,
                    "has_action": decision.action.is_some(),
                    "needs_computer": decision.needs_computer,
                    "purpose": decision.purpose,
                    "input": input,
                    "new_facts": summary.new_facts,
                    "updated_facts": summary.updated_facts,
                    "requirement_changes": summary.requirement_changes,
                    "deliverable_changes": summary.deliverable_changes,
                    "completed_steps": summary.completed_steps,
                    "plan_replaced": summary.plan_replaced,
                }),
            );
            self.sync_world(&world, cycle);

            let action_opt = decision.action.clone();
            match action_opt {
                None => {
                    let eval = tracker.record(&world, cycle, None, true, None, capabilities.len());
                    progress_eval = Some(eval.clone());
                    self.set_progress(Some(eval.clone()));
                    self.sync_world(&world, cycle);
                    run_recovery!(
                        self, eval, world, cycle, notes, tracker, recovery_attempts, obs_cache,
                        terminal, error_msg
                    );
                }
                Some(ComputerAction::Finish { message }) => {
                    let report = completion::evaluate_completion(
                        &world,
                        true,
                        Some(&message),
                        last_verification.as_ref(),
                    );
                    completion_report = Some(report.clone());
                    self.set_completion(Some(report.clone()));
                    self.push_timeline(
                        cycle,
                        "completion_check",
                        format!("Completion check: {}", report.status.label()),
                        report.summary.clone(),
                        serde_json::to_value(&report).unwrap_or(Value::Null),
                    );
                    let on_claims = report.status == CompletionStatus::CompleteOnClaims;
                    if report.can_finish || (on_claims && claims_challenged) {
                        final_message = Some(message);
                        terminal = Some(EnginePhase::Completed);
                        break;
                    }
                    let mut detail = format!("{} ", report.summary);
                    if !report.unsatisfied_requirements.is_empty() {
                        detail.push_str(&format!(
                            "Unsatisfied requirements: {}. ",
                            report.unsatisfied_requirements.join("; ")
                        ));
                    }
                    if !report.missing_deliverables.is_empty() {
                        detail.push_str(&format!(
                            "Missing deliverables: {}. ",
                            report.missing_deliverables.join("; ")
                        ));
                    }
                    if on_claims {
                        claims_challenged = true;
                        detail.push_str(&format!(
                            "Not confirmed by anything the host observed: {}. For each one, send a requirement_update whose evidence quotes the exact words from a page, file or command output between «guillemets»; look again if you must. If that is impossible, finish again and say so in the message. ",
                            report.claimed_only.join("; ")
                        ));
                    }
                    if !report.open_blockers.is_empty() {
                        detail.push_str(&format!(
                            "Open blockers: {}. ",
                            report.open_blockers.join("; ")
                        ));
                    }
                    let fb = format!(
                        "Finish rejected — the task is not verified complete yet. {detail}"
                    );
                    world.push_feedback(fb.clone());
                    notes.push(fb);
                    self.push_timeline(
                        cycle,
                        "completion_rejected",
                        "Finish rejected — not yet verified",
                        detail,
                        json!({ "status": report.status }),
                    );
                    let eval = tracker.record(&world, cycle, None, false, None, capabilities.len());
                    progress_eval = Some(eval.clone());
                    self.set_progress(Some(eval.clone()));
                    self.sync_world(&world, cycle);
                    run_recovery!(
                        self, eval, world, cycle, notes, tracker, recovery_attempts, obs_cache,
                        terminal, error_msg
                    );
                }
                Some(ComputerAction::AskUser { message, reason }) => {
                    let reason_key = ask_reason_key(reason);
                    let prompt_reason = format!("ask_user:{reason_key}");
                    let prompt_nonce = self.new_turn_nonce();
                    self.push_timeline(
                        cycle,
                        "ask_user",
                        "Waiting for the user",
                        message.clone(),
                        json!({ "reason": prompt_reason }),
                    );
                    match self
                        .wait_for_prompt(
                            UserPrompt::new(message.clone(), prompt_reason),
                            &prompt_nonce,
                        )
                        .await
                    {
                        None => {
                            terminal = Some(EnginePhase::Stopped);
                            break;
                        }
                        Some(answer) => {
                            let text = answer.trim().to_string();
                            if !text.is_empty() {
                                world.push_feedback(format!("User replied: {text}"));
                                world
                                    .spec
                                    .preferences
                                    .push(format!("User input ({reason_key}): {text}"));
                                notes.push(format!(
                                    "The user replied to your question \"{}\": {text}",
                                    truncate_chars(&message, 160)
                                ));
                            } else {
                                world.push_feedback(
                                    "The user replied without additional text (confirmed done)."
                                        .to_string(),
                                );
                                notes.push(format!(
                                    "The user confirmed \"{}\" without extra details.",
                                    truncate_chars(&message, 160)
                                ));
                            }
                            let resolved = resolve_blockers_for_ask(&mut world, reason);
                            self.push_timeline(
                                cycle,
                                "user_reply",
                                "User replied",
                                if text.is_empty() { "(confirmed)".to_string() } else { text },
                                json!({ "reason": reason_key, "resolved_blockers": resolved }),
                            );
                            if reason == AskReason::Login && world.permissions.allow_sign_in {
                                notes.push(
                                    "If the page shows a login form, use sign_in: Teachflow offers the saved login or asks the user once and fills it in."
                                        .to_string(),
                                );
                            }
                            let needs_refresh = matches!(
                                reason,
                                AskReason::Login
                                    | AskReason::Captcha
                                    | AskReason::UiNavigation
                                    | AskReason::MissingTab
                            );
                            if needs_refresh {
                                if matches!(reason, AskReason::Login | AskReason::MissingTab) {
                                    if let Ok(tabs) = self.computer.list_tabs().await {
                                        sync_tabs(&mut world, &tabs, &self.options, false);
                                    }
                                }
                                world::mark_observations_stale(
                                    &mut world,
                                    "the user handled a handoff point",
                                );
                                if let Some(tab) = world.active_or_first_tab() {
                                    if let Ok(obs) =
                                        self.observe_tab(&mut world, &tab, cycle, &mut notes).await
                                    {
                                        obs_cache.insert(tab, obs);
                                    }
                                }
                            }
                            tracker.reset();
                            recovery_attempts = 0;
                            world.execution.consecutive_failures = 0;
                            self.sync_world(&world, cycle);
                            if self.options.cycle_delay_ms > 0 {
                                tokio::time::sleep(Duration::from_millis(
                                    self.options.cycle_delay_ms,
                                ))
                                .await;
                            }
                            continue;
                        }
                    }
                }
                Some(action) => {
                    let tool = action.tool_name();
                    let sig = action.signature();
                    let purpose_owned = if decision.purpose.trim().is_empty() {
                        tool.to_string()
                    } else {
                        decision.purpose.trim().to_string()
                    };
                    let login_refused = self.login_form_refusal(&action, &world);
                    let policy = match login_refused {
                        Some(reason) => PolicyDecision::Deny { reason },
                        None => permissions::check_action(
                        &action,
                        &world.permissions,
                        &world,
                        self.files.workspace(),
                        &purpose_owned,
                    ),
                    };
                    if matches!(policy, PolicyDecision::RequireApproval { .. }) {
                        self.note_last_action_grant(&mut world, &action);
                    }
                    match &policy {
                        PolicyDecision::Allow => {}
                        PolicyDecision::Deny { reason } => {
                            let reason = reason.clone();
                            world::record_failure(&mut world, Some(&action), &reason, cycle);
                            let fb = format!("Policy denied {tool}: {reason}");
                            world.push_feedback(fb.clone());
                            notes.push(fb);
                            recent_actions.push(ActionRecord {
                                action: action.clone(),
                                summary: format!("DENIED by policy: {reason}"),
                                cycle,
                                at: Utc::now(),
                            });
                            trim_recent(&mut recent_actions);
                            self.push_timeline(
                                cycle,
                                "policy_denied",
                                format!("Denied: {tool}"),
                                reason.clone(),
                                json!({ "tool": tool, "reason": reason, "input": input }),
                            );
                            let eval = tracker.record(
                                &world,
                                cycle,
                                Some(&sig),
                                false,
                                None,
                                capabilities.len(),
                            );
                            progress_eval = Some(eval.clone());
                            self.set_progress(Some(eval.clone()));
                            self.sync_world(&world, cycle);
                            run_recovery!(
                                self, eval, world, cycle, notes, tracker, recovery_attempts,
                                obs_cache, terminal, error_msg
                            );
                        }
                        PolicyDecision::RequireApproval { reason } => {
                            let reason = reason.clone();
                            let approval_nonce = self.new_turn_nonce();
                            self.push_timeline(
                                cycle,
                                "approval_requested",
                                format!("Approval required: {tool}"),
                                reason.clone(),
                                json!({ "tool": tool, "reason": reason, "purpose": purpose_owned }),
                            );
                            let pending = PendingApproval::new(
                                action.clone(),
                                purpose_owned.clone(),
                                reason.clone(),
                                cycle,
                            );
                            match self.wait_for_approval(pending, &approval_nonce).await {
                                None => {
                                    terminal = Some(EnginePhase::Stopped);
                                    break;
                                }
                                Some(response) if !response.approved => {
                                    let note = response.note.trim().to_string();
                                    let detail = if note.is_empty() {
                                        "The user denied this action.".to_string()
                                    } else {
                                        format!("The user denied this action: {note}")
                                    };
                                    world::record_failure(&mut world, Some(&action), &detail, cycle);
                                    let fb = format!("Approval denied for {tool}: {detail}");
                                    world.push_feedback(fb.clone());
                                    notes.push(fb);
                                    recent_actions.push(ActionRecord {
                                        action: action.clone(),
                                        summary: format!("DENIED by user: {detail}"),
                                        cycle,
                                        at: Utc::now(),
                                    });
                                    trim_recent(&mut recent_actions);
                                    self.push_timeline(
                                        cycle,
                                        "approval_denied",
                                        format!("Approval denied: {tool}"),
                                        detail,
                                        json!({ "tool": tool, "input": input }),
                                    );
                                    let eval = tracker.record(
                                        &world,
                                        cycle,
                                        Some(&sig),
                                        false,
                                        None,
                                        capabilities.len(),
                                    );
                                    progress_eval = Some(eval.clone());
                                    self.set_progress(Some(eval.clone()));
                                    self.sync_world(&world, cycle);
                                    run_recovery!(
                                        self, eval, world, cycle, notes, tracker, recovery_attempts,
                                        obs_cache, terminal, error_msg
                                    );
                                }
                                Some(response) => {
                                    let note = response.note.trim().to_string();
                                    self.push_timeline(
                                        cycle,
                                        "approval_granted",
                                        format!("Approval granted: {tool}"),
                                        if note.is_empty() {
                                            reason.clone()
                                        } else {
                                            format!("{reason} — user note: {note}")
                                        },
                                        json!({ "tool": tool, "note": note }),
                                    );
                                    if !note.is_empty() {
                                        world.push_feedback(format!("User note on approval: {note}"));
                                        notes.push(format!("User note on approval: {note}"));
                                        world
                                            .spec
                                            .preferences
                                            .push(format!("User note on approval: {note}"));
                                    }
                                }
                            }
                        }
                    }

                    let is_publication =
                        permissions::is_publication(&action, &world, &purpose_owned);
                    let target_tab = action
                        .tab_id()
                        .map(str::to_string)
                        .or_else(|| world.active_or_first_tab());
                    let prev_obs = target_tab.as_ref().and_then(|t| obs_cache.get(t)).cloned();
                    let mut opened_tab_id: Option<String> = None;
                    let was_authorized = target_tab
                        .as_deref()
                        .map(|t| world.is_authorized_tab(t))
                        .unwrap_or(false);

                    // What the user can open to see the result of this step.
                    let mut shown = json!({});
                    // Signing in is done by Teachflow itself, with the sign-in card.
                    let mut own_result: Option<Option<ActionResult>> = None;
                    if let ComputerAction::SignIn { tab_id, .. } | ComputerAction::SignUp { tab_id } = &action {
                        let tab = tab_id.clone();
                        let why = purpose_owned.clone();
                        let sign_up = matches!(action, ComputerAction::SignUp { .. });
                        match self.sign_in_action(&mut world, Some(tab), cycle, &why, sign_up, &mut notes).await {
                            SignInOutcomeOfAction::Report(report) => own_result = Some(Some(report.to_result())),
                            SignInOutcomeOfAction::Refresh => {
                                // The page was read again: decide afresh.
                                world::record_action(&mut world, &action, "looked at the page again", cycle);
                                self.sync_world(&world, cycle);
                                continue;
                            }
                            SignInOutcomeOfAction::Stopped => own_result = Some(None),
                        }
                        if matches!(own_result, Some(None)) {
                            terminal = Some(EnginePhase::Stopped);
                            break;
                        }
                        if let Some(tab) = action.tab_id().map(str::to_string).or_else(|| world.active_or_first_tab()) {
                            if world.is_authorized_tab(&tab) {
                                if let Ok(obs) = self.observe_tab(&mut world, &tab, cycle, &mut notes).await {
                                    obs_cache.insert(tab, obs);
                                }
                            }
                        }
                    }
                    let outcome = if let Some(done) = own_result {
                        match done {
                            Some(res) if res.ok => {
                                shown = shown_result(&action, &res);
                                ExecOutcome::Success(res)
                            }
                            Some(res) => {
                                shown = shown_result(&action, &res);
                                ExecOutcome::Failure(res.summary)
                            }
                            None => ExecOutcome::Failure("stopped".to_string()),
                        }
                    } else if let ComputerAction::Observe { tab_id, .. } = &action {
                        let resolved = tab_id.clone().or_else(|| world.active_or_first_tab());
                        match resolved {
                            None => ExecOutcome::Failure(
                                "no authorized tab is open to observe".to_string(),
                            ),
                            Some(tab_id) => {
                                if !world.is_authorized_tab(&tab_id) {
                                    ExecOutcome::Failure(format!(
                                        "tab '{tab_id}' is not authorized"
                                    ))
                                } else {
                                    match self
                                        .observe_tab(&mut world, &tab_id, cycle, &mut notes)
                                        .await
                                    {
                                        Ok(obs) => {
                                            let mut res = ActionResult::ok(format!(
                                                "Observed {} — \"{}\" ({} elements, hash {})",
                                                obs.url,
                                                obs.title,
                                                obs.elements.len(),
                                                obs.content_hash.chars().take(8).collect::<String>()
                                            ));
                                            res.data = json!({
                                                "observation_id": obs.id,
                                                "tab_id": tab_id,
                                                "content_hash": obs.content_hash,
                                                "elements": obs.elements.len(),
                                                "url": obs.url
                                            });
                                            obs_cache.insert(tab_id, obs);
                                            ExecOutcome::Success(res)
                                        }
                                        Err(e) => ExecOutcome::Failure(e),
                                    }
                                }
                            }
                        }
                    } else {
                        self.computer
                            .set_allow_outside(world.permissions.allow_outside_workspace);
                        // A command can run for minutes; stop must not wait for it.
                        let Some(done) = self.until_stopped(self.computer.execute(&action)).await else {
                            terminal = Some(EnginePhase::Stopped);
                            break;
                        };
                        match done {
                            Ok(res) if res.ok => {
                                shown = shown_result(&action, &res);
                                ExecOutcome::Success(res)
                            }
                            Ok(res) => {
                                shown = shown_result(&action, &res);
                                // A failing build explains itself in its output.
                                self.keep_tool_output(&action, &res, &mut tool_output);
                                ExecOutcome::Failure(res.summary)
                            }
                            Err(e) => ExecOutcome::Failure(e.to_string()),
                        }
                    };

                    if let ExecOutcome::Success(res) = &outcome {
                        self.note_page_notice(&action, res);
                    }

                    let result = match outcome {
                        ExecOutcome::Failure(err_text) => {
                            world::record_failure(&mut world, Some(&action), &err_text, cycle);
                            let fb = format!("{tool} failed: {err_text}");
                            world.push_feedback(fb.clone());
                            notes.push(fb);
                            recent_actions.push(ActionRecord {
                                action: action.clone(),
                                summary: format!("FAILED: {err_text}"),
                                cycle,
                                at: Utc::now(),
                            });
                            trim_recent(&mut recent_actions);
                            self.push_timeline(
                                cycle,
                                "action_failed",
                                format!("Action failed: {tool}"),
                                err_text.clone(),
                                json!({ "tool": tool, "error": err_text, "input": input, "result": shown }),
                            );
                            let eval = tracker.record(
                                &world,
                                cycle,
                                Some(&sig),
                                false,
                                None,
                                capabilities.len(),
                            );
                            progress_eval = Some(eval.clone());
                            self.set_progress(Some(eval.clone()));
                            self.sync_world(&world, cycle);
                            run_recovery!(
                                self, eval, world, cycle, notes, tracker, recovery_attempts,
                                obs_cache, terminal, error_msg
                            );
                        }
                        ExecOutcome::Success(res) => res,
                    };

                    world::record_action(&mut world, &action, &result.summary, cycle);
                    world::record_success(&mut world);
                    world.permissions.total_actions = world.permissions.total_actions.saturating_add(1);
                    if is_publication {
                        world.permissions.publications_used =
                            world.permissions.publications_used.saturating_add(1);
                    }
                    recent_actions.push(ActionRecord {
                        action: action.clone(),
                        summary: result.summary.clone(),
                        cycle,
                        at: Utc::now(),
                    });
                    trim_recent(&mut recent_actions);
                    self.push_timeline(
                        cycle,
                        "action",
                        format!("{tool}: {}", truncate_chars(&result.summary, 120)),
                        format!("{} | purpose: {}", result.summary, purpose_owned),
                        json!({
                            "tool": tool,
                            "ok": true,
                            "mutated": result.mutated,
                            "navigated": result.navigated,
                            "is_publication": is_publication,
                            "input": input,
                            "result": shown
                        }),
                    );

                    if let Some(artifact) = &result.artifact {
                        world::link_artifact_to_deliverable(&mut world, artifact);
                        let rel = self.files.relative_display(Path::new(&artifact.path));
                        self.push_timeline(
                            cycle,
                            "artifact",
                            format!("Artifact: {}", artifact.name),
                            format!(
                                "{} artifact, {} bytes, saved at {}",
                                artifact.kind, artifact.bytes, rel
                            ),
                            json!({
                                "artifact_id": artifact.id,
                                "name": artifact.name,
                                "kind": artifact.kind,
                                "path": rel
                            }),
                        );
                        if let Ok(shots_dir) = self.files.screenshots_dir() {
                            if Path::new(&artifact.path).starts_with(&shots_dir) {
                                self.note_screenshot(&artifact.path);
                            }
                        }
                    }

                    self.keep_tool_output(&action, &result, &mut tool_output);

                    // Action-specific environment updates.
                    let mut opened_obs: Option<Observation> = None;
                    let mut needs_sync = false;
                    match &action {
                        ComputerAction::OpenTab { .. } => {
                            needs_sync = true;
                            if let Some(tab_value) = result.data.get("tab").cloned() {
                                if let Ok(mut info) = serde_json::from_value::<TabInfo>(tab_value) {
                                    if is_brain_tab_info(&info, &self.options) {
                                        info.is_brain_tab = true;
                                    }
                                    world::note_tab_created(&mut world, &info, None);
                                    if info.is_brain_tab {
                                        if let Some(p) = world.permissions.tab_mut(&info.id) {
                                            p.authorized = false;
                                            p.is_brain_tab = true;
                                        }
                                        if let Some(t) = world.environment.tab_mut(&info.id) {
                                            t.authorized = false;
                                            t.is_brain_tab = true;
                                        }
                                    }
                                    world.environment.active_tab_id = Some(info.id.clone());
                                    self.push_timeline(
                                        cycle,
                                        "tab_opened",
                                        "Opened tab",
                                        format!(
                                            "{} — {}",
                                            info.url,
                                            if info.title.is_empty() { info.url.clone() } else { info.title.clone() }
                                        ),
                                        json!({ "tab_id": info.id, "url": info.url }),
                                    );
                                    opened_tab_id = Some(info.id.clone());
                                    if !info.is_brain_tab {
                                        match self
                                            .observe_tab(&mut world, &info.id, cycle, &mut notes)
                                            .await
                                        {
                                            Ok(obs) => {
                                                obs_cache.insert(info.id.clone(), obs.clone());
                                                opened_obs = Some(obs);
                                            }
                                            Err(e) => notes.push(format!(
                                                "Opened tab {} but could not observe it: {e}",
                                                info.id
                                            )),
                                        }
                                    }
                                } else {
                                    notes.push(
                                        "open_tab succeeded but the result did not include tab metadata."
                                            .to_string(),
                                    );
                                }
                            }
                        }
                        ComputerAction::CloseTab { tab_id } => {
                            needs_sync = true;
                            let closed = tab_id.clone();
                            world::note_tab_closed(&mut world, &closed);
                            obs_cache.remove(&closed);
                            if world.environment.active_tab_id.is_none() {
                                world.environment.active_tab_id = world
                                    .permissions
                                    .tabs
                                    .iter()
                                    .find(|p| p.authorized && !p.is_brain_tab)
                                    .map(|p| p.tab_id.clone());
                            }
                            self.push_timeline(
                                cycle,
                                "tab_closed",
                                "Closed tab",
                                closed,
                                json!({}),
                            );
                        }
                        ComputerAction::Navigate { tab_id, url } => {
                            let final_url = result
                                .data
                                .get("url")
                                .and_then(|v| v.as_str())
                                .or_else(|| result.data.get("final_url").and_then(|v| v.as_str()))
                                .unwrap_or(url)
                                .to_string();
                            world::authorize_origin(&mut world, tab_id, &final_url);
                            if let Some(env_tab) = world.environment.tab_mut(tab_id) {
                                env_tab.url = final_url.clone();
                                let origin = origin_of(&final_url);
                                if !origin.is_empty() {
                                    env_tab.origin = origin;
                                }
                            }
                            world.environment.active_tab_id = Some(tab_id.clone());
                            needs_sync = true;
                        }
                        ComputerAction::Click { .. }
                        | ComputerAction::DoubleClick { .. }
                        | ComputerAction::Press { .. }
                        | ComputerAction::Download { .. } => {
                            needs_sync = true;
                        }
                        _ => {}
                    }
                    if needs_sync {
                        match self.computer.list_tabs().await {
                            Ok(tabs) => {
                                let before = world.environment.active_tab_id.clone();
                                sync_tabs(&mut world, &tabs, &self.options, false);
                                if let Some(active) = &before {
                                    if world.is_authorized_tab(active) {
                                        world.environment.active_tab_id = Some(active.clone());
                                    }
                                }
                                let live: Vec<String> =
                                    tabs.iter().map(|t| t.id.clone()).collect();
                                obs_cache.retain(|k, _| live.contains(k));
                            }
                            Err(e) => notes.push(format!("Tab sync after {tool} failed: {e}")),
                        }
                        if let Some(tab_id) = target_tab.as_deref().filter(|_| was_authorized) {
                            if let Gate::Stop =
                                self.confirm_new_site(&mut world, tab_id, cycle, &mut notes).await
                            {
                                terminal = Some(EnginePhase::Stopped);
                                break;
                            }
                        }
                    }

                    // Post-action observation so the next decision sees real results.
                    let post_tab: Option<Option<String>> = match &action {
                        ComputerAction::Navigate { tab_id, .. }
                        | ComputerAction::Click { tab_id, .. }
                        | ComputerAction::DoubleClick { tab_id, .. }
                        | ComputerAction::Hover { tab_id, .. }
                        | ComputerAction::Press { tab_id, .. }
                        | ComputerAction::SelectOption { tab_id, .. }
                        | ComputerAction::UploadFile { tab_id, .. }
                        | ComputerAction::Download { tab_id, .. }
                        | ComputerAction::TypeText { tab_id, .. }
                        | ComputerAction::Scroll { tab_id, .. } => Some(Some(tab_id.clone())),
                        ComputerAction::Wait { tab_id, .. } => {
                            Some(tab_id.clone().or_else(|| world.active_or_first_tab()))
                        }
                        _ => None,
                    };
                    let mut post_obs: Option<Observation> = opened_obs.clone();
                    if let Some(Some(tab_id)) = post_tab {
                        if world.is_authorized_tab(&tab_id) {
                            match self
                                .observe_tab(&mut world, &tab_id, cycle, &mut notes)
                                .await
                            {
                                Ok(obs) => {
                                    obs_cache.insert(tab_id, obs.clone());
                                    post_obs = Some(obs);
                                }
                                Err(e) => notes.push(format!(
                                    "Post-action observation of {tab_id} failed: {e}"
                                )),
                            }
                        }
                    }
                    let _ = &post_obs;

                    // Expected-outcome verification.
                    let mut this_verification: Option<VerificationResult> = None;
                    let mut this_verification_failed = false;
                    if let Some(expected) = &decision.expected_outcome {
                        if !matches!(
                            &action,
                            ComputerAction::Observe { .. }
                                | ComputerAction::ListTabs
                                | ComputerAction::AskUser { .. }
                                | ComputerAction::Finish { .. }
                        ) {
                            let is_open = matches!(&action, ComputerAction::OpenTab { .. });
                            let verify_tab = if is_open {
                                opened_tab_id.clone()
                            } else {
                                action
                                    .tab_id()
                                    .map(str::to_string)
                                    .or_else(|| world.active_or_first_tab())
                            };
                            let prev_for_verify: Option<Observation> =
                                if is_open { None } else { prev_obs.clone() };
                            let cur_for_verify: Option<Observation> = verify_tab
                                .as_ref()
                                .and_then(|t| obs_cache.get(t))
                                .cloned();
                            let mut verification = progress::evaluate_expectation(
                                expected,
                                &result,
                                prev_for_verify.as_ref(),
                                cur_for_verify.as_ref(),
                            );
                            if verification.reached {
                                let mut ev = Evidence::new(
                                    format!(
                                        "Verified outcome: {} — {}",
                                        expected.description, verification.observation
                                    ),
                                    format!("verification:{tool}"),
                                    true,
                                );
                                ev.observation_id =
                                    cur_for_verify.as_ref().map(|o| o.id.clone());
                                ev.artifact_id = result.artifact.as_ref().map(|a| a.id.clone());
                                let ev_id = ev.id.clone();
                                world.add_evidence(ev);
                                verification.evidence_ids = vec![ev_id];
                            } else {
                                this_verification_failed = true;
                                let warning = format!(
                                    "Expected outcome not reached for {tool}: {}",
                                    verification
                                        .discrepancy
                                        .clone()
                                        .unwrap_or_else(|| expected.description.clone())
                                );
                                notes.push(warning.clone());
                                world.push_feedback(warning);
                            }
                            let title = if verification.reached {
                                format!(
                                    "Expected outcome reached ({:.0}%)",
                                    verification.confidence * 100.0
                                )
                            } else {
                                "Expected outcome not reached".to_string()
                            };
                            let detail = if verification.reached {
                                format!("{} — {}", expected.description, verification.observation)
                            } else {
                                verification
                                    .discrepancy
                                    .clone()
                                    .unwrap_or_else(|| expected.description.clone())
                            };
                            self.push_timeline(
                                cycle,
                                "verification",
                                title,
                                detail,
                                json!({
                                    "reached": verification.reached,
                                    "confidence": verification.confidence,
                                    "expected": expected.description,
                                    "kind": expected.kind,
                                    "evidence_ids": verification.evidence_ids
                                }),
                            );
                            last_verification = Some(verification.clone());
                            self.set_verification(Some(verification.clone()));
                            this_verification = Some(verification);
                        }
                    }

                    let consequential = permissions::action_is_mutating(&action);
                    let should_track = consequential || this_verification_failed;
                    self.sync_world(&world, cycle);
                    if should_track {
                        let eval = tracker.record(
                            &world,
                            cycle,
                            Some(&sig),
                            true,
                            this_verification.as_ref(),
                            capabilities.len(),
                        );
                        progress_eval = Some(eval.clone());
                        self.set_progress(Some(eval.clone()));
                        run_recovery!(
                            self, eval, world, cycle, notes, tracker, recovery_attempts, obs_cache,
                            terminal, error_msg
                        );
                    } else {
                        // Successful read-only action: no stagnation accounting.
                        if self.options.cycle_delay_ms > 0 {
                            tokio::time::sleep(Duration::from_millis(
                                self.options.cycle_delay_ms,
                            ))
                            .await;
                        }
                        continue;
                    }
                }
            }
        }

        let phase = terminal.unwrap_or(EnginePhase::Failed);
        if phase == EnginePhase::Failed && error_msg.is_none() {
            error_msg = Some("the engine stopped before the task was verified complete".into());
        }
        if let Ok(state_dir) = self.files.state_dir() {
            let outcome = match phase {
                EnginePhase::Completed => "completed",
                EnginePhase::Failed => "failed",
                EnginePhase::Stopped => "stopped",
                _ => "ended",
            };
            let steps: Vec<String> = world.plan.steps.iter().map(|s| s.title.clone()).collect();
            crate::kernel::record(
                &state_dir,
                &world.goal,
                outcome,
                &steps,
                final_message.as_deref().or(error_msg.as_deref()).unwrap_or(""),
            );
            if matches!(phase, EnginePhase::Completed | EnginePhase::Failed) {
                // Growth: a finished task also drafts a reusable skill
                // from itself, filed under ~/.teachflow/skills/auto-*.
                // A failed task teaches too — its draft is a lesson in
                // what to avoid, so mistakes are only paid for once.
                if let Some(home) = &self.options.home {
                    let _ = crate::kernel::draft(
                        home,
                        &world.goal,
                        outcome,
                        &steps,
                        final_message.as_deref().or(error_msg.as_deref()).unwrap_or(""),
                    );
                }
            }
        }
        self.finalize_run(
            world,
            phase,
            final_message,
            error_msg,
            completion_report,
            last_verification,
            progress_eval,
        );
    }
}

// ---------------------------------------------------------------------------
// Free helpers
// ---------------------------------------------------------------------------

fn truncate_chars(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn trim_recent(recent: &mut Vec<ActionRecord>) {
    const KEEP: usize = 14;
    if recent.len() > KEEP {
        let overflow = recent.len() - KEEP;
        recent.drain(0..overflow);
    }
}

fn push_question(questions: &mut Vec<String>, question: &str) {
    let q = question.trim();
    if q.is_empty() {
        return;
    }
    let key = q.to_lowercase();
    if questions
        .iter()
        .any(|existing| existing.to_lowercase().contains(&key) || key.contains(&existing.to_lowercase()))
    {
        return;
    }
    questions.push(q.to_string());
}

fn decision_detail_text(decision: &BrainDecision, summary: &WorldUpdateSummary) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !decision.state_assessment.trim().is_empty() {
        parts.push(decision.state_assessment.trim().to_string());
    }
    if !decision.purpose.trim().is_empty() {
        parts.push(format!("Purpose: {}", decision.purpose.trim()));
    }
    let mut changes: Vec<String> = Vec::new();
    if summary.new_facts > 0 {
        changes.push(format!("{} new fact(s)", summary.new_facts));
    }
    if summary.updated_facts > 0 {
        changes.push(format!("{} updated fact(s)", summary.updated_facts));
    }
    if summary.requirement_changes > 0 {
        changes.push(format!("{} requirement change(s)", summary.requirement_changes));
    }
    if summary.deliverable_changes > 0 {
        changes.push(format!("{} deliverable change(s)", summary.deliverable_changes));
    }
    if !summary.completed_steps.is_empty() {
        changes.push(format!("completed steps: {}", summary.completed_steps.join(", ")));
    }
    if summary.plan_replaced {
        changes.push("plan replaced".to_string());
    }
    if !summary.resolved_blockers.is_empty() {
        changes.push(format!("resolved blockers: {}", summary.resolved_blockers.len()));
    }
    if let Some(b) = &summary.blocker_added {
        changes.push(format!("blocker added: {b}"));
    }
    if !changes.is_empty() {
        parts.push(format!("Updates: {}", changes.join("; ")));
    }
    if let Some(note) = decision.note.as_ref().filter(|n| !n.trim().is_empty()) {
        parts.push(format!("Note: {}", note.trim()));
    }
    if parts.is_empty() {
        "State updated.".to_string()
    } else {
        parts.join("\n")
    }
}

/// The answer to a message that asks for nothing else.
fn plain_reply(analysis: &GoalAnalysis) -> Option<String> {
    let reply = analysis.reply.as_deref()?.trim();
    let nothing_to_do = analysis.initial_plan.is_empty() && !analysis.needs_clarification;
    (nothing_to_do && !reply.is_empty()).then(|| reply.to_string())
}

/// What an action works on, for showing it to the user. File contents are left
/// out; the result shows them as a diff.
fn action_input(action: &ComputerAction, world: &WorldState) -> Value {
    let mut input = serde_json::to_value(action).unwrap_or(Value::Null);
    let Some(map) = input.as_object_mut() else {
        return input;
    };
    for key in ["tool", "content", "old_text", "new_text"] {
        map.remove(key);
    }
    map.retain(|_, value| !value.is_null());
    for value in map.values_mut() {
        if let Some(text) = value.as_str() {
            *value = json!(truncate_chars(text, 2_000));
        }
    }
    let element = action.ref_id().and_then(|ref_id| {
        let seen = world.last_observation.as_ref()?;
        (Some(seen.tab_id.as_str()) == action.tab_id()).then(|| seen.element(ref_id))?
    });
    if let Some(element) = element {
        let name = [&element.label, &element.text].into_iter().find(|t| !t.trim().is_empty());
        if let Some(name) = name {
            map.insert("element".into(), json!(truncate_chars(name.trim(), 120)));
        }
    }
    input
}

/// The part of a result that the user can open under a step.
fn shown_result(action: &ComputerAction, result: &ActionResult) -> Value {
    const MAX: usize = 8_000;
    let data = &result.data;
    let text = |key: &str| data[key].as_str().unwrap_or("").trim_end();
    // The end of a long output usually has the reason or the summary.
    let tail = |text: &str| {
        let count = text.chars().count();
        if count <= MAX {
            text.to_string()
        } else {
            format!("…\n{}", text.chars().skip(count - MAX).collect::<String>())
        }
    };
    match action {
        ComputerAction::TerminalExec { .. }
        | ComputerAction::TerminalSpawn { .. }
        | ComputerAction::TerminalRead { .. } => {
            let parts: Vec<&str> = [text("stdout"), text("stderr")].into_iter().filter(|t| !t.is_empty()).collect();
            json!({
                "output": tail(&parts.join("\n")),
                "exit_code": data["exit_code"],
                "duration_ms": data["duration_ms"],
                "timed_out": data["timed_out"],
                "job_id": data["job_id"],
            })
        }
        ComputerAction::WriteFile { .. } | ComputerAction::EditFile { .. } => json!({ "diff": data["diff"] }),
        ComputerAction::ReadFile { .. } => json!({ "lines": text("content").lines().count() }),
        ComputerAction::SignIn { .. } | ComputerAction::SignUp { .. } => json!({ "signed_in": data["signed_in"], "account": data["account"], "site": data["site"], "saved": data["saved_for_next_time"] }),
        ComputerAction::ExtractText { .. } => json!({ "output": truncate_chars(text("text"), MAX) }),
        ComputerAction::ListDir { .. } => json!({ "output": tool_output_text(action, result).map(|t| truncate_chars(&t, MAX)) }),
        ComputerAction::ObserveScreen
        | ComputerAction::ClickAt { .. }
        | ComputerAction::TypeOnScreen { .. }
        | ComputerAction::PressOnScreen { .. } => json!({ "picture": data["path"], "screen": true }),
        ComputerAction::LaunchApp { .. } => json!({ "program": data["program"], "pid": data["pid"], "on_screen": data["on_screen"] }),
        ComputerAction::SearchFiles { .. } | ComputerAction::ListFiles => {
            json!({ "output": tool_output_text(action, result).map(|t| truncate_chars(&t, MAX)) })
        }
        _ => json!({}),
    }
}

/// The readable part of a tool result, if it has one. The context manager
/// decides how much of it fits into the next prompt.
fn tool_output_text(action: &ComputerAction, result: &ActionResult) -> Option<String> {
    let mut notes: Vec<String> = Vec::new();
    let data = &result.data;
    let clip = |text: &str, max: usize| -> String {
        let t = text.trim();
        if t.chars().count() <= max {
            t.to_string()
        } else {
            let mut out: String = t.chars().take(max).collect();
            out.push_str("… [cut here; read the rest in parts, for example with sed -n]");
            out
        }
    };
    match action {
        ComputerAction::ReadFile { path } => {
            if let Some(content) = data.get("content").and_then(|v| v.as_str()) {
                notes.push(format!(
                    "Content of {path} ({} chars):\n{}",
                    content.chars().count(),
                    clip(content, 40_000)
                ));
            }
        }
        ComputerAction::ExtractText { .. } => {
            if let Some(text) = data.get("text").and_then(|v| v.as_str()) {
                notes.push(format!(
                    "Extracted text ({} chars):\n{}",
                    text.chars().count(),
                    clip(text, 20_000)
                ));
            }
        }
        ComputerAction::ListTabs => {
            if let Some(tabs) = data.get("tabs").and_then(|v| v.as_array()) {
                let lines: Vec<String> = tabs
                    .iter()
                    .map(|t| {
                        format!(
                            "- [{}] {} — {}",
                            t.get("id").and_then(|v| v.as_str()).unwrap_or("?"),
                            t.get("title").and_then(|v| v.as_str()).unwrap_or(""),
                            t.get("url").and_then(|v| v.as_str()).unwrap_or("")
                        )
                    })
                    .collect();
                notes.push(format!("Open browser tabs:\n{}", lines.join("\n")));
            }
        }
        ComputerAction::SearchFiles { query, .. } => {
            let hits = data.get("hits").and_then(|v| v.as_array()).cloned().unwrap_or_default();
            let lines: Vec<String> = hits
                .iter()
                .map(|h| {
                    format!(
                        "{}:{}: {}",
                        h["path"].as_str().unwrap_or("?"),
                        h["line"],
                        h["text"].as_str().unwrap_or("").trim()
                    )
                })
                .collect();
            notes.push(if lines.is_empty() {
                format!("No file contains \"{query}\".")
            } else {
                format!("Matches for \"{query}\" (file:line: text):\n{}", lines.join("\n"))
            });
        }
        ComputerAction::ListFiles { .. } => {
            if let Some(files) = data.get("files").and_then(|v| v.as_array()) {
                let lines: Vec<String> = files
                    .iter()
                    .map(|f| {
                        format!(
                            "- {} ({} bytes{})",
                            f.get("path").and_then(|v| v.as_str()).unwrap_or("?"),
                            f.get("bytes").and_then(|v| v.as_u64()).unwrap_or(0),
                            if f.get("is_dir").and_then(|v| v.as_bool()).unwrap_or(false) {
                                ", dir"
                            } else {
                                ""
                            }
                        )
                    })
                    .collect();
                let shown = if lines.len() > 80 {
                    format!("{}\n… and {} more", lines[..80].join("\n"), lines.len() - 80)
                } else {
                    lines.join("\n")
                };
                notes.push(format!("Workspace files:\n{shown}"));
            }
        }
        ComputerAction::ListDir { .. } => {
            if let Some(entries) = data.get("entries").and_then(|v| v.as_array()) {
                let folder = data.get("folder").and_then(|v| v.as_str()).unwrap_or("");
                let lines: Vec<String> = entries
                    .iter()
                    .take(120)
                    .map(|f| {
                        format!(
                            "- {} ({}, {} bytes)",
                            f.get("path").and_then(|v| v.as_str()).unwrap_or("?"),
                            f.get("kind").and_then(|v| v.as_str()).unwrap_or("file"),
                            f.get("bytes").and_then(|v| v.as_u64()).unwrap_or(0),
                        )
                    })
                    .collect();
                notes.push(format!("Folder {folder}:\n{}", lines.join("\n")));
            }
        }
        ComputerAction::ObserveScreen
        | ComputerAction::ClickAt { .. }
        | ComputerAction::TypeOnScreen { .. }
        | ComputerAction::PressOnScreen { .. } => {
            if let Some(grid) = data.pointer("/screen/grid").and_then(|v| v.as_str()) {
                notes.push(grid.to_string());
            }
        }
        ComputerAction::TerminalExec { .. } | ComputerAction::TerminalRead { .. } => {
            let job_id = data.get("job_id").and_then(|v| v.as_str()).unwrap_or("-");
            let exit = data
                .get("exit_code")
                .and_then(|v| v.as_i64())
                .map(|c| c.to_string())
                .unwrap_or_else(|| "running".to_string());
            let stdout = data.get("stdout").and_then(|v| v.as_str()).unwrap_or("");
            let stderr = data.get("stderr").and_then(|v| v.as_str()).unwrap_or("");
            let running = data.get("running").and_then(|v| v.as_bool()).unwrap_or(false);
            let mut text = format!(
                "Terminal job {job_id} (exit: {exit}{}):\n",
                if running { ", running" } else { "" }
            );
            if !stdout.trim().is_empty() {
                text.push_str(&format!("stdout:\n{}\n", clip(stdout, 20_000)));
            }
            if !stderr.trim().is_empty() {
                text.push_str(&format!("stderr:\n{}\n", clip(stderr, 12_000)));
            }
            notes.push(text);
        }
        ComputerAction::TerminalSpawn { .. } => {
            if let Some(job_id) = data.get("job_id").and_then(|v| v.as_str()) {
                notes.push(format!("Started background terminal job {job_id}."));
            }
        }
        ComputerAction::TerminalListJobs => {
            if let Some(jobs) = data.get("jobs").and_then(|v| v.as_array()) {
                let lines: Vec<String> = jobs
                    .iter()
                    .map(|j| {
                        format!(
                            "- {} [{}] exit={} $ {}",
                            j.get("job_id").and_then(|v| v.as_str()).unwrap_or("?"),
                            if j.get("running").and_then(|v| v.as_bool()).unwrap_or(false) {
                                "running"
                            } else {
                                "done"
                            },
                            j.get("exit_code")
                                .and_then(|v| v.as_i64())
                                .map(|c| c.to_string())
                                .unwrap_or_else(|| "-".into()),
                            clip(j.get("command").and_then(|v| v.as_str()).unwrap_or(""), 120)
                        )
                    })
                    .collect();
                notes.push(format!("Terminal jobs:\n{}", lines.join("\n")));
            }
        }
        _ => {}
    }
    notes.pop()
}

fn human_blocker_message(blocker: &Blocker) -> String {
    match blocker.kind {
        BlockerKind::ComputerAccess => format!(
            "This task needs the computer itself.\n\n{}\n\nYou decide: allow it, allow it this once, or keep the work inside the project folder.",
            blocker.description
        ),
        BlockerKind::Authentication => format!(
            "This site asks you to sign in.\n\n{}\n\nSign in in the browser panel, or tell me how to proceed.",
            blocker.description
        ),
        BlockerKind::Captcha => format!(
            "A CAPTCHA / human-verification challenge is blocking me.\n\n{}\n\nTeachflow has handed you the page and paused its own computer use. Solve the check in the browser panel — Teachflow continues by itself as soon as the check is gone (or press Done to continue now).",
            blocker.description
        ),
        BlockerKind::Permission => format!(
            "I need your permission or access to continue.\n\n{}\n\nPlease grant access in the browser or application, then confirm here.",
            blocker.description
        ),
        BlockerKind::MissingInformation => format!(
            "I need some information from you to continue.\n\n{}\n\nPlease reply with the details.",
            blocker.description
        ),
        BlockerKind::MissingApplication => format!(
            "Something I need is not available in the current environment.\n\n{}\n\nPlease open it or tell me how to proceed.",
            blocker.description
        ),
        _ => format!(
            "I need your help to continue.\n\n{}\n\nPlease resolve this and confirm here, or tell me how to proceed.",
            blocker.description
        ),
    }
}

fn ask_reason_key(reason: AskReason) -> &'static str {
    match reason {
        AskReason::Login => "login",
        AskReason::Captcha => "captcha",
        AskReason::Permission => "permission",
        AskReason::MissingTab => "missing_tab",
        AskReason::UserChoice => "user_choice",
        AskReason::UiNavigation => "ui_navigation",
        AskReason::ComputerAccess => "computer_access",
    }
}

fn resolve_blockers_for_ask(world: &mut WorldState, reason: AskReason) -> Vec<String> {
    let kinds: &[BlockerKind] = match reason {
        AskReason::Login => &[BlockerKind::Authentication],
        AskReason::Captcha => &[BlockerKind::Captcha],
        AskReason::Permission => &[BlockerKind::Permission],
        AskReason::MissingTab => &[BlockerKind::MissingApplication],
        AskReason::UserChoice => &[BlockerKind::MissingInformation, BlockerKind::Other],
        AskReason::UiNavigation => &[BlockerKind::UnexpectedDialog, BlockerKind::Other],
        AskReason::ComputerAccess => &[BlockerKind::ComputerAccess],
    };
    let ids: Vec<String> = world
        .open_blockers()
        .into_iter()
        .filter(|b| {
            kinds.contains(&b.kind)
                || (matches!(reason, AskReason::UserChoice | AskReason::UiNavigation)
                    && b.requires_user)
        })
        .map(|b| b.id.clone())
        .collect();
    for id in &ids {
        world.resolve_blocker(id);
    }
    ids
}

fn is_brain_tab_info(info: &TabInfo, options: &EngineOptions) -> bool {
    if info.is_brain_tab {
        return true;
    }
    if let Some(brain_id) = &options.brain_tab_id {
        if brain_id == &info.id {
            return true;
        }
    }
    options
        .brain_url_markers
        .iter()
        .any(|marker| url_matches_marker(&info.url, marker))
}

fn sync_tabs(
    world: &mut WorldState,
    tabs: &[TabInfo],
    options: &EngineOptions,
    authorize_untracked: bool,
) {
    let live: Vec<String> = tabs.iter().map(|t| t.id.clone()).collect();
    let removed: Vec<String> = world
        .permissions
        .tabs
        .iter()
        .map(|p| p.tab_id.clone())
        .filter(|id| !live.contains(id))
        .collect();
    for id in removed {
        world::note_tab_closed(world, &id);
    }

    for info in tabs {
        let is_brain = is_brain_tab_info(info, options);
        if let Some(p) = world.permissions.tab_mut(&info.id) {
            p.is_brain_tab = is_brain;
            if is_brain {
                p.authorized = false;
            }
            let authorized = p.authorized;
            if !info.title.trim().is_empty() {
                p.name = info.title.clone();
            }
            if let Some(t) = world.environment.tab_mut(&info.id) {
                t.is_brain_tab = is_brain;
                t.authorized = authorized;
            }
        } else {
            let origin = origin_of(&info.url);
            let named = options.initial_tab_ids.contains(&info.id);
            let authorized = (authorize_untracked || named) && !is_brain;
            world.permissions.tabs.push(TabPermission {
                tab_id: info.id.clone(),
                name: info.title.clone(),
                origins: if origin.is_empty() {
                    Vec::new()
                } else {
                    vec![origin.clone()]
                },
                authorized,
                is_brain_tab: is_brain,
                typed_origins: Vec::new(),
            });
            world.environment.tabs.push(TabState {
                id: info.id.clone(),
                name: info.title.clone(),
                url: info.url.clone(),
                origin,
                authorized,
                is_brain_tab: is_brain,
                last_observation_id: None,
                last_content_hash: None,
                last_screenshot_path: None,
                last_seen_at: None,
            });
        }
        if let Some(t) = world.environment.tab_mut(&info.id) {
            if !info.url.is_empty() && t.url != info.url {
                t.url = info.url.clone();
                let origin = origin_of(&info.url);
                if !origin.is_empty() && !t.origin.eq_ignore_ascii_case(&origin) {
                    // Navigation to a new origin requires re-authorization.
                    if let Some(p) = world.permissions.tab_mut(&info.id) {
                        if !p.origins.contains(&origin) {
                            t.authorized = false;
                            if !p.is_brain_tab {
                                p.authorized = false;
                            }
                        }
                    }
                }
            }
            if !info.title.trim().is_empty() {
                t.name = info.title.clone();
            }
        }
    }

    if let Some(active) = world.environment.active_tab_id.clone() {
        if !world.is_authorized_tab(&active) {
            world.environment.active_tab_id = world
                .permissions
                .tabs
                .iter()
                .find(|p| p.authorized && !p.is_brain_tab)
                .map(|p| p.tab_id.clone());
        }
    }
}

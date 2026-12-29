//! Core domain types shared by every Teachflow subsystem.
//!
//! The architecture follows five cooperating systems:
//! Perception -> World Model -> Reasoning -> Execution -> Verification.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub type Id = String;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMode {
    #[default]
    Automatic,
    Review,
}

/// Where the work of a task may happen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WorkScope {
    /// Files and commands stay inside the project folder.
    #[default]
    Project,
    /// Files and commands may go outside it, programs may be started and the
    /// screen may be used.
    Computer,
}

/// The kinds of step the agent can take in front of the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopTool {
    ObserveScreen,
    ClickAt,
    TypeOnScreen,
    PressOnScreen,
    LaunchApp,
}

impl DesktopTool {
    pub fn name(self) -> &'static str {
        match self {
            DesktopTool::ObserveScreen => "observe_screen",
            DesktopTool::ClickAt => "click_at",
            DesktopTool::TypeOnScreen => "type_on_screen",
            DesktopTool::PressOnScreen => "press_on_screen",
            DesktopTool::LaunchApp => "launch_app",
        }
    }
    pub const ALL: [DesktopTool; 5] = [
        DesktopTool::ObserveScreen,
        DesktopTool::ClickAt,
        DesktopTool::TypeOnScreen,
        DesktopTool::PressOnScreen,
        DesktopTool::LaunchApp,
    ];
}

/// Where an account can be made or used on a site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AuthFormKind {
    /// There is a password field and no way to make a new account.
    #[default]
    Login,
    /// The form makes a new account.
    SignUp,
    /// A password field, and a way to the other kind of form.
    Either,
}

/// The login or sign-up form a page is showing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthForm {
    pub tab_id: String,
    pub origin: String,
    #[serde(default)]
    pub kind: AuthFormKind,
    /// Fields for an e-mail address or a user name.
    #[serde(default)]
    pub user_refs: Vec<String>,
    #[serde(default)]
    pub password_refs: Vec<String>,
    #[serde(default)]
    pub new_password_refs: Vec<String>,
    #[serde(default)]
    pub name_refs: Vec<String>,
    #[serde(default)]
    pub phone_refs: Vec<String>,
    #[serde(default)]
    pub code_refs: Vec<String>,
    /// The button that sends the form, when it can be told from the others.
    #[serde(default)]
    pub submit_ref: Option<String>,
    /// Links to the other form ("Create account", "Log in").
    #[serde(default)]
    pub signup_ref: Option<String>,
    #[serde(default)]
    pub login_ref: Option<String>,
    /// The page also shows a CAPTCHA. Only the user can deal with it.
    #[serde(default)]
    pub captcha: bool,
    /// "Continue with Google"-style buttons, when the page offers them.
    #[serde(default)]
    pub provider_buttons: Vec<ProviderButton>,
}

/// A "sign in with…" button on a sign-in page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderButton {
    /// `Google`, `Apple`, `Facebook`, `Microsoft`, `GitHub`, …
    pub provider: String,
    pub ref_id: String,
}

/// What the user wants done about a site that asks for a sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignInChoice {
    /// Use the saved sign-in with this id.
    UseSaved,
    /// The user typed a login for this site; it is saved and used.
    Provided,
    /// Make a new login on the site and save it.
    NewAccount,
    /// The user signs in by hand in the browser panel.
    ByHand,
    /// Go on without an account.
    Skip,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInPlan {
    pub origin: String,
    pub choice: SignInChoice,
    #[serde(default)]
    pub login_id: Option<String>,
    #[serde(default)]
    pub label: String,
}

impl SignInChoice {
    pub fn as_str(self) -> &'static str {
        match self {
            SignInChoice::UseSaved => "use_saved",
            SignInChoice::Provided => "provided",
            SignInChoice::NewAccount => "new_account",
            SignInChoice::ByHand => "by_hand",
            SignInChoice::Skip => "skip",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    Routine,
    Sensitive,
    Destructive,
}

impl RiskLevel {
    pub fn requires_review(self) -> bool {
        !matches!(self, RiskLevel::Routine)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactStatus {
    Confirmed,
    Inferred,
    Unknown,
    Conflicting,
    Outdated,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Evidence {
    pub id: Id,
    pub description: String,
    pub source: String,
    #[serde(default)]
    pub observation_id: Option<String>,
    #[serde(default)]
    pub artifact_id: Option<String>,
    #[serde(default)]
    pub verified: bool,
    pub observed_at: DateTime<Utc>,
}

impl Evidence {
    pub fn new(description: impl Into<String>, source: impl Into<String>, verified: bool) -> Self {
        Self {
            id: format!("ev-{}", short_id()),
            description: description.into(),
            source: source.into(),
            observation_id: None,
            artifact_id: None,
            verified,
            observed_at: Utc::now(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Fact {
    pub id: Id,
    pub statement: String,
    pub status: FactStatus,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub evidence_id: Option<String>,
    pub observed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FactDraft {
    pub statement: String,
    #[serde(default)]
    pub status: Option<FactStatus>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub evidence: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Assumption {
    pub id: Id,
    pub statement: String,
    #[serde(default = "default_true")]
    pub reversible: bool,
    #[serde(default)]
    pub rationale: Option<String>,
    pub created_at: DateTime<Utc>,
}

impl Assumption {
    pub fn new(statement: impl Into<String>, reversible: bool) -> Self {
        Self {
            id: format!("as-{}", short_id()),
            statement: statement.into(),
            reversible,
            rationale: None,
            created_at: Utc::now(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Contradiction {
    pub id: Id,
    pub statement_a: String,
    pub statement_b: String,
    pub resolved: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BlockerKind {
    Authentication,
    /// The agent needs the computer itself: files and programs outside the
    /// project folder, the screen. The user is asked once.
    ComputerAccess,
    Captcha,
    Permission,
    MissingApplication,
    MissingInformation,
    UnexpectedDialog,
    Network,
    Policy,
    Other,
}

impl BlockerKind {
    pub fn requires_human(&self) -> bool {
        matches!(
            self,
            BlockerKind::Captcha
                | BlockerKind::Permission
                | BlockerKind::MissingInformation
                | BlockerKind::MissingApplication
                | BlockerKind::Policy
        )
    }
    /// The site wants a sign-in: the engine asks the user once and fills it.
    pub fn is_sign_in(&self) -> bool {
        matches!(self, BlockerKind::Authentication)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Blocker {
    pub id: Id,
    pub description: String,
    pub kind: BlockerKind,
    #[serde(default)]
    pub requires_user: bool,
    #[serde(default)]
    pub resolved: bool,
    #[serde(default)]
    pub tab_id: Option<String>,
    pub since: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Requirement {
    pub id: Id,
    pub description: String,
    #[serde(default)]
    pub explicit: bool,
    #[serde(default)]
    pub satisfied: bool,
    #[serde(default)]
    pub removed: bool,
    #[serde(default)]
    pub evidence_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Deliverable {
    pub id: Id,
    pub description: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub completed: bool,
    #[serde(default)]
    pub artifact_id: Option<String>,
    #[serde(default)]
    pub evidence_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Constraint {
    pub id: Id,
    pub description: String,
    #[serde(default = "default_true")]
    pub hard: bool,
}

impl Constraint {
    pub fn new(description: impl Into<String>, hard: bool) -> Self {
        Self {
            id: format!("c-{}", short_id()),
            description: description.into(),
            hard,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnknownInfo {
    pub id: Id,
    pub question: String,
    #[serde(default)]
    pub material: bool,
    #[serde(default)]
    pub can_discover_safely: bool,
    #[serde(default)]
    pub default_assumption: Option<String>,
}

impl UnknownInfo {
    pub fn new(question: impl Into<String>, material: bool, can_discover_safely: bool) -> Self {
        Self {
            id: format!("u-{}", short_id()),
            question: question.into(),
            material,
            can_discover_safely,
            default_assumption: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionCriterion {
    pub id: Id,
    pub description: String,
    #[serde(default)]
    pub verified: bool,
    #[serde(default)]
    pub evidence_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskSpec {
    pub objective: String,
    #[serde(default)]
    pub intent_summary: String,
    #[serde(default)]
    pub explicit_requirements: Vec<Requirement>,
    #[serde(default)]
    pub implicit_requirements: Vec<Requirement>,
    #[serde(default)]
    pub preferences: Vec<String>,
    #[serde(default)]
    pub constraints: Vec<Constraint>,
    #[serde(default)]
    pub deliverables: Vec<Deliverable>,
    #[serde(default)]
    pub prohibited_actions: Vec<String>,
    #[serde(default)]
    pub unknowns: Vec<UnknownInfo>,
    #[serde(default)]
    pub assumptions: Vec<Assumption>,
    #[serde(default)]
    pub completion_criteria: Vec<CompletionCriterion>,
    #[serde(default)]
    pub created_at: Option<DateTime<Utc>>,
}

impl TaskSpec {
    pub fn new(objective: impl Into<String>) -> Self {
        Self {
            objective: objective.into(),
            intent_summary: String::new(),
            explicit_requirements: Vec::new(),
            implicit_requirements: Vec::new(),
            preferences: Vec::new(),
            constraints: Vec::new(),
            deliverables: Vec::new(),
            prohibited_actions: Vec::new(),
            unknowns: Vec::new(),
            assumptions: Vec::new(),
            completion_criteria: Vec::new(),
            created_at: Some(Utc::now()),
        }
    }

    pub fn all_requirements(&self) -> impl Iterator<Item = &Requirement> {
        self.explicit_requirements
            .iter()
            .chain(self.implicit_requirements.iter())
            .filter(|r| !r.removed)
    }

    pub fn requirement_mut(&mut self, id: &str) -> Option<&mut Requirement> {
        self.explicit_requirements
            .iter_mut()
            .chain(self.implicit_requirements.iter_mut())
            .find(|r| r.id == id)
    }

    pub fn open_requirements(&self) -> Vec<&Requirement> {
        self.all_requirements().filter(|r| !r.satisfied).collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PlanStepDraft {
    #[serde(default)]
    pub id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub goal_refs: Vec<String>,
    #[serde(default)]
    pub verification: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    #[default]
    Pending,
    InProgress,
    Completed,
    Failed,
    Skipped,
    Blocked,
    Invalidated,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanStep {
    pub id: Id,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub status: StepStatus,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub goal_refs: Vec<String>,
    #[serde(default)]
    pub verification: bool,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub evidence_ids: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GoalGraph {
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub main_goal: String,
    #[serde(default)]
    pub steps: Vec<PlanStep>,
}

impl GoalGraph {
    pub fn from_drafts(main_goal: impl Into<String>, drafts: Vec<PlanStepDraft>) -> Self {
        let now = Utc::now();
        let mut steps = Vec::with_capacity(drafts.len());
        for (index, draft) in drafts.into_iter().enumerate() {
            let id = draft.id.unwrap_or_else(|| format!("step-{}", index + 1));
            steps.push(PlanStep {
                id,
                title: draft.title,
                description: draft.description,
                status: StepStatus::Pending,
                depends_on: draft.depends_on,
                goal_refs: draft.goal_refs,
                verification: draft.verification,
                attempts: 0,
                evidence_ids: Vec::new(),
                created_at: now,
                updated_at: now,
            });
        }
        Self {
            revision: 1,
            main_goal: main_goal.into(),
            steps,
        }
    }

    pub fn step(&self, id: &str) -> Option<&PlanStep> {
        self.steps.iter().find(|s| s.id == id)
    }

    pub fn step_mut(&mut self, id: &str) -> Option<&mut PlanStep> {
        self.steps.iter_mut().find(|s| s.id == id)
    }

    pub fn active_step(&self) -> Option<&PlanStep> {
        self.steps
            .iter()
            .find(|s| s.status == StepStatus::InProgress)
    }

    pub fn pending_steps(&self) -> Vec<&PlanStep> {
        self.steps
            .iter()
            .filter(|s| matches!(s.status, StepStatus::Pending | StepStatus::InProgress))
            .collect()
    }

    /// Steps whose dependencies are all completed and that are still pending.
    pub fn ready_steps(&self) -> Vec<&PlanStep> {
        let completed: Vec<&str> = self
            .steps
            .iter()
            .filter(|s| s.status == StepStatus::Completed)
            .map(|s| s.id.as_str())
            .collect();
        self.steps
            .iter()
            .filter(|s| s.status == StepStatus::Pending)
            .filter(|s| s.depends_on.iter().all(|d| completed.contains(&d.as_str())))
            .collect()
    }

    pub fn completion_ratio(&self) -> f32 {
        let relevant: Vec<_> = self
            .steps
            .iter()
            .filter(|s| s.status != StepStatus::Invalidated && s.status != StepStatus::Skipped)
            .collect();
        if relevant.is_empty() {
            return 0.0;
        }
        let done = relevant
            .iter()
            .filter(|s| s.status == StepStatus::Completed)
            .count();
        done as f32 / relevant.len() as f32
    }

    pub fn completed_steps(&self) -> Vec<&PlanStep> {
        self.steps
            .iter()
            .filter(|s| s.status == StepStatus::Completed)
            .collect()
    }

    pub fn mark_completed(&mut self, id: &str, evidence_id: Option<String>) -> bool {
        let Some(step) = self.step_mut(id) else {
            return false;
        };
        step.status = StepStatus::Completed;
        step.updated_at = Utc::now();
        if let Some(ev) = evidence_id {
            if !step.evidence_ids.contains(&ev) {
                step.evidence_ids.push(ev);
            }
        }
        true
    }

    pub fn mark_failed(&mut self, id: &str) {
        if let Some(step) = self.step_mut(id) {
            step.status = StepStatus::Failed;
            step.attempts += 1;
            step.updated_at = Utc::now();
        }
    }

    /// Invalidate a step and every step that depends on it (transitively).
    pub fn invalidate(&mut self, id: &str) -> Vec<String> {
        let mut affected = vec![id.to_string()];
        let mut index = 0;
        while index < affected.len() {
            let current = affected[index].clone();
            let dependents: Vec<String> = self
                .steps
                .iter()
                .filter(|s| s.depends_on.contains(&current))
                .map(|s| s.id.clone())
                .collect();
            for dep in dependents {
                if !affected.contains(&dep) {
                    affected.push(dep);
                }
            }
            index += 1;
        }
        for step_id in &affected {
            if let Some(step) = self.step_mut(step_id) {
                if step.status != StepStatus::Completed {
                    step.status = StepStatus::Invalidated;
                    step.updated_at = Utc::now();
                }
            }
        }
        self.revision += 1;
        affected
    }

    /// Mark all pending/in-progress/invalidated steps for re-planning.
    pub fn invalidate_pending(&mut self) -> Vec<String> {
        let mut affected = Vec::new();
        for step in &mut self.steps {
            if matches!(
                step.status,
                StepStatus::Pending | StepStatus::InProgress | StepStatus::Invalidated
            ) {
                step.status = StepStatus::Invalidated;
                step.updated_at = Utc::now();
                affected.push(step.id.clone());
            }
        }
        self.revision += 1;
        affected
    }

    /// Replace non-completed steps with a fresh dynamic plan.
    pub fn replace_pending(&mut self, drafts: Vec<PlanStepDraft>) {
        self.steps
            .retain(|s| s.status == StepStatus::Completed);
        let now = Utc::now();
        let existing: Vec<String> = self.steps.iter().map(|s| s.id.clone()).collect();
        for (index, draft) in drafts.into_iter().enumerate() {
            let mut id = draft.id.unwrap_or_else(|| format!("step-{}", index + 1));
            if existing.contains(&id) {
                id = format!("{}-r{}", id, self.revision + 1);
            }
            self.steps.push(PlanStep {
                id,
                title: draft.title,
                description: draft.description,
                status: StepStatus::Pending,
                depends_on: draft.depends_on,
                goal_refs: draft.goal_refs,
                verification: draft.verification,
                attempts: 0,
                evidence_ids: Vec::new(),
                created_at: now,
                updated_at: now,
            });
        }
        self.revision += 1;
    }

    pub fn ensure_active_step(&mut self) -> Option<String> {
        if let Some(step) = self.steps.iter().find(|s| s.status == StepStatus::InProgress) {
            return Some(step.id.clone());
        }
        let ready_id = self
            .steps
            .iter()
            .find(|s| {
                s.status == StepStatus::Pending
                    && s.depends_on.iter().all(|dep| {
                        self.steps
                            .iter()
                            .any(|x| &x.id == dep && x.status == StepStatus::Completed)
                    })
            })
            .map(|s| s.id.clone());
        if let Some(id) = &ready_id {
            if let Some(step) = self.step_mut(id) {
                step.status = StepStatus::InProgress;
                step.updated_at = Utc::now();
            }
        }
        ready_id
    }
}

// ---------------------------------------------------------------------------
// Observations and computer state
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq)]
pub struct Bounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Bounds {
    pub fn center(&self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
    pub fn area(&self) -> f64 {
        self.width * self.height
    }
    pub fn contains(&self, other: &Bounds) -> bool {
        let (cx, cy) = other.center();
        cx >= self.x && cx <= self.x + self.width && cy >= self.y && cy <= self.y + self.height
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq)]
pub struct Viewport {
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq)]
pub struct ScrollOffset {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SpatialRelations {
    #[serde(default)]
    pub left_of: Vec<String>,
    #[serde(default)]
    pub right_of: Vec<String>,
    #[serde(default)]
    pub above: Vec<String>,
    #[serde(default)]
    pub below: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UIElement {
    pub id: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub href: Option<String>,
    #[serde(default)]
    pub src: Option<String>,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub input_type: Option<String>,
    #[serde(default)]
    pub bounds: Bounds,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub checked: Option<bool>,
    #[serde(default)]
    pub selected: Option<bool>,
    #[serde(default)]
    pub expanded: Option<bool>,
    #[serde(default)]
    pub readonly: bool,
    #[serde(default)]
    pub secret: bool,
    /// What a sign-up form wants in this field: `username`, `email`,
    /// `first_name`, `last_name`, `full_name` or `phone`.
    #[serde(default)]
    pub identifier: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub context: Option<String>,
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default = "default_confidence")]
    pub confidence: f32,
    #[serde(default)]
    pub spatial: SpatialRelations,
}

fn default_confidence() -> f32 {
    0.8
}

impl UIElement {
    pub fn is_interactive(&self) -> bool {
        matches!(
            self.role.as_str(),
            "button"
                | "link"
                | "textbox"
                | "searchbox"
                | "combobox"
                | "checkbox"
                | "radio"
                | "switch"
                | "menuitem"
                | "tab"
                | "slider"
                | "option"
                | "file"
        )
    }

    pub fn display_name(&self) -> String {
        let mut parts = Vec::new();
        if !self.label.is_empty() {
            parts.push(self.label.clone());
        }
        if !self.text.is_empty() && self.text != self.label {
            parts.push(self.text.chars().take(80).collect());
        }
        if let Some(ph) = &self.placeholder {
            if !ph.is_empty() {
                parts.push(format!("placeholder: {ph}"));
            }
        }
        if parts.is_empty() {
            format!("<{}>", self.role)
        } else {
            parts.join(" | ")
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UIRegion {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub bounds: Bounds,
    #[serde(default)]
    pub element_ids: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum InterfaceType {
    SearchResults,
    ProductPage,
    DocumentEditor,
    ImageEditor,
    Dashboard,
    Spreadsheet,
    Form,
    FileManager,
    Chat,
    MediaPlayer,
    Settings,
    ModalDialog,
    Authentication,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PageState {
    #[serde(default)]
    pub loading: bool,
    #[serde(default)]
    pub modal: bool,
    #[serde(default)]
    pub auth_challenge: bool,
    #[serde(default)]
    pub has_unsaved: bool,
    #[serde(default)]
    pub selected_text: Option<String>,
    #[serde(default)]
    pub notifications: Vec<String>,
    #[serde(default)]
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Observation {
    pub id: String,
    pub tab_id: String,
    pub url: String,
    #[serde(default)]
    pub title: String,
    pub captured_at: DateTime<Utc>,
    #[serde(default)]
    pub viewport: Viewport,
    #[serde(default)]
    pub scroll: ScrollOffset,
    #[serde(default)]
    pub elements: Vec<UIElement>,
    #[serde(default)]
    pub regions: Vec<UIRegion>,
    #[serde(default)]
    pub page_type: InterfaceType,
    #[serde(default)]
    pub state: PageState,
    #[serde(default)]
    pub text_excerpt: String,
    #[serde(default)]
    pub document_text_length: usize,
    #[serde(default)]
    pub screenshot_path: Option<String>,
    #[serde(default)]
    pub screenshot_digest: Option<String>,
    #[serde(default)]
    pub content_hash: String,
    #[serde(default)]
    pub source_channels: Vec<String>,
    #[serde(default)]
    pub accessibility_summary: Vec<String>,
    /// The page is showing a login or sign-up form.
    #[serde(default)]
    pub auth_form: Option<AuthForm>,
}

impl Observation {
    pub fn element(&self, id: &str) -> Option<&UIElement> {
        self.elements
            .iter()
            .find(|e| e.id == id || format!("[{}]", e.id) == id)
    }

    pub fn norm_ref(id: &str) -> String {
        id.trim().trim_start_matches('[').trim_end_matches(']').to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ObserveMode {
    #[default]
    Compact,
    Full,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ObserveRequest {
    #[serde(default)]
    pub tab_id: Option<String>,
    #[serde(default)]
    pub mode: ObserveMode,
    #[serde(default = "default_true")]
    pub include_screenshot: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabInfo {
    pub id: String,
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub is_brain_tab: bool,
    #[serde(default)]
    pub authorized: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TabState {
    pub id: String,
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub origin: String,
    #[serde(default)]
    pub authorized: bool,
    #[serde(default)]
    pub is_brain_tab: bool,
    #[serde(default)]
    pub last_observation_id: Option<String>,
    #[serde(default)]
    pub last_content_hash: Option<String>,
    #[serde(default)]
    pub last_screenshot_path: Option<String>,
    #[serde(default)]
    pub last_seen_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabPermission {
    pub tab_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub origins: Vec<String>,
    #[serde(default = "default_true")]
    pub authorized: bool,
    #[serde(default)]
    pub is_brain_tab: bool,
    /// The user was told that the agent types into this page itself, and
    /// agreed: a sign-in is allowed here without asking again for each key.
    #[serde(default)]
    pub typed_origins: Vec<String>,
}

impl TabPermission {
    pub fn new(tab_id: impl Into<String>, name: impl Into<String>, origin: impl Into<String>) -> Self {
        let origin = origin.into();
        Self {
            tab_id: tab_id.into(),
            name: name.into(),
            origins: vec![origin],
            authorized: true,
            is_brain_tab: false,
            typed_origins: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionState {
    #[serde(default)]
    pub tabs: Vec<TabPermission>,
    #[serde(default)]
    pub approval_mode: ApprovalMode,
    #[serde(default = "default_publication_budget")]
    pub publication_budget: u32,
    #[serde(default)]
    pub publications_used: u32,
    #[serde(default)]
    pub total_actions: u32,
    #[serde(default = "default_max_actions")]
    pub max_actions: u32,
    #[serde(default)]
    pub allow_outside_workspace: bool,
    /// Sites the user named (in the goal or as a start URL). Every other site
    /// needs approval the first time it is opened.
    #[serde(default)]
    pub trusted_origins: Vec<String>,
    /// Off by default: every terminal command is shown to the user first.
    #[serde(default)]
    pub auto_approve_terminal: bool,
    /// Project folder only, or the whole computer.
    #[serde(default)]
    pub work_scope: WorkScope,
    /// The user agreed to let this task work on the whole computer.
    #[serde(default)]
    pub computer_granted: bool,
    /// Steps on the screen the user allowed for this task.
    #[serde(default)]
    pub desktop_grants: Vec<DesktopTool>,
    /// Signing in to sites on the user's behalf is allowed in this task.
    #[serde(default)]
    pub allow_sign_in: bool,
    /// Pages may be opened anywhere in the automatic mode; what is done on
    /// them is still checked control by control.
    #[serde(default = "default_true")]
    pub allow_browsing: bool,
    /// Sign-ins the user approved in this task, by site.
    #[serde(default)]
    pub sign_in_grants: Vec<SignInPlan>,
    /// Sites the agent may make a new login on in this task.
    #[serde(default)]
    pub sign_up_grants: Vec<String>,
    /// Folders that hold Teachflow's own data (the app's home, with the
    /// browser profile and the saved sign-ins). Never touched, wherever they are.
    #[serde(default)]
    pub private_paths: Vec<std::path::PathBuf>,
}

fn default_publication_budget() -> u32 {
    1
}
fn default_max_actions() -> u32 {
    300
}

impl Default for PermissionState {
    fn default() -> Self {
        Self {
            tabs: Vec::new(),
            approval_mode: ApprovalMode::Automatic,
            publication_budget: 1,
            publications_used: 0,
            total_actions: 0,
            max_actions: default_max_actions(),
            allow_outside_workspace: false,
            trusted_origins: Vec::new(),
            auto_approve_terminal: false,
            work_scope: WorkScope::Project,
            computer_granted: false,
            desktop_grants: Vec::new(),
            allow_sign_in: false,
            allow_browsing: true,
            sign_in_grants: Vec::new(),
            sign_up_grants: Vec::new(),
            private_paths: Vec::new(),
        }
    }
}

impl PermissionState {
    pub fn tab(&self, tab_id: &str) -> Option<&TabPermission> {
        self.tabs.iter().find(|t| t.tab_id == tab_id)
    }
    pub fn tab_mut(&mut self, tab_id: &str) -> Option<&mut TabPermission> {
        self.tabs.iter_mut().find(|t| t.tab_id == tab_id)
    }
    pub fn publications_remaining(&self) -> u32 {
        self.publication_budget.saturating_sub(self.publications_used)
    }
    /// True when the user already agreed to this site for this task.
    pub fn may_use_computer(&self) -> bool {
        self.work_scope == WorkScope::Computer || self.computer_granted
    }
    pub fn sign_in_for(&self, origin: &str) -> Option<&SignInPlan> {
        self.sign_in_grants.iter().rev().find(|p| crate::desktop::same_site(&p.origin, origin))
    }
    pub fn knows_origin(&self, origin: &str) -> bool {
        self.trusted_origins.iter().any(|o| o == origin)
            || self
                .tabs
                .iter()
                .any(|t| t.authorized && !t.is_brain_tab && t.origins.iter().any(|o| o == origin))
    }
}

// ---------------------------------------------------------------------------
// Actions, expectations, verification
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "tool", rename_all = "snake_case")]
pub enum ComputerAction {
    Observe {
        #[serde(default)]
        tab_id: Option<String>,
        #[serde(default)]
        mode: Option<ObserveMode>,
    },
    Navigate {
        tab_id: String,
        url: String,
    },
    OpenTab {
        url: String,
        #[serde(default)]
        name: Option<String>,
    },
    CloseTab {
        tab_id: String,
    },
    ListTabs,
    Click {
        tab_id: String,
        #[serde(rename = "ref")]
        ref_id: String,
    },
    /// Double-click an element (file rows, calendar cells, words in a
    /// document...). Same verified targeting and safety gates as Click.
    DoubleClick {
        tab_id: String,
        #[serde(rename = "ref")]
        ref_id: String,
    },
    /// Move the mouse over an element and dwell — opens hover menus and
    /// reveals hover-only controls for the next observation. Clicks
    /// nothing; mutates nothing.
    Hover {
        tab_id: String,
        #[serde(rename = "ref")]
        ref_id: String,
    },
    TypeText {
        tab_id: String,
        #[serde(rename = "ref")]
        ref_id: String,
        text: String,
    },
    Press {
        tab_id: String,
        key: String,
    },
    Scroll {
        tab_id: String,
        #[serde(rename = "ref", default)]
        ref_id: Option<String>,
        delta_y: i32,
    },
    SelectOption {
        tab_id: String,
        #[serde(rename = "ref")]
        ref_id: String,
        value: String,
    },
    UploadFile {
        tab_id: String,
        #[serde(rename = "ref")]
        ref_id: String,
        path: String,
    },
    Download {
        tab_id: String,
        #[serde(rename = "ref")]
        ref_id: String,
        #[serde(default)]
        filename: Option<String>,
    },
    ExtractText {
        tab_id: String,
        #[serde(rename = "ref")]
        ref_id: String,
    },
    Screenshot {
        tab_id: String,
    },
    Wait {
        #[serde(default)]
        tab_id: Option<String>,
        ms: u64,
    },
    ReadFile {
        path: String,
    },
    WriteFile {
        path: String,
        content: String,
    },
    /// Replace one passage of an existing file.
    EditFile {
        path: String,
        old_text: String,
        new_text: String,
    },
    ListFiles,
    /// Find text in the workspace files.
    SearchFiles {
        query: String,
        #[serde(default)]
        path: Option<String>,
    },
    /// The files in one folder (default: the project).
    ListDir {
        #[serde(default)]
        path: Option<String>,
    },
    /// Copy a file or a folder. `to` may be a folder or the new name.
    CopyFile {
        from: String,
        to: String,
    },
    /// Move or rename a file or a folder.
    MoveFile {
        from: String,
        to: String,
    },
    /// Move a file or a folder to the wastebasket of Teachflow, where the
    /// user can get it back. Nothing is erased at once.
    DeletePath {
        path: String,
    },
    TerminalExec {
        command: String,
        #[serde(default)]
        timeout_ms: Option<u64>,
        #[serde(default)]
        allow_outside_workspace: Option<bool>,
        #[serde(default)]
        background: Option<bool>,
    },
    TerminalSpawn {
        command: String,
        #[serde(default)]
        allow_outside_workspace: Option<bool>,
    },
    TerminalWrite {
        job_id: String,
        text: String,
    },
    TerminalRead {
        #[serde(default)]
        job_id: Option<String>,
        #[serde(default)]
        lines: Option<usize>,
    },
    TerminalListJobs,
    TerminalKill {
        job_id: String,
    },
    // -- The screen and programs of this computer --------------------------
    /// Start a program of the system or of the project.
    LaunchApp {
        command: String,
        #[serde(default)]
        args: Vec<String>,
    },
    /// A picture of Teachflow's own screen, with a numbered grid.
    ObserveScreen,
    /// Click a point of that screen: a grid number from the last picture, or
    /// `x`/`y` from 0 to 1.
    ClickAt {
        #[serde(default)]
        x: Option<f64>,
        #[serde(default)]
        y: Option<f64>,
        #[serde(default)]
        cell: Option<String>,
        #[serde(default)]
        button: Option<String>,
        #[serde(default)]
        double: bool,
    },
    /// Type text where the cursor of that screen is.
    TypeOnScreen {
        text: String,
        #[serde(default)]
        submit: bool,
    },
    /// Press a key there, such as `Return`, `ctrl+s` or `alt+F4`.
    PressOnScreen {
        key: String,
    },
    // -- Signing in --------------------------------------------------------
    /// The page wants a login. With `mode` `sign_up` a new account is made,
    /// `login` signs in. The user is asked once, and saved sign-ins are used.
    SignIn {
        tab_id: String,
        #[serde(default)]
        mode: Option<String>,
    },
    /// Same as `sign_in` with `sign_up`.
    SignUp {
        tab_id: String,
    },
    AskUser {
        message: String,
        reason: AskReason,
    },
    Finish {
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AskReason {
    Login,
    Captcha,
    Permission,
    MissingTab,
    UserChoice,
    UiNavigation,
    /// The task needs the computer, not just the project folder.
    ComputerAccess,
}

impl ComputerAction {
    pub fn tool_name(&self) -> &'static str {
        match self {
            ComputerAction::Observe { .. } => "observe",
            ComputerAction::Navigate { .. } => "navigate",
            ComputerAction::OpenTab { .. } => "open_tab",
            ComputerAction::CloseTab { .. } => "close_tab",
            ComputerAction::ListTabs => "list_tabs",
            ComputerAction::Click { .. } => "click",
            ComputerAction::DoubleClick { .. } => "double_click",
            ComputerAction::Hover { .. } => "hover",
            ComputerAction::TypeText { .. } => "type_text",
            ComputerAction::Press { .. } => "press",
            ComputerAction::Scroll { .. } => "scroll",
            ComputerAction::SelectOption { .. } => "select_option",
            ComputerAction::UploadFile { .. } => "upload_file",
            ComputerAction::Download { .. } => "download",
            ComputerAction::ExtractText { .. } => "extract_text",
            ComputerAction::Screenshot { .. } => "screenshot",
            ComputerAction::Wait { .. } => "wait",
            ComputerAction::ReadFile { .. } => "read_file",
            ComputerAction::WriteFile { .. } => "write_file",
            ComputerAction::EditFile { .. } => "edit_file",
            ComputerAction::ListFiles => "list_files",
            ComputerAction::SearchFiles { .. } => "search_files",
            ComputerAction::ListDir { .. } => "list_dir",
            ComputerAction::CopyFile { .. } => "copy_file",
            ComputerAction::MoveFile { .. } => "move_file",
            ComputerAction::DeletePath { .. } => "delete_path",
            ComputerAction::TerminalExec { .. } => "terminal_exec",
            ComputerAction::TerminalSpawn { .. } => "terminal_spawn",
            ComputerAction::TerminalWrite { .. } => "terminal_write",
            ComputerAction::TerminalRead { .. } => "terminal_read",
            ComputerAction::TerminalListJobs => "terminal_list_jobs",
            ComputerAction::TerminalKill { .. } => "terminal_kill",
            ComputerAction::LaunchApp { .. } => "launch_app",
            ComputerAction::ObserveScreen => "observe_screen",
            ComputerAction::ClickAt { .. } => "click_at",
            ComputerAction::TypeOnScreen { .. } => "type_on_screen",
            ComputerAction::PressOnScreen { .. } => "press_on_screen",
            ComputerAction::SignIn { .. } => "sign_in",
            ComputerAction::SignUp { .. } => "sign_up",
            ComputerAction::AskUser { .. } => "ask_user",
            ComputerAction::Finish { .. } => "finish",
        }
    }

    pub fn tab_id(&self) -> Option<&str> {
        match self {
            ComputerAction::Observe { tab_id, .. }
            | ComputerAction::Wait { tab_id, .. } => tab_id.as_deref(),
            ComputerAction::Navigate { tab_id, .. }
            | ComputerAction::CloseTab { tab_id }
            | ComputerAction::Click { tab_id, .. }
            | ComputerAction::DoubleClick { tab_id, .. }
            | ComputerAction::Hover { tab_id, .. }
            | ComputerAction::TypeText { tab_id, .. }
            | ComputerAction::Press { tab_id, .. }
            | ComputerAction::Scroll { tab_id, .. }
            | ComputerAction::SelectOption { tab_id, .. }
            | ComputerAction::UploadFile { tab_id, .. }
            | ComputerAction::Download { tab_id, .. }
            | ComputerAction::ExtractText { tab_id, .. }
            | ComputerAction::Screenshot { tab_id } => Some(tab_id),
            ComputerAction::SignIn { tab_id, .. } | ComputerAction::SignUp { tab_id } => Some(tab_id),
            _ => None,
        }
    }

    pub fn ref_id(&self) -> Option<&str> {
        match self {
            ComputerAction::Click { ref_id, .. }
            | ComputerAction::DoubleClick { ref_id, .. }
            | ComputerAction::Hover { ref_id, .. }
            | ComputerAction::TypeText { ref_id, .. }
            | ComputerAction::SelectOption { ref_id, .. }
            | ComputerAction::UploadFile { ref_id, .. }
            | ComputerAction::Download { ref_id, .. }
            | ComputerAction::ExtractText { ref_id, .. } => Some(ref_id),
            ComputerAction::Scroll { ref_id, .. } => ref_id.as_deref(),
            _ => None,
        }
    }

    /// Identity used for repeated-action detection.
    pub fn signature(&self) -> String {
        match self {
            ComputerAction::Click { tab_id, ref_id } => format!("click:{tab_id}:{ref_id}"),
            ComputerAction::DoubleClick { tab_id, ref_id } => {
                format!("double_click:{tab_id}:{ref_id}")
            }
            ComputerAction::Hover { tab_id, ref_id } => format!("hover:{tab_id}:{ref_id}"),
            ComputerAction::TypeText { tab_id, ref_id, text } => {
                let preview: String = text.chars().take(40).collect();
                format!("type:{tab_id}:{ref_id}:{preview}")
            }
            ComputerAction::SelectOption { tab_id, ref_id, value } => {
                format!("select:{tab_id}:{ref_id}:{value}")
            }
            ComputerAction::Scroll { tab_id, delta_y, .. } => format!("scroll:{tab_id}:{delta_y}"),
            ComputerAction::Press { tab_id, key } => format!("press:{tab_id}:{key}"),
            ComputerAction::Navigate { tab_id, url } => format!("navigate:{tab_id}:{url}"),
            ComputerAction::OpenTab { url, .. } => format!("open_tab:{url}"),
            ComputerAction::ExtractText { tab_id, ref_id } => format!("extract:{tab_id}:{ref_id}"),
            ComputerAction::Observe { tab_id, .. } => format!("observe:{tab_id:?}"),
            ComputerAction::Wait { ms, .. } => format!("wait:{ms}"),
            ComputerAction::LaunchApp { command, .. } => format!("launch:{command}"),
            ComputerAction::ClickAt { x, y, cell, double, .. } => {
                format!("click_at:{cell:?}:{x:?}:{y:?}:{double}")
            }
            ComputerAction::TypeOnScreen { text, .. } => {
                let preview: String = text.chars().take(40).collect();
                format!("type_screen:{preview}")
            }
            ComputerAction::PressOnScreen { key } => format!("press_screen:{key}"),
            ComputerAction::SignIn { tab_id, mode } => format!("sign_in:{tab_id}:{mode:?}"),
            ComputerAction::SignUp { tab_id } => format!("sign_up:{tab_id}"),
            // Reading ten files is not doing the same thing ten times.
            ComputerAction::ReadFile { path } => format!("read:{path}"),
            ComputerAction::SearchFiles { query, path } => format!("search:{query}:{path:?}"),
            ComputerAction::ListDir { path } => format!("ls:{path:?}"),
            ComputerAction::CopyFile { from, to } => format!("copy:{from}:{to}"),
            ComputerAction::MoveFile { from, to } => format!("move:{from}:{to}"),
            ComputerAction::DeletePath { path } => format!("delete:{path}"),
            ComputerAction::EditFile { path, old_text, .. } => {
                let preview: String = old_text.chars().take(60).collect();
                format!("edit:{path}:{preview}")
            }
            other => format!("{}:{:?}", other.tool_name(), other.tab_id()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeKind {
    #[default]
    StateChanged,
    ElementVisible,
    TextPresent,
    DialogVisible,
    UrlContains,
    ValueChanged,
    DownloadStarted,
    NavigationCompleted,
    Custom,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ExpectedOutcome {
    #[serde(default)]
    pub kind: OutcomeKind,
    pub description: String,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub evidence_keywords: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationResult {
    pub reached: bool,
    pub confidence: f32,
    pub observation: String,
    #[serde(default)]
    pub evidence_ids: Vec<String>,
    #[serde(default)]
    pub discrepancy: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionRecord {
    pub action: ComputerAction,
    pub summary: String,
    pub cycle: u32,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FailedAttempt {
    pub action: Option<ComputerAction>,
    pub error: String,
    pub cycle: u32,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Artifact {
    pub id: Id,
    pub name: String,
    pub kind: String,
    pub path: String,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub sha256: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionResult {
    pub ok: bool,
    pub summary: String,
    #[serde(default)]
    pub data: Value,
    #[serde(default)]
    pub mutated: bool,
    #[serde(default)]
    pub navigated: bool,
    #[serde(default)]
    pub artifact: Option<Artifact>,
    #[serde(default)]
    pub download_path: Option<String>,
}

impl ActionResult {
    pub fn ok(summary: impl Into<String>) -> Self {
        Self {
            ok: true,
            summary: summary.into(),
            data: Value::Null,
            mutated: false,
            navigated: false,
            artifact: None,
            download_path: None,
        }
    }

    pub fn fail(summary: impl Into<String>) -> Self {
        Self { ok: false, ..Self::ok(summary) }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Capability {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub risk: RiskLevel,
    #[serde(default)]
    pub target_ref: Option<String>,
}

// ---------------------------------------------------------------------------
// World model
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EnvironmentState {
    #[serde(default)]
    pub tabs: Vec<TabState>,
    #[serde(default)]
    pub active_tab_id: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub applications: Vec<String>,
}

impl EnvironmentState {
    pub fn tab(&self, id: &str) -> Option<&TabState> {
        self.tabs.iter().find(|t| t.id == id)
    }
    pub fn tab_mut(&mut self, id: &str) -> Option<&mut TabState> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct KnowledgeState {
    #[serde(default)]
    pub facts: Vec<Fact>,
    #[serde(default)]
    pub assumptions: Vec<Assumption>,
    #[serde(default)]
    pub unknowns: Vec<String>,
    #[serde(default)]
    pub contradictions: Vec<Contradiction>,
    #[serde(default)]
    pub evidence: Vec<Evidence>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ExecutionInfo {
    #[serde(default)]
    pub last_action: Option<ActionRecord>,
    #[serde(default)]
    pub expected_outcome: Option<ExpectedOutcome>,
    #[serde(default)]
    pub failed_attempts: Vec<FailedAttempt>,
    #[serde(default)]
    pub consecutive_failures: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorldState {
    pub task_id: String,
    pub goal: String,
    pub spec: TaskSpec,
    pub plan: GoalGraph,
    #[serde(default)]
    pub environment: EnvironmentState,
    #[serde(default)]
    pub knowledge: KnowledgeState,
    #[serde(default)]
    pub execution: ExecutionInfo,
    #[serde(default)]
    pub artifacts: Vec<Artifact>,
    #[serde(default)]
    pub blockers: Vec<Blocker>,
    #[serde(default)]
    pub permissions: PermissionState,
    #[serde(default)]
    pub current_subgoal: Option<String>,
    #[serde(default)]
    pub feedback: Vec<String>,
    #[serde(default)]
    pub last_observation: Option<Observation>,
    #[serde(default)]
    pub cycle: u32,
    /// The screen step that is waiting for the user's "allow once".
    #[serde(default)]
    pub last_action_for_grant: Option<DesktopTool>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl WorldState {
    pub fn new(
        task_id: impl Into<String>,
        goal: impl Into<String>,
        spec: TaskSpec,
        plan: GoalGraph,
        permissions: PermissionState,
    ) -> Self {
        let now = Utc::now();
        Self {
            task_id: task_id.into(),
            goal: goal.into(),
            spec,
            plan,
            environment: EnvironmentState::default(),
            knowledge: KnowledgeState::default(),
            execution: ExecutionInfo::default(),
            artifacts: Vec::new(),
            blockers: Vec::new(),
            permissions,
            current_subgoal: None,
            feedback: Vec::new(),
            last_observation: None,
            cycle: 0,
            last_action_for_grant: None,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn record_observation(&mut self, obs: &Observation) {
        let origin = origin_of(&obs.url);
        if let Some(tab) = self.environment.tab_mut(&obs.tab_id) {
            tab.url = obs.url.clone();
            tab.origin = origin.clone();
            tab.last_observation_id = Some(obs.id.clone());
            tab.last_content_hash = Some(obs.content_hash.clone());
            tab.last_screenshot_path = obs.screenshot_path.clone();
            tab.last_seen_at = Some(obs.captured_at);
            if !obs.title.is_empty() {
                tab.name = obs.title.clone();
            }
        } else {
            self.environment.tabs.push(TabState {
                id: obs.tab_id.clone(),
                name: obs.title.clone(),
                url: obs.url.clone(),
                origin,
                authorized: true,
                is_brain_tab: false,
                last_observation_id: Some(obs.id.clone()),
                last_content_hash: Some(obs.content_hash.clone()),
                last_screenshot_path: obs.screenshot_path.clone(),
                last_seen_at: Some(obs.captured_at),
            });
        }
        self.environment.active_tab_id = Some(obs.tab_id.clone());
        self.last_observation = Some(obs.clone());
        self.updated_at = Utc::now();
    }

    pub fn push_feedback(&mut self, message: impl Into<String>) {
        self.feedback.push(message.into());
        let len = self.feedback.len();
        if len > 12 {
            self.feedback.drain(0..len - 12);
        }
    }

    /// Insert or refresh a fact. Exact duplicates update status and timestamp.
    /// Record a fact. The evidence attached to a draft is a claim, so it is
    /// stored as unverified; see [`crate::world::ObservedLog`] for how a claim
    /// is checked against what the engine really saw.
    pub fn add_fact(&mut self, draft: FactDraft, default_source: &str) -> Fact {
        let statement = draft.statement.trim().to_string();
        let key = statement.to_lowercase();
        let status = draft.status.unwrap_or(FactStatus::Inferred);
        let evidence_id = draft
            .evidence
            .as_ref()
            .filter(|e| !e.trim().is_empty())
            .map(|description| {
                let ev = Evidence::new(description.clone(), default_source.to_string(), false);
                let id = ev.id.clone();
                self.knowledge.evidence.push(ev);
                id
            });
        if let Some(existing) = self
            .knowledge
            .facts
            .iter_mut()
            .find(|f| f.statement.to_lowercase() == key)
        {
            existing.status = status;
            existing.observed_at = Utc::now();
            if evidence_id.is_some() {
                existing.evidence_id = evidence_id;
            }
            existing.source = draft.source.or_else(|| Some(default_source.to_string()));
            return existing.clone();
        }
        let fact = Fact {
            id: format!("f-{}", short_id()),
            statement,
            status,
            source: draft.source.or_else(|| Some(default_source.to_string())),
            evidence_id,
            observed_at: Utc::now(),
        };
        self.knowledge.facts.push(fact.clone());
        fact
    }

    pub fn add_evidence(&mut self, evidence: Evidence) {
        self.knowledge.evidence.push(evidence);
    }

    pub fn add_blocker(&mut self, description: impl Into<String>, kind: BlockerKind, requires_user: bool, tab_id: Option<String>) -> Blocker {
        let blocker = Blocker {
            id: format!("b-{}", short_id()),
            description: description.into(),
            kind,
            requires_user,
            resolved: false,
            tab_id,
            since: Utc::now(),
        };
        self.blockers.push(blocker.clone());
        blocker
    }

    pub fn open_blockers(&self) -> Vec<&Blocker> {
        self.blockers.iter().filter(|b| !b.resolved).collect()
    }

    pub fn resolve_blocker(&mut self, id: &str) -> bool {
        if let Some(blocker) = self.blockers.iter_mut().find(|b| b.id == id) {
            blocker.resolved = true;
            true
        } else {
            false
        }
    }

    pub fn completed_step_count(&self) -> usize {
        self.plan.completed_steps().len()
    }

    /// Compact structural fingerprint used to detect repeated states.
    pub fn state_fingerprint(&self) -> String {
        let obs = self
            .last_observation
            .as_ref()
            .map(|o| o.content_hash.as_str())
            .unwrap_or("none");
        let step = self
            .plan
            .active_step()
            .map(|s| s.id.as_str())
            .unwrap_or("none");
        let facts = self.knowledge.facts.len();
        let done = self.plan.completed_steps().len();
        let blockers = self.open_blockers().len();
        format!("{obs}|{step}|{facts}|{done}|{blockers}")
    }

    pub fn estimated_context_chars(&self) -> usize {
        serde_json::to_string(self).map(|s| s.len()).unwrap_or(0)
    }
}

// ---------------------------------------------------------------------------
// Brain decisions (reasoning protocol)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PlanUpdate {
    /// Replace every not-yet-completed step with this fresh short plan.
    #[serde(default)]
    pub replace_pending: Option<Vec<PlanStepDraft>>,
    /// Step ids that are now demonstrably completed.
    #[serde(default)]
    pub complete: Vec<String>,
    /// Step ids whose assumptions are no longer valid (dependents are invalidated).
    #[serde(default)]
    pub invalidate: Vec<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequirementUpdate {
    pub id: String,
    #[serde(default)]
    pub satisfied: Option<bool>,
    #[serde(default)]
    pub removed: Option<bool>,
    #[serde(default)]
    pub evidence: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockerReport {
    pub description: String,
    #[serde(default)]
    pub kind: Option<BlockerKind>,
    #[serde(default)]
    pub requires_user: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliverableUpdate {
    pub id: String,
    #[serde(default)]
    pub completed: Option<bool>,
    #[serde(default)]
    pub evidence: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BrainDecision {
    #[serde(default)]
    pub turn: String,
    #[serde(default)]
    pub state_assessment: String,
    #[serde(default)]
    pub plan_update: Option<PlanUpdate>,
    #[serde(default)]
    pub action: Option<ComputerAction>,
    #[serde(default)]
    pub purpose: String,
    #[serde(default)]
    pub expected_outcome: Option<ExpectedOutcome>,
    #[serde(default)]
    pub evidence_needed: Vec<String>,
    #[serde(default)]
    pub uncertainty: f32,
    #[serde(default)]
    pub confidence: f32,
    #[serde(default)]
    pub facts: Vec<FactDraft>,
    #[serde(default)]
    pub requirement_updates: Vec<RequirementUpdate>,
    #[serde(default)]
    pub deliverable_updates: Vec<DeliverableUpdate>,
    #[serde(default)]
    pub resolve_blockers: Vec<String>,
    #[serde(default)]
    pub blocker: Option<BlockerReport>,
    #[serde(default)]
    pub complete_step: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    /// The task needs files, programs or the screen outside the project
    /// folder. The user is asked once before it gets them.
    #[serde(default)]
    pub needs_computer: bool,
    /// Why, in a few words, for the question to the user.
    #[serde(default)]
    pub needs_computer_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GoalAnalysis {
    #[serde(default)]
    pub task_spec: TaskSpec,
    #[serde(default)]
    pub initial_plan: Vec<PlanStepDraft>,
    #[serde(default)]
    pub needs_clarification: bool,
    #[serde(default)]
    pub clarification_questions: Vec<String>,
    /// The complete answer, when the message needs nothing but an answer.
    #[serde(default)]
    pub reply: Option<String>,
}

impl Default for TaskSpec {
    fn default() -> Self {
        TaskSpec::new("")
    }
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

pub fn short_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..8].to_string()
}

pub fn origin_of(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.origin().ascii_serialization().into())
        .filter(|o| o != "null")
        .unwrap_or_default()
}

/// Does `url` belong to the site named by `marker`?
///
/// A marker is either an origin (`https://chatgpt.com`, compared exactly) or a
/// host name (`chatgpt.com`, which also covers its subdomains). The rest of the
/// URL is never searched: a page that merely mentions the site is not the site.
pub fn url_matches_marker(url: &str, marker: &str) -> bool {
    let marker = marker.trim().to_lowercase();
    if marker.is_empty() {
        return false;
    }
    if marker.contains("://") {
        let origin = origin_of(url);
        return !origin.is_empty() && origin == origin_of(&marker);
    }
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_lowercase()))
        .map(|host| host == marker || host.ends_with(&format!(".{marker}")))
        .unwrap_or(false)
}

/// Origins of every http(s) link written in a piece of text.
pub fn origins_in_text(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in text.split(|c: char| c.is_whitespace() || matches!(c, '"' | '<' | '>' | '(' | ')' | '،')) {
        let lower = word.to_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            continue;
        }
        let origin = origin_of(word.trim_end_matches(|c| matches!(c, '.' | ',' | ';' | '!' | '?')));
        if !origin.is_empty() && !out.contains(&origin) {
            out.push(origin);
        }
    }
    out
}

pub fn default_true() -> bool {
    true
}

/// What Teachflow's own screen shows right now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScreenPicture {
    pub width: u32,
    pub height: u32,
    /// Where the mouse is, 0 to 1 of the picture's size.
    pub cursor_x: f64,
    pub cursor_y: f64,
    #[serde(default)]
    pub focused_window: Option<String>,
    /// The picture as PNG.
    #[serde(skip)]
    pub png: Vec<u8>,
}

/// Can the screen be used, and if not, why not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenSupport {
    pub available: bool,
    #[serde(default)]
    pub missing: Vec<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// The screen, as the agent and the mini browser see it.
#[async_trait::async_trait]
pub trait Screen: Send + Sync {
    fn support(&self) -> ScreenSupport;
    async fn picture(&self) -> Result<ScreenPicture, String>;
    /// `button` is `left`, `middle` or `right`.
    async fn click(&self, x: f64, y: f64, button: &str, double: bool) -> Result<(), String>;
    async fn type_text(&self, text: &str, submit: bool) -> Result<(), String>;
    async fn press_key(&self, key: &str) -> Result<(), String>;
}

/// What the user wants done about access to the computer itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputerAnswer {
    /// Let the agent use files outside the project, programs and the screen.
    Allow,
    /// Only for this one time it asked.
    Once,
    /// Keep the work inside the project folder.
    #[default]
    Deny,
}

/// Make a strong password from random bytes. 24 characters that every site
/// accepts, with at least one of each kind.
pub fn password_from_bytes(bytes: &[u8]) -> String {
    const UPPER: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ";
    const LOWER: &[u8] = b"abcdefghijkmnopqrstuvwxyz";
    const DIGIT: &[u8] = b"23456789";
    const OTHER: &[u8] = b"-_!?#@%+=";
    const ALL: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789-_!?#@%+";
    let kind = |b: u8, set: &[u8]| set[(b as usize) % set.len()] as char;
    let mut out = String::new();
    out.push(kind(bytes[0], UPPER));
    out.push(kind(bytes[1], LOWER));
    out.push(kind(bytes[2], DIGIT));
    out.push(kind(bytes[3], OTHER));
    for b in &bytes[4..bytes.len().min(20)] {
        out.push(kind(*b, ALL));
    }
    // Shuffle by rotating with the last byte, so the first four are not
    // always in the same places.
    let n = bytes[bytes.len() - 1] as usize % out.len();
    let rotated = format!("{}{}", &out[n..], &out[..n]);
    rotated
}

/// A made-up person for a new account, picked by `seed`.
pub fn made_up_person(seed: &[u8]) -> (String, String, String) {
    const FIRST: &[&str] = &[
        "Lina", "Adam", "Sara", "Youssef", "Nora", "Karim", "Maya", "Omar", "Salma", "Rayan", "Ines", "Sami",
        "Hiba", "Nabil", "Amal", "Zaid",
    ];
    const LAST: &[&str] = &[
        "Amrani", "Benali", "Idrissi", "Mansouri", "Alaoui", "Bennani", "Tazi", "Haddad", "Naciri", "Fassi", "Ziani",
        "Lahlou", "Sefrioui", "Kettani", "Berrada", "Chraibi",
    ];
    let first = FIRST[seed[0] as usize % FIRST.len()];
    let last = LAST[seed[1] as usize % LAST.len()];
    let tag: String = seed[2..5].iter().map(|b| format!("{b:02x}")).collect();
    (first.to_string(), last.to_string(), format!("{first}.{last}.{}", &tag[..6]).to_lowercase())
}

/// A serializable map used for flexible metadata in UI payloads.
pub type MetaMap = BTreeMap<String, Value>;

//! Brain provider abstraction.
//!
//! The engine only needs two calls: analyze an intent into a task spec/plan and
//! decide the next action from a bounded context. Providers can be:
//!  - `ScriptedBrain` for deterministic tests and demos,
//!  - `HttpBrain` (in the app crate) for any OpenAI-compatible endpoint,
//!  - `ChatBrain` (in the app crate), a signed-in web chat in its own browser window.

use crate::intent::{baseline_plan, baseline_spec};
use crate::types::*;
use async_trait::async_trait;
use std::collections::VecDeque;
use std::sync::Mutex;

/// Why a provider is waiting for the person at the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrainHandoffKind {
    /// The user has to sign in to the brain's page.
    SignIn,
    /// The brain's page shows a CAPTCHA or another human check.
    Challenge,
    /// The free plan ran out of messages, or the service asked to slow down.
    UsageLimit,
}

impl BrainHandoffKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            BrainHandoffKind::SignIn => "sign_in",
            BrainHandoffKind::Challenge => "challenge",
            BrainHandoffKind::UsageLimit => "usage_limit",
        }
    }
    /// Can the provider notice by itself that the user is done?
    pub fn resolves_itself(&self) -> bool {
        !matches!(self, BrainHandoffKind::UsageLimit)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrainHandoff {
    pub kind: BrainHandoffKind,
    pub message: String,
    /// The provider also works if the user decides not to do this.
    pub optional: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrainReadiness {
    Ready,
    NeedsUser(BrainHandoff),
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum BrainError {
    #[error("brain request failed: {0}")]
    Request(String),
    #[error("invalid brain response: {0}")]
    InvalidResponse(String),
    #[error("scripted brain has no more steps")]
    Exhausted,
    #[error("brain provider is not configured: {0}")]
    NotConfigured(String),
    #[error("brain provider stopped")]
    Stopped,
    #[error("the brain is waiting for you: {}", .0.message)]
    NeedsUser(BrainHandoff),
}

#[async_trait]
pub trait BrainProvider: Send + Sync {
    fn name(&self) -> &str;

    /// Analyze the user request into a structured spec and initial plan.
    async fn analyze(
        &self,
        raw_goal: &str,
        baseline: &TaskSpec,
        prompt: &str,
    ) -> Result<GoalAnalysis, BrainError>;

    /// Decide the next step from the bounded context.
    async fn decide(&self, prompt: &str, world: &WorldState) -> Result<BrainDecision, BrainError>;

    /// Can the provider answer right now? The engine asks before the first
    /// prompt and keeps asking while it waits for the user.
    async fn readiness(&self) -> Result<BrainReadiness, BrainError> {
        Ok(BrainReadiness::Ready)
    }

    /// Ask a plain-text question and get a plain-text answer (advisor mode:
    /// a chat gives its best plan once, in normal words, instead of the
    /// structured task protocol). Default: unsupported.
    async fn ask_text(&self, _prompt: &str) -> Result<String, BrainError> {
        Err(BrainError::NotConfigured(
            "this brain cannot answer plain-text questions".into(),
        ))
    }

    /// The user chose to continue without completing an optional handoff.
    fn accept_as_is(&self) {}
}

/// Deterministic provider used by tests, demos and offline smoke runs.
pub struct ScriptedBrain {
    analysis: Option<GoalAnalysis>,
    decisions: Mutex<VecDeque<BrainDecision>>,
    name: String,
}

impl ScriptedBrain {
    pub fn new(analysis: Option<GoalAnalysis>, decisions: Vec<BrainDecision>) -> Self {
        Self {
            analysis,
            decisions: Mutex::new(decisions.into()),
            name: "scripted".to_string(),
        }
    }

    pub fn from_decisions(decisions: Vec<BrainDecision>) -> Self {
        Self::new(None, decisions)
    }

    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    pub fn remaining(&self) -> usize {
        self.decisions.lock().map(|d| d.len()).unwrap_or(0)
    }

    pub fn push(&self, decision: BrainDecision) {
        if let Ok(mut queue) = self.decisions.lock() {
            queue.push_back(decision);
        }
    }
}

#[async_trait]
impl BrainProvider for ScriptedBrain {
    fn name(&self) -> &str {
        &self.name
    }

    async fn analyze(
        &self,
        _raw_goal: &str,
        baseline: &TaskSpec,
        _prompt: &str,
    ) -> Result<GoalAnalysis, BrainError> {
        if let Some(analysis) = &self.analysis {
            return Ok(analysis.clone());
        }
        Ok(GoalAnalysis {
            task_spec: baseline.clone(),
            initial_plan: baseline_plan(baseline),
            needs_clarification: false,
            clarification_questions: Vec::new(),
            reply: None,
        })
    }

    async fn decide(&self, _prompt: &str, _world: &WorldState) -> Result<BrainDecision, BrainError> {
        let mut queue = self.decisions.lock().map_err(|_| BrainError::Stopped)?;
        queue.pop_front().ok_or(BrainError::Exhausted)
    }
}

/// A minimal deterministic decision constructor for tests.
pub fn decision(action: ComputerAction, purpose: &str) -> BrainDecision {
    BrainDecision {
        action: Some(action),
        purpose: purpose.to_string(),
        expected_outcome: Some(ExpectedOutcome {
            kind: OutcomeKind::StateChanged,
            description: purpose.to_string(),
            target: None,
            evidence_keywords: Vec::new(),
        }),
        confidence: 0.8,
        ..Default::default()
    }
}

/// A metadata-only decision (no action) used to record findings/plan updates.
pub fn metadata_only(note: &str) -> BrainDecision {
    BrainDecision {
        note: Some(note.to_string()),
        state_assessment: note.to_string(),
        ..Default::default()
    }
}

/// Convenience helper for tests that need a complete mock analysis.
pub fn mock_analysis(goal: &str) -> GoalAnalysis {
    let baseline = baseline_spec(goal);
    GoalAnalysis {
        task_spec: baseline.clone(),
        initial_plan: baseline_plan(&baseline),
        needs_clarification: false,
        clarification_questions: Vec::new(),
        reply: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn scripted_brain_exhausts_cleanly() {
        let brain = ScriptedBrain::from_decisions(vec![metadata_only("hello")]);
        let world = WorldState::new(
            "t",
            "g",
            TaskSpec::new("g"),
            GoalGraph::default(),
            PermissionState::default(),
        );
        assert!(brain.decide("", &world).await.is_ok());
        assert!(matches!(
            brain.decide("", &world).await,
            Err(BrainError::Exhausted)
        ));
    }

    #[tokio::test]
    async fn scripted_analysis_falls_back_to_baseline_plan() {
        let brain = ScriptedBrain::from_decisions(vec![]);
        let spec = baseline_spec("Find laptops");
        let analysis = brain.analyze("Find laptops", &spec, "").await.unwrap();
        assert!(!analysis.initial_plan.is_empty());
    }
}

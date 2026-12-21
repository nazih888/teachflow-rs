//! Live intervention types shared by the engine and the local web UI.
//!
//! The engine owns the actual channels; these types define the wire contract so
//! interventions, approvals and user answers are consistent everywhere.

use crate::types::ComputerAction;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterventionKind {
    /// Free-form guidance ("also require USB-C", "prefer the cheaper one").
    Instruction,
    /// Correction of a misunderstanding.
    Correction,
    /// The user takes manual control of the browser.
    TakeControl,
    /// The user returns control after doing something manually.
    ReturnControl,
    /// A direct answer to an outstanding question.
    Answer,
    /// Ask the agent for a progress explanation.
    Explain,
    /// Ask for current findings.
    Findings,
    /// Skip the current step.
    SkipStep,
    /// Pause / resume / stop.
    Pause,
    Resume,
    Stop,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Intervention {
    pub id: String,
    pub kind: InterventionKind,
    pub text: String,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub consumed: bool,
}

impl Intervention {
    pub fn new(kind: InterventionKind, text: impl Into<String>) -> Self {
        Self {
            id: format!("in-{}", crate::types::short_id()),
            kind,
            text: text.into(),
            created_at: Utc::now(),
            consumed: false,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct InterventionManager {
    queue: VecDeque<Intervention>,
}

impl InterventionManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, intervention: Intervention) {
        self.queue.push_back(intervention);
    }

    pub fn take_next(&mut self) -> Option<Intervention> {
        self.queue.pop_front()
    }

    pub fn len(&self) -> usize {
        self.queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub fn clear(&mut self) {
        self.queue.clear();
    }
}

/// An action the policy engine flagged as requiring explicit approval.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingApproval {
    pub id: String,
    pub action: ComputerAction,
    pub purpose: String,
    pub reason: String,
    pub cycle: u32,
    pub created_at: DateTime<Utc>,
}

impl PendingApproval {
    pub fn new(action: ComputerAction, purpose: impl Into<String>, reason: impl Into<String>, cycle: u32) -> Self {
        Self {
            id: format!("ap-{}", crate::types::short_id()),
            action,
            purpose: purpose.into(),
            reason: reason.into(),
            cycle,
            created_at: Utc::now(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalResponse {
    pub approval_id: String,
    pub approved: bool,
    #[serde(default)]
    pub note: String,
}

/// A user-visible question or handoff raised by the agent.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserPrompt {
    pub id: String,
    pub message: String,
    pub reason: String,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub answer: Option<String>,
}

impl UserPrompt {
    pub fn new(message: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            id: format!("q-{}", crate::types::short_id()),
            message: message.into(),
            reason: reason.into(),
            created_at: Utc::now(),
            answer: None,
        }
    }
}

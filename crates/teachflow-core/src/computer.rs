//! Universal computer adapter contract.
//!
//! The reasoning layer asks for semantic operations; adapters (browser, files,
//! terminal, mock) perform them and return typed results. The engine applies
//! the permission policy before calling `execute`.

use crate::progress;
use crate::types::*;
use async_trait::async_trait;
use std::path::PathBuf;

#[derive(Debug, Clone, thiserror::Error)]
pub enum ComputerError {
    #[error("browser error: {0}")]
    Browser(String),
    #[error("CDP error: {0}")]
    Cdp(String),
    #[error("tab not found: {0}")]
    TabNotFound(String),
    #[error("element not found: {0}")]
    ElementNotFound(String),
    #[error("file error: {0}")]
    File(String),
    #[error("workspace error: {0}")]
    Workspace(String),
    #[error("terminal error: {0}")]
    Terminal(String),
    #[error("command timed out after {0} ms")]
    Timeout(u64),
    #[error("action is unsupported by this adapter: {0}")]
    Unsupported(String),
    #[error("policy denied: {0}")]
    Policy(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("{0}")]
    Other(String),
}

impl ComputerError {
    pub fn other(message: impl Into<String>) -> Self {
        ComputerError::Other(message.into())
    }
}

pub type ComputerResult<T> = Result<T, ComputerError>;

/// Adapter capabilities advertised to the planner and UI.
#[async_trait]
pub trait AgentComputer: Send + Sync {
    fn capabilities(&self) -> Vec<Capability>;

    fn workspace_root(&self) -> PathBuf;

    async fn list_tabs(&self) -> ComputerResult<Vec<TabInfo>>;

    async fn open_tab(&self, url: &str, name: Option<&str>) -> ComputerResult<TabInfo>;

    async fn close_tab(&self, tab_id: &str) -> ComputerResult<()>;

    async fn observe(
        &self,
        tab_id: Option<&str>,
        mode: ObserveMode,
    ) -> ComputerResult<Observation>;

    async fn execute(&self, action: &ComputerAction) -> ComputerResult<ActionResult>;

    /// Verify an expectation. The default compares the current observation with
    /// the previous one using the core evaluator; adapters with richer state may
    /// override it. The engine normally verifies itself with fresh observations,
    /// this method exists for adapters that need custom checks.
    async fn verify(
        &self,
        expectation: &ExpectedOutcome,
        action_result: &ActionResult,
        previous: Option<&Observation>,
        current: Option<&Observation>,
    ) -> ComputerResult<VerificationResult> {
        Ok(progress::evaluate_expectation(
            expectation,
            action_result,
            previous,
            current,
        ))
    }

    /// Engine calls this after the permission engine has approved the run's
    /// workspace policy; adapters that enforce a process-wide flag override it.
    fn set_allow_outside(&self, _allow: bool) {}

    /// Teachflow's own screen, when this computer has one.
    fn screen(&self) -> Option<std::sync::Arc<dyn Screen>> {
        None
    }

    /// Type into a field of a page, also a secret one when `secret` is set.
    /// Only the sign-in flow calls this, after the user approved that very
    /// sign-in. The result never contains the text.
    async fn type_secret(
        &self,
        _tab_id: &str,
        _ref_id: &str,
        _text: &str,
        _secret: bool,
    ) -> ComputerResult<ActionResult> {
        Err(ComputerError::Unsupported("typing into a field".into()))
    }

    /// Press the button that sends a login form, and say where the page is
    /// afterwards. Part of the sign-in flow.
    async fn submit_form(&self, _tab_id: &str, _ref_id: &str) -> ComputerResult<ActionResult> {
        Err(ComputerError::Unsupported("sending a form".into()))
    }

    /// Put a page in front of the user, for the moments when they have to act.
    async fn bring_to_front(&self, _tab_id: &str) {}

    async fn shutdown(&self) {}
}

/// Convenience: a computer with a deterministic in-memory behavior is provided
/// by the `teachflow-computer` crate (`MockComputer`).
pub fn capability(
    id: &str,
    name: &str,
    description: &str,
    category: &str,
    risk: RiskLevel,
) -> Capability {
    Capability {
        id: id.to_string(),
        name: name.to_string(),
        description: description.to_string(),
        category: category.to_string(),
        risk,
        target_ref: None,
    }
}

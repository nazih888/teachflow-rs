//! Recovery Engine — decide how to react to a failed expectation, a loop or an
//! unresolved blocker. The engine executes the decision and keeps a small
//! escalation counter so the agent asks for help instead of thrashing.

use crate::progress::{LoopKind, ProgressEvaluation};
use crate::types::Blocker;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum RecoveryAction {
    Continue,
    ObserveAndReassess { reason: String },
    Replan { reason: String },
    AskUser { reason: String },
    PauseForIntervention { reason: String },
    Abort { reason: String },
}

impl RecoveryAction {
    pub fn reason(&self) -> Option<&str> {
        match self {
            RecoveryAction::Continue => None,
            RecoveryAction::ObserveAndReassess { reason }
            | RecoveryAction::Replan { reason }
            | RecoveryAction::AskUser { reason }
            | RecoveryAction::PauseForIntervention { reason }
            | RecoveryAction::Abort { reason } => Some(reason),
        }
    }
}

pub struct RecoveryContext<'a> {
    pub progress: &'a ProgressEvaluation,
    pub consecutive_failures: u32,
    pub open_blockers: &'a [Blocker],
    pub actions_used: u32,
    pub max_actions: u32,
    /// How many recovery attempts happened without meaningful progress.
    pub recovery_attempts: u32,
}

pub fn choose_recovery(context: &RecoveryContext<'_>) -> RecoveryAction {
    let p = context.progress;

    if context.actions_used >= context.max_actions {
        return RecoveryAction::Abort {
            reason: format!(
                "action budget exhausted ({}/{})",
                context.actions_used, context.max_actions
            ),
        };
    }

    let user_blockers: Vec<&Blocker> = context
        .open_blockers
        .iter()
        .filter(|b| b.requires_user || b.kind.requires_human())
        .collect();
    if let Some(blocker) = user_blockers.first() {
        return RecoveryAction::PauseForIntervention {
            reason: format!("waiting for user: {}", blocker.description),
        };
    }

    if context.consecutive_failures >= 5 {
        return RecoveryAction::AskUser {
            reason: format!(
                "{} consecutive actions failed; the current approach is not working",
                context.consecutive_failures
            ),
        };
    }
    if context.consecutive_failures >= 2 {
        return RecoveryAction::Replan {
            reason: format!(
                "{} consecutive actions failed; revise the approach",
                context.consecutive_failures
            ),
        };
    }

    if context.recovery_attempts >= 3 && !p.meaningful_progress {
        return RecoveryAction::AskUser {
            reason: "several recovery attempts have not produced progress; ask the user for guidance"
                .to_string(),
        };
    }

    if let Some(loop_kind) = p.loop_detected {
        return match loop_kind {
            LoopKind::ActionLoop => RecoveryAction::ObserveAndReassess {
                reason: "the same action was repeated without changing the state; observe and reassess"
                    .to_string(),
            },
            LoopKind::NavigationLoop => RecoveryAction::Replan {
                reason: "navigation is cycling between pages; change the strategy".to_string(),
            },
            LoopKind::StateLoop => RecoveryAction::ObserveAndReassess {
                reason: "the state did not change; check for loading, errors or a blocker".to_string(),
            },
            LoopKind::SemanticLoop => RecoveryAction::Replan {
                reason: "actions are not advancing the task; replan the current subgoal".to_string(),
            },
        };
    }

    if p.stagnation >= 4 {
        return RecoveryAction::Replan {
            reason: format!(
                "{} actions without meaningful progress; replan the current subgoal",
                p.stagnation
            ),
        };
    }
    if p.stagnation >= 2 && !p.meaningful_progress {
        return RecoveryAction::ObserveAndReassess {
            reason: "no meaningful progress in the last actions; re-observe before deciding".to_string(),
        };
    }

    let other_blockers: Vec<&Blocker> = context
        .open_blockers
        .iter()
        .filter(|b| !(b.requires_user || b.kind.requires_human()))
        .collect();
    if let Some(blocker) = other_blockers.first() {
        return RecoveryAction::ObserveAndReassess {
            reason: format!("blocker present: {}", blocker.description),
        };
    }

    RecoveryAction::Continue
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::BlockerKind::{self, *};

    fn progress() -> ProgressEvaluation {
        ProgressEvaluation {
            recommendation: "continue".into(),
            ..Default::default()
        }
    }

    fn blocker(kind: BlockerKind, requires_user: bool) -> Blocker {
        Blocker {
            id: "b".into(),
            description: "blocker".into(),
            kind,
            requires_user,
            resolved: false,
            tab_id: None,
            since: chrono::Utc::now(),
        }
    }

    fn ctx<'a>(p: &'a ProgressEvaluation, blockers: &'a [Blocker]) -> RecoveryContext<'a> {
        RecoveryContext {
            progress: p,
            consecutive_failures: 0,
            open_blockers: blockers,
            actions_used: 1,
            max_actions: 100,
            recovery_attempts: 0,
        }
    }

    #[test]
    fn budget_exhaustion_aborts() {
        let p = progress();
        let mut c = ctx(&p, &[]);
        c.actions_used = 100;
        assert!(matches!(choose_recovery(&c), RecoveryAction::Abort { .. }));
    }

    #[test]
    fn user_blocker_pauses() {
        let p = progress();
        let blockers = vec![blocker(Authentication, true)];
        assert!(matches!(
            choose_recovery(&ctx(&p, &blockers)),
            RecoveryAction::PauseForIntervention { .. }
        ));
    }

    #[test]
    fn loops_trigger_recovery() {
        let mut p = progress();
        p.loop_detected = Some(LoopKind::ActionLoop);
        assert!(matches!(
            choose_recovery(&ctx(&p, &[])),
            RecoveryAction::ObserveAndReassess { .. }
        ));
        p.loop_detected = Some(LoopKind::SemanticLoop);
        assert!(matches!(choose_recovery(&ctx(&p, &[])), RecoveryAction::Replan { .. }));
    }

    #[test]
    fn repeated_recovery_escalates_to_user() {
        let p = progress();
        let mut c = ctx(&p, &[]);
        c.recovery_attempts = 3;
        assert!(matches!(choose_recovery(&c), RecoveryAction::AskUser { .. }));
    }
    #[test]
    fn failures_replan_then_ask() {
        let p = progress();
        let mut c = ctx(&p, &[]);
        c.consecutive_failures = 2;
        assert!(matches!(choose_recovery(&c), RecoveryAction::Replan { .. }));
        c.consecutive_failures = 5;
        assert!(matches!(choose_recovery(&c), RecoveryAction::AskUser { .. }));
    }
}

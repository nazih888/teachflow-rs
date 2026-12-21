//! Dynamic Planner — a revisioned goal graph.
//!
//! The planner does not force the agent to keep a fixed recipe. The brain can
//! complete steps, invalidate steps (and everything depending on them), or
//! replace every not-yet-completed step with a fresh short plan. The host also
//! owns a deterministic fallback replanner used when a strategy stalls or the
//! user changes the task mid-flight.

use crate::types::*;

#[derive(Debug, Clone, Default)]
pub struct PlanApplication {
    pub replaced: bool,
    pub completed: Vec<String>,
    pub invalidated: Vec<String>,
}

/// Apply a brain-provided plan update to the goal graph.
///
/// Order: replacement -> explicit completions -> invalidations. Any active step
/// that is invalidated stops being active; the engine calls
/// [`GoalGraph::ensure_active_step`] afterwards.
pub fn apply_plan_update(
    plan: &mut GoalGraph,
    update: &PlanUpdate,
    evidence_id: Option<String>,
) -> PlanApplication {
    let mut application = PlanApplication::default();

    if let Some(drafts) = &update.replace_pending {
        let drafts: Vec<PlanStepDraft> = drafts
            .iter()
            .filter(|d| !d.title.trim().is_empty())
            .cloned()
            .collect();
        if !drafts.is_empty() {
            plan.replace_pending(drafts);
            application.replaced = true;
        }
    }

    for id in &update.complete {
        let id = id.trim();
        if id.is_empty() {
            continue;
        }
        if plan.mark_completed(id, evidence_id.clone()) {
            application.completed.push(id.to_string());
        }
    }

    for id in &update.invalidate {
        let id = id.trim();
        if id.is_empty() {
            continue;
        }
        for affected in plan.invalidate(id) {
            if !application.invalidated.contains(&affected) {
                application.invalidated.push(affected);
            }
        }
    }

    if let Some(note) = &update.note {
        if !note.trim().is_empty() {
            plan.revision += 1;
        }
    }
    application
}

fn step_draft(
    id: String,
    title: &str,
    description: String,
    depends_on: Vec<String>,
    goal_refs: Vec<String>,
    verification: bool,
) -> PlanStepDraft {
    PlanStepDraft {
        id: Some(id),
        title: title.to_string(),
        description,
        depends_on,
        goal_refs,
        verification,
    }
}

/// Deterministic adaptive plan used for:
///  - the initial fallback plan when the brain has none,
///  - replanning after stagnation or repeated failure,
///  - re-planning after a live user intervention invalidates pending steps.
///
/// Step ids are namespaced by the next plan revision so they can never collide
/// with retained completed steps.
pub fn build_adaptive_plan(spec: &TaskSpec, world: &WorldState, reason: &str) -> Vec<PlanStepDraft> {
    let next_rev = world.plan.revision + 1;
    let prefix = format!("r{next_rev}");
    let open_goal_refs: Vec<String> = spec
        .open_requirements()
        .into_iter()
        .map(|r| r.id.clone())
        .collect();
    let goal_refs = if open_goal_refs.is_empty() {
        spec.explicit_requirements
            .iter()
            .filter(|r| !r.removed)
            .map(|r| r.id.clone())
            .collect()
    } else {
        open_goal_refs
    };

    let collect_id = format!("{prefix}-collect");
    let verify_id = format!("{prefix}-verify");
    let deliver_id = format!("{prefix}-deliver");

    let mut steps = Vec::new();

    let needs_user_blocker = world
        .open_blockers()
        .iter()
        .any(|b| b.requires_user || b.kind.requires_human());
    let needs_recovery = !world
        .open_blockers()
        .iter()
        .filter(|b| !(b.requires_user || b.kind.requires_human()))
        .collect::<Vec<_>>()
        .is_empty();

    let mut first_dependency = Vec::new();
    if needs_user_blocker {
        let unblock_id = format!("{prefix}-unblock");
        steps.push(step_draft(
            unblock_id.clone(),
            "Resolve the user-dependent blocker",
            "Complete the required handoff, sign-in, approval or missing information, then re-observe."
                .into(),
            vec![],
            vec![],
            false,
        ));
        first_dependency = vec![unblock_id];
    } else if needs_recovery {
        let recover_id = format!("{prefix}-recover");
        steps.push(step_draft(
            recover_id.clone(),
            "Resolve the open blocker through a legitimate alternative",
            "Reassess the interface or use another authorized path; do not bypass the obstacle."
                .into(),
            vec![],
            vec![],
            false,
        ));
        first_dependency = vec![recover_id];
    }

    steps.push(step_draft(
        collect_id.clone(),
        "Gather verified evidence for the remaining requirements",
        format!(
            "Use authorized interfaces to collect missing information. Replanned because: {reason}"
        ),
        first_dependency,
        goal_refs.clone(),
        false,
    ));
    steps.push(step_draft(
        verify_id.clone(),
        "Execute and verify outcomes against expectations",
        "For each mutation state the expected outcome, execute, observe, and compare expected vs actual."
            .into(),
        vec![collect_id.clone()],
        goal_refs.clone(),
        true,
    ));
    steps.push(step_draft(
        deliver_id,
        "Deliver the result and pass completion verification",
        "Assemble verified findings, explicitly list limitations, satisfy every requirement with evidence, then finish."
            .into(),
        vec![verify_id],
        goal_refs,
        true,
    ));

    // Only prefix-unique for pending steps; completed steps are kept as-is.
    steps
}

/// Replan by invalidating pending work and installing `drafts`.
/// Completed steps are retained. Returns the ids of the newly installed steps.
pub fn replan(plan: &mut GoalGraph, drafts: Vec<PlanStepDraft>) -> Vec<String> {
    let drafts: Vec<PlanStepDraft> = drafts
        .into_iter()
        .filter(|d| !d.title.trim().is_empty())
        .collect();
    if drafts.is_empty() {
        return Vec::new();
    }
    plan.replace_pending(drafts);
    plan.ensure_active_step();
    plan.steps
        .iter()
        .filter(|s| matches!(s.status, StepStatus::Pending | StepStatus::InProgress))
        .map(|s| s.id.clone())
        .collect()
}

/// Convenience: apply an adaptive fallback plan to the graph.
pub fn replan_adaptive(spec: &TaskSpec, world: &mut WorldState, reason: &str) -> Vec<String> {
    let drafts = build_adaptive_plan(spec, world, reason);
    replan(&mut world.plan, drafts)
}

/// A short human-readable description of the current focus.
pub fn current_focus(world: &WorldState) -> String {
    if let Some(id) = &world.current_subgoal {
        if let Some(step) = world.plan.step(id) {
            return format!("{}: {}", step.id, step.title);
        }
    }
    if let Some(step) = world.plan.active_step() {
        return format!("{}: {}", step.id, step.title);
    }
    if let Some(step) = world
        .plan
        .steps
        .iter()
        .find(|s| s.status == StepStatus::Pending)
    {
        return format!("{}: {}", step.id, step.title);
    }
    "No remaining plan steps — verify completion".to_string()
}

/// Titles of steps that still need work, with their status marker.
pub fn remaining_titles(world: &WorldState) -> Vec<String> {
    world
        .plan
        .steps
        .iter()
        .filter(|s| {
            matches!(
                s.status,
                StepStatus::Pending
                    | StepStatus::InProgress
                    | StepStatus::Blocked
                    | StepStatus::Failed
                    | StepStatus::Invalidated
            )
        })
        .map(|s| format!("[{}] {} — {}", status_marker(s.status), s.title, s.id))
        .collect()
}

pub fn status_marker(status: StepStatus) -> &'static str {
    match status {
        StepStatus::Pending => " ",
        StepStatus::InProgress => ">",
        StepStatus::Completed => "x",
        StepStatus::Failed => "!",
        StepStatus::Skipped => "-",
        StepStatus::Blocked => "#",
        StepStatus::Invalidated => "~",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> GoalGraph {
        GoalGraph::from_drafts(
            "goal",
            vec![
                PlanStepDraft { id: Some("a".into()), title: "A".into(), ..Default::default() },
                PlanStepDraft {
                    id: Some("b".into()),
                    title: "B".into(),
                    depends_on: vec!["a".into()],
                    ..Default::default()
                },
                PlanStepDraft {
                    id: Some("c".into()),
                    title: "C".into(),
                    depends_on: vec!["b".into()],
                    ..Default::default()
                },
            ],
        )
    }

    #[test]
    fn invalidation_cascades_to_dependents() {
        let mut g = plan();
        g.mark_completed("a", None);
        let affected = g.invalidate("b");
        assert_eq!(affected, vec!["b".to_string(), "c".to_string()]);
        assert_eq!(g.step("a").unwrap().status, StepStatus::Completed);
        assert_eq!(g.step("c").unwrap().status, StepStatus::Invalidated);
    }

    #[test]
    fn replace_pending_keeps_completed_and_avoids_id_collisions() {
        let mut g = plan();
        g.mark_completed("a", None);
        let drafts = vec![
            PlanStepDraft { id: Some("a".into()), title: "New A".into(), ..Default::default() },
            PlanStepDraft { id: Some("b".into()), title: "New B".into(), ..Default::default() },
        ];
        g.replace_pending(drafts);
        assert_eq!(g.step("a").unwrap().status, StepStatus::Completed);
        assert!(g.steps.len() >= 3);
        let pending_ids: Vec<_> = g
            .steps
            .iter()
            .filter(|s| s.status == StepStatus::Pending)
            .map(|s| s.id.clone())
            .collect();
        assert_eq!(pending_ids.len(), 2);
        assert_ne!(pending_ids[0], "a");
    }

    #[test]
    fn adaptive_plan_starts_with_unblock_when_human_needed() {
        let spec = crate::intent::baseline_spec("Log in and check orders");
        let mut world = WorldState::new(
            "t1",
            "goal",
            spec.clone(),
            GoalGraph::from_drafts("goal", crate::intent::baseline_plan(&spec)),
            PermissionState::default(),
        );
        world.add_blocker("Session expired", BlockerKind::Authentication, true, None);
        let drafts = build_adaptive_plan(&spec, &world, "test");
        assert!(drafts[0].title.to_lowercase().contains("blocker"));
        assert_eq!(drafts[1].depends_on, vec![drafts[0].id.clone().unwrap()]);
    }
}

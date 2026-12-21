//! World State maintenance helpers.
//!
//! `WorldState` (in `types.rs`) is the persistent representation of what the
//! agent believes about the goal, the environment, findings, evidence, plan,
//! execution history and blockers. Everything that mutates it from a brain
//! decision or an action result is funnelled through this module so the
//! invariants stay in one place.

use crate::permissions;
use crate::planner;
use crate::types::*;
use chrono::Utc;

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct WorldUpdateSummary {
    pub new_facts: usize,
    pub updated_facts: usize,
    pub requirement_changes: usize,
    pub deliverable_changes: usize,
    pub completed_steps: Vec<String>,
    pub invalidated_steps: Vec<String>,
    pub blocker_added: Option<String>,
    pub resolved_blockers: Vec<String>,
    pub plan_replaced: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FactNovelty {
    New,
    Updated,
}

fn add_evidence(world: &mut WorldState, description: &str, source: &str, verified: bool) -> String {
    let evidence = Evidence::new(description, source, verified);
    let id = evidence.id.clone();
    world.knowledge.evidence.push(evidence);
    if world.knowledge.evidence.len() > 500 {
        // Keep evidence store bounded; drop oldest unverified records first.
        if let Some(pos) = world
            .knowledge
            .evidence
            .iter()
            .position(|e| !e.verified)
        {
            world.knowledge.evidence.remove(pos);
        }
    }
    id
}

/// Insert/refresh a fact and report whether it was new.
pub fn upsert_fact(world: &mut WorldState, draft: FactDraft, source: &str) -> FactNovelty {
    let existed = world
        .knowledge
        .facts
        .iter()
        .any(|f| f.statement.trim().eq_ignore_ascii_case(draft.statement.trim()));
    world.add_fact(draft, source);
    if existed {
        FactNovelty::Updated
    } else {
        FactNovelty::New
    }
}

/// Mark a requirement as satisfied/unsatisfied with optional supporting
/// evidence. Creates a verified evidence record when `satisfied == true`.
pub fn set_requirement(
    world: &mut WorldState,
    id: &str,
    satisfied: Option<bool>,
    removed: Option<bool>,
    evidence: Option<&str>,
) -> bool {
    let evidence_id = evidence
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .map(|desc| {
            let verified = satisfied.unwrap_or(false);
            add_evidence(world, desc, "brain", verified)
        });
    let Some(req) = world.spec.requirement_mut(id) else {
        return false;
    };
    if let Some(value) = satisfied {
        req.satisfied = value;
    }
    if let Some(value) = removed {
        req.removed = value;
    }
    if let Some(ev) = evidence_id {
        if !req.evidence_ids.contains(&ev) {
            req.evidence_ids.push(ev);
        }
    }
    true
}

/// Apply the structured metadata of a brain decision to the world state:
/// plan updates, facts, requirement updates, deliverable updates, blocker
/// changes, completed step and notes.
pub fn apply_decision_updates(world: &mut WorldState, decision: &BrainDecision) -> WorldUpdateSummary {
    let mut summary = WorldUpdateSummary::default();

    if let Some(update) = &decision.plan_update {
        let application = planner::apply_plan_update(&mut world.plan, update, None);
        summary.plan_replaced = application.replaced;
        summary.completed_steps.extend(application.completed);
        for id in application.invalidated {
            if !summary.invalidated_steps.contains(&id) {
                summary.invalidated_steps.push(id);
            }
        }
    }

    for draft in &decision.facts {
        if draft.statement.trim().is_empty() {
            continue;
        }
        match upsert_fact(world, draft.clone(), "brain") {
            FactNovelty::New => summary.new_facts += 1,
            FactNovelty::Updated => summary.updated_facts += 1,
        }
    }

    for update in &decision.requirement_updates {
        if update.id.trim().is_empty() {
            continue;
        }
        if set_requirement(
            world,
            update.id.trim(),
            update.satisfied,
            update.removed,
            update.evidence.as_deref(),
        ) {
            summary.requirement_changes += 1;
        }
    }

    for update in &decision.deliverable_updates {
        if update.id.trim().is_empty() {
            continue;
        }
        let evidence_id = update
            .evidence
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty())
            .map(|desc| add_evidence(world, desc, "brain", update.completed.unwrap_or(true)));
        if let Some(deliverable) = world
            .spec
            .deliverables
            .iter_mut()
            .find(|d| d.id == update.id)
        {
            if let Some(done) = update.completed {
                deliverable.completed = done;
            }
            if let Some(ev) = evidence_id {
                if !deliverable.evidence_ids.contains(&ev) {
                    deliverable.evidence_ids.push(ev);
                }
            }
            summary.deliverable_changes += 1;
        }
    }

    if let Some(complete_step) = &decision.complete_step {
        let step_id = complete_step.trim();
        if !step_id.is_empty() {
            let target = if world.plan.step(step_id).is_some() {
                Some(step_id.to_string())
            } else {
                world.plan.active_step().map(|s| s.id.clone())
            };
            if let Some(id) = target {
                if world.plan.mark_completed(&id, None) && !summary.completed_steps.contains(&id) {
                    summary.completed_steps.push(id);
                }
            }
        }
    }

    if let Some(blocker) = &decision.blocker {
        if !blocker.description.trim().is_empty() {
            let description = blocker.description.trim();
            let existing = world.open_blockers().into_iter().find(|b| {
                b.description.trim().eq_ignore_ascii_case(description)
            }).map(|b| b.id.clone());
            if let Some(id) = existing {
                summary.blocker_added = Some(id);
            } else {
                let kind = blocker.kind.clone().unwrap_or(BlockerKind::Other);
                let requires_user =
                    blocker.requires_user || kind.requires_human();
                let blocker = world.add_blocker(
                    description,
                    kind,
                    requires_user,
                    decision
                        .action
                        .as_ref()
                        .and_then(|a| a.tab_id().map(str::to_string)),
                );
                summary.blocker_added = Some(blocker.id);
            }
        }
    }

    for id in &decision.resolve_blockers {
        let id = id.trim();
        let targets: Vec<String> = if id.is_empty() || id.eq_ignore_ascii_case("all") {
            world.open_blockers().into_iter().map(|b| b.id.clone()).collect()
        } else if world.blockers.iter().any(|b| b.id == id) {
            vec![id.to_string()]
        } else {
            // Allow resolving by kind name as a convenience.
            world
                .open_blockers()
                .into_iter()
                .filter(|b| format!("{:?}", b.kind).eq_ignore_ascii_case(id))
                .map(|b| b.id.clone())
                .collect()
        };
        for target in targets {
            if world.resolve_blocker(&target) {
                summary.resolved_blockers.push(target);
            }
        }
    }

    if let Some(note) = &decision.note {
        if !note.trim().is_empty() {
            world.push_feedback(format!("Brain note: {}", note.trim()));
        }
    }

    world.updated_at = Utc::now();
    summary
}

/// Record a successful (or at least executed) action in the execution history.
pub fn record_action(world: &mut WorldState, action: &ComputerAction, summary: &str, cycle: u32) {
    world.execution.last_action = Some(ActionRecord {
        action: action.clone(),
        summary: summary.to_string(),
        cycle,
        at: Utc::now(),
    });
    world.cycle = cycle;
    world.updated_at = Utc::now();
}

pub fn record_success(world: &mut WorldState) {
    world.execution.consecutive_failures = 0;
    world.updated_at = Utc::now();
}

pub fn record_failure(
    world: &mut WorldState,
    action: Option<&ComputerAction>,
    error: &str,
    cycle: u32,
) {
    world.execution.failed_attempts.push(FailedAttempt {
        action: action.cloned(),
        error: error.to_string(),
        cycle,
        at: Utc::now(),
    });
    let len = world.execution.failed_attempts.len();
    if len > 40 {
        world.execution.failed_attempts.drain(0..len - 40);
    }
    world.execution.consecutive_failures += 1;
    world.cycle = cycle;
    world.updated_at = Utc::now();
}

/// Find a deliverable matching an artifact and mark it complete with evidence.
pub fn link_artifact_to_deliverable(world: &mut WorldState, artifact: &Artifact) {
    if !world.artifacts.iter().any(|a| a.id == artifact.id) {
        world.artifacts.push(artifact.clone());
    }
    let kind_lower = artifact.kind.to_lowercase();
    let name_lower = artifact.name.to_lowercase();
    let evidence_id = add_evidence(
        world,
        &format!(
            "Artifact created: {} ({}, {} bytes) at {}",
            artifact.name, artifact.kind, artifact.bytes, artifact.path
        ),
        "computer",
        true,
    );
    for deliverable in &mut world.spec.deliverables {
        let kind = deliverable.kind.to_lowercase();
        if kind.is_empty() {
            continue;
        }
        let matches = kind_lower == kind
            || kind_lower.contains(&kind)
            || kind.contains(&kind_lower)
            || name_lower.ends_with(&format!(".{kind}"))
            || (kind == "code"
                && matches!(
                    kind_lower.as_str(),
                    "rust" | "python" | "javascript" | "typescript" | "code" | "source"
                ))
            || (kind == "document"
                && matches!(kind_lower.as_str(), "md" | "txt" | "docx" | "odt" | "document"));
        if matches {
            deliverable.completed = true;
            deliverable.artifact_id = Some(artifact.id.clone());
            if !deliverable.evidence_ids.contains(&evidence_id) {
                deliverable.evidence_ids.push(evidence_id.clone());
            }
        }
    }
}

/// Auto-resolve non-human blockers after meaningful verified progress.
pub fn resolve_automatable_blockers(world: &mut WorldState) -> Vec<String> {
    let ids: Vec<String> = world
        .open_blockers()
        .into_iter()
        .filter(|b| !b.requires_user && !b.kind.requires_human())
        .filter(|b| {
            !matches!(
                b.kind,
                BlockerKind::Authentication
                    | BlockerKind::Captcha
                    | BlockerKind::Permission
                    | BlockerKind::MissingInformation
                    | BlockerKind::Policy
            )
        })
        .map(|b| b.id.clone())
        .collect();
    let mut resolved = Vec::new();
    for id in ids {
        if world.resolve_blocker(&id) {
            resolved.push(id);
        }
    }
    resolved
}

/// Origin authorization helper used after opening or navigating tabs.
pub fn authorize_origin(world: &mut WorldState, tab_id: &str, url: &str) {
    let origin = origin_of(url);
    if origin.is_empty() {
        return;
    }
    if let Some(tab) = world.permissions.tab_mut(tab_id) {
        if !tab.origins.contains(&origin) {
            tab.origins.push(origin);
        }
    }
}

pub fn note_tab_created(world: &mut WorldState, info: &TabInfo, name: Option<&str>) {
    let origin = origin_of(&info.url);
    if !world.permissions.tabs.iter().any(|t| t.tab_id == info.id) {
        let mut permission =
            TabPermission::new(info.id.clone(), name.unwrap_or(&info.title), origin.clone());
        permission.is_brain_tab = info.is_brain_tab;
        permission.authorized = info.authorized || !info.is_brain_tab;
        world.permissions.tabs.push(permission);
    }
    if !world.environment.tabs.iter().any(|t| t.id == info.id) {
        world.environment.tabs.push(TabState {
            id: info.id.clone(),
            name: name.unwrap_or(&info.title).to_string(),
            url: info.url.clone(),
            origin,
            authorized: info.authorized || !info.is_brain_tab,
            is_brain_tab: info.is_brain_tab,
            last_observation_id: None,
            last_content_hash: None,
            last_screenshot_path: None,
            last_seen_at: None,
        });
    }
}

pub fn note_tab_closed(world: &mut WorldState, tab_id: &str) {
    world.permissions.tabs.retain(|t| t.tab_id != tab_id);
    world.environment.tabs.retain(|t| t.id != tab_id);
    if world.environment.active_tab_id.as_deref() == Some(tab_id) {
        world.environment.active_tab_id = None;
    }
}

/// When a user takes manual control and later returns it, every observation
/// tied to a tab may be stale. Mark this explicitly in the world so the brain
/// performs a fresh observation instead of trusting old refs.
pub fn mark_observations_stale(world: &mut WorldState, reason: &str) {
    for tab in &mut world.environment.tabs {
        tab.last_observation_id = None;
    }
    if let Some(obs) = &mut world.last_observation {
        obs.content_hash.clear();
    }
    world.push_feedback(format!("Observations were invalidated: {reason}. Observe again before acting."));
    world.updated_at = Utc::now();
}

/// Mark a live user intervention in the world and signal whether a replan is
/// required. The caller (engine) decides how aggressively to replan.
pub fn apply_intervention(world: &mut WorldState, text: &str) -> bool {
    let changed = crate::intent::apply_intervention(&mut world.spec, text);
    world.push_feedback(format!("Live user instruction: {}", text.trim()));
    world.updated_at = Utc::now();
    changed
}

/// Human-readable snapshot of the world for the UI and completion summaries.
pub fn summarize(world: &WorldState) -> String {
    let mut out = String::new();
    out.push_str(&format!("Objective: {}\n", world.spec.objective));
    out.push_str(&format!("Status: {}\n", world.plan_status_label()));
    let done = world.plan.completed_steps().len();
    out.push_str(&format!("Plan: {done}/{} steps completed\n", world.plan.steps.len()));
    let confirmed = world
        .knowledge
        .facts
        .iter()
        .filter(|f| f.status == FactStatus::Confirmed)
        .count();
    out.push_str(&format!(
        "Findings: {} confirmed, {} inferred, {} unknown, {} conflicting\n",
        confirmed,
        world.knowledge.facts.iter().filter(|f| f.status == FactStatus::Inferred).count(),
        world.knowledge.facts.iter().filter(|f| f.status == FactStatus::Unknown).count(),
        world.knowledge.facts.iter().filter(|f| f.status == FactStatus::Conflicting).count(),
    ));
    if !world.open_blockers().is_empty() {
        out.push_str("Blockers:\n");
        for b in world.open_blockers() {
            out.push_str(&format!("  - [{}] {}\n", b.kind.label(), b.description));
        }
    }
    out
}

impl GoalGraph {
    pub fn status_label(&self) -> String {
        let total = self.steps.len();
        let done = self.completed_steps().len();
        format!("{done}/{total} steps completed")
    }
}

impl WorldState {
    pub fn plan_status_label(&self) -> String {
        if self.plan.pending_steps().is_empty() {
            "all plan steps completed".to_string()
        } else {
            planner::current_focus(self)
        }
    }

    pub fn is_authorized_tab(&self, tab_id: &str) -> bool {
        permissions::tab_authorized(&self.permissions, tab_id)
    }

    pub fn active_or_first_tab(&self) -> Option<String> {
        if let Some(id) = &self.environment.active_tab_id {
            if self
                .permissions
                .tab(id)
                .map(|t| t.authorized && !t.is_brain_tab)
                .unwrap_or(false)
            {
                return Some(id.clone());
            }
        }
        self.permissions
            .tabs
            .iter()
            .find(|t| t.authorized && !t.is_brain_tab)
            .map(|t| t.tab_id.clone())
    }
}

impl BlockerKind {
    pub fn label(&self) -> &'static str {
        match self {
            BlockerKind::Authentication => "authentication",
            BlockerKind::Captcha => "captcha",
            BlockerKind::Permission => "permission",
            BlockerKind::MissingApplication => "missing application",
            BlockerKind::MissingInformation => "missing information",
            BlockerKind::UnexpectedDialog => "unexpected dialog",
            BlockerKind::Network => "network",
            BlockerKind::Policy => "policy",
            BlockerKind::Other => "other",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intent::baseline_spec;

    fn world() -> WorldState {
        let spec = baseline_spec("Compare monitors under $300 and recommend one");
        let plan = GoalGraph::from_drafts("goal", planner::build_adaptive_plan(&spec, &WorldState::new("t", "g", spec.clone(), GoalGraph::default(), PermissionState::default()), "initial"));
        WorldState::new("task-1", spec.objective.clone(), spec, plan, PermissionState::default())
    }

    #[test]
    fn applies_facts_requirements_deliverables_and_blockers() {
        let mut w = world();
        let req_id = w.spec.explicit_requirements[0].id.clone();
        let del_id = w.spec.deliverables[0].id.clone();
        let decision = BrainDecision {
            facts: vec![
                FactDraft { statement: "Monitor A costs 250 USD".into(), status: Some(FactStatus::Confirmed), source: Some("shop".into()), evidence: Some("Product page shows $250".into()) },
                FactDraft { statement: "Monitor A costs 250 USD".into(), status: Some(FactStatus::Confirmed), source: None, evidence: None },
            ],
            requirement_updates: vec![RequirementUpdate { id: req_id.clone(), satisfied: Some(true), removed: None, evidence: Some("Three candidates compared".into()) }],
            deliverable_updates: vec![DeliverableUpdate { id: del_id.clone(), completed: Some(true), evidence: Some("Shortlist written".into()) }],
            blocker: Some(BlockerReport { description: "Need login".into(), kind: Some(BlockerKind::Authentication), requires_user: true }),
            ..Default::default()
        };
        let summary = apply_decision_updates(&mut w, &decision);
        assert_eq!(summary.new_facts, 1);
        assert_eq!(summary.updated_facts, 1);
        assert_eq!(w.knowledge.facts.len(), 1);
        assert_eq!(summary.requirement_changes, 1);
        assert!(w.spec.requirement_mut(&req_id).unwrap().satisfied);
        assert!(w.knowledge.evidence.iter().any(|e| e.verified));
        assert!(w.spec.deliverables[0].completed);
        assert_eq!(summary.blocker_added.as_deref().map(|_| 1), Some(1));
        assert!(w.blockers[0].requires_user);
    }

    #[test]
    fn resolves_blockers_by_id_or_kind() {
        let mut w = world();
        let b = w.add_blocker("Network hiccup", BlockerKind::Network, false, None);
        let d = BrainDecision { resolve_blockers: vec![b.id.clone()], ..Default::default() };
        let s = apply_decision_updates(&mut w, &d);
        assert_eq!(s.resolved_blockers, vec![b.id.clone()]);
        assert!(w.open_blockers().is_empty());
    }

    #[test]
    fn duplicate_blockers_are_not_added() {
        let mut w = world();
        let d = BrainDecision {
            blocker: Some(BlockerReport { description: "Cloudflare check".into(), kind: Some(BlockerKind::Captcha), requires_user: true }),
            ..Default::default()
        };
        apply_decision_updates(&mut w, &d);
        apply_decision_updates(&mut w, &d);
        assert_eq!(w.open_blockers().len(), 1);
    }

    #[test]
    fn artifact_links_deliverable() {
        let mut w = world();
        let artifact = Artifact {
            id: "a1".into(),
            name: "report.pdf".into(),
            kind: "pdf".into(),
            path: "/ws/report.pdf".into(),
            bytes: 10,
            sha256: None,
            created_at: Utc::now(),
        };
        w.spec.deliverables.push(Deliverable {
            id: "d-pdf".into(),
            description: "PDF report".into(),
            kind: "pdf".into(),
            completed: false,
            artifact_id: None,
            evidence_ids: vec![],
        });
        link_artifact_to_deliverable(&mut w, &artifact);
        assert!(w.spec.deliverables.iter().find(|d| d.id == "d-pdf").unwrap().completed);
        assert!(w.artifacts.iter().any(|a| a.id == artifact.id));
    }
}

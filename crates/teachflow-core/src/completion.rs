//! Completion Engine — the agent is not allowed to finish just because the
//! brain says `finish`. Completion is verified against the original task
//! specification, collected evidence, produced artifacts and open blockers.

use crate::types::*;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompletionStatus {
    VerifiedComplete,
    /// Everything is marked done, but at least one requirement rests on the
    /// brain's word instead of something the engine observed.
    CompleteOnClaims,
    /// A plain answer; nothing was done that could be checked.
    Answered,
    PartiallyComplete,
    NeedsUserInput,
    Blocked,
    Failed,
    Unverified,
}

impl CompletionStatus {
    pub fn label(&self) -> &'static str {
        match self {
            CompletionStatus::VerifiedComplete => "verified complete",
            CompletionStatus::CompleteOnClaims => "complete, partly unconfirmed",
            CompletionStatus::Answered => "answered",
            CompletionStatus::PartiallyComplete => "partially complete",
            CompletionStatus::NeedsUserInput => "needs user input",
            CompletionStatus::Blocked => "blocked",
            CompletionStatus::Failed => "failed",
            CompletionStatus::Unverified => "unverified",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequirementStatus {
    pub id: String,
    pub description: String,
    pub explicit: bool,
    pub satisfied: bool,
    pub removed: bool,
    pub evidence_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionReport {
    pub status: CompletionStatus,
    pub summary: String,
    pub requirements: Vec<RequirementStatus>,
    pub unsatisfied_requirements: Vec<String>,
    pub missing_deliverables: Vec<String>,
    pub delivered_deliverables: Vec<String>,
    pub open_blockers: Vec<String>,
    pub human_blockers: Vec<String>,
    pub evidence_ids: Vec<String>,
    pub has_verified_evidence: bool,
    /// Stated requirements with no engine-verified evidence behind them.
    #[serde(default)]
    pub claimed_only: Vec<String>,
    pub can_finish: bool,
    pub limitations: Vec<String>,
    pub checked_at: DateTime<Utc>,
}

impl CompletionReport {
    /// The user only wanted an answer. Nothing was done, so there is nothing
    /// to check.
    pub fn answered() -> Self {
        Self {
            status: CompletionStatus::Answered,
            summary: "Answered.".to_string(),
            requirements: Vec::new(),
            unsatisfied_requirements: Vec::new(),
            missing_deliverables: Vec::new(),
            delivered_deliverables: Vec::new(),
            open_blockers: Vec::new(),
            human_blockers: Vec::new(),
            evidence_ids: Vec::new(),
            has_verified_evidence: false,
            claimed_only: Vec::new(),
            can_finish: true,
            limitations: Vec::new(),
            checked_at: Utc::now(),
        }
    }

    pub fn verified(&self) -> bool {
        self.status == CompletionStatus::VerifiedComplete
    }
}

fn is_response_deliverable(deliverable: &Deliverable) -> bool {
    let kind = deliverable.kind.to_lowercase();
    const TEXT_KINDS: &[&str] = &[
        "answer",
        "response",
        "summary",
        "recommendation",
        "recommendations",
        "report",
        "comparison",
        "shortlist",
        "analysis",
        "result",
        "findings",
    ];
    if TEXT_KINDS.contains(&kind.as_str()) {
        return true;
    }
    let description = deliverable.description.to_lowercase();
    [
        "answer",
        "summary",
        "recommend",
        "report",
        "comparison",
        "shortlist",
        "تقرير",
        "ملخص",
        "توصية",
        "مقارنة",
        "قائمة",
        "إجابة",
    ]
    .iter()
    .any(|needle| description.contains(needle))
}

fn is_code_artifact(artifact: &Artifact) -> bool {
    let kind = artifact.kind.to_lowercase();
    if matches!(
        kind.as_str(),
        "code" | "source" | "rust" | "python" | "javascript" | "typescript" | "rs" | "py" | "js" | "ts"
    ) {
        return true;
    }
    matches!(
        std::path::Path::new(&artifact.name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase())
            .as_deref(),
        Some("rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "go" | "java" | "c" | "cpp" | "sh")
    )
}

fn artifact_satisfies(world: &WorldState, deliverable: &Deliverable) -> bool {
    world.artifacts.iter().any(|artifact| {
        if deliverable.artifact_id.as_deref() == Some(artifact.id.as_str()) {
            return true;
        }
        let kind = deliverable.kind.to_lowercase();
        if kind.is_empty() {
            return false;
        }
        if artifact.kind.eq_ignore_ascii_case(&kind) {
            return true;
        }
        if kind == "code" && is_code_artifact(artifact) {
            return true;
        }
        if kind == "file" || kind == "document" {
            return true;
        }
        artifact.name.to_lowercase().contains(&kind)
    })
}

fn deliverable_satisfied(
    world: &WorldState,
    deliverable: &Deliverable,
    requested_finish: bool,
    finish_message: Option<&str>,
) -> bool {
    if deliverable.completed {
        return true;
    }
    if artifact_satisfies(world, deliverable) {
        return true;
    }
    if requested_finish && is_response_deliverable(deliverable) {
        let message = finish_message.unwrap_or("").trim();
        return message.chars().count() >= 8;
    }
    false
}

/// Evaluate completion against the original specification.
pub fn evaluate_completion(
    world: &WorldState,
    requested_finish: bool,
    finish_message: Option<&str>,
    verification: Option<&VerificationResult>,
) -> CompletionReport {
    let requirements: Vec<RequirementStatus> = world
        .spec
        .explicit_requirements
        .iter()
        .chain(world.spec.implicit_requirements.iter())
        .map(|r| RequirementStatus {
            id: r.id.clone(),
            description: r.description.clone(),
            explicit: r.explicit,
            satisfied: r.satisfied,
            removed: r.removed,
            evidence_count: r.evidence_ids.len(),
        })
        .collect();
    let active: Vec<&RequirementStatus> = requirements.iter().filter(|r| !r.removed).collect();
    let unsatisfied_requirements: Vec<String> = active
        .iter()
        .filter(|r| !r.satisfied)
        .map(|r| format!("{}: {}", r.id, r.description))
        .collect();

    let mut missing_deliverables = Vec::new();
    let mut delivered_deliverables = Vec::new();
    for deliverable in &world.spec.deliverables {
        if deliverable_satisfied(world, deliverable, requested_finish, finish_message) {
            delivered_deliverables.push(format!("{}: {}", deliverable.id, deliverable.description));
        } else {
            missing_deliverables.push(format!(
                "{}: {} ({})",
                deliverable.id,
                deliverable.description,
                if deliverable.kind.is_empty() {
                    "unspecified"
                } else {
                    &deliverable.kind
                }
            ));
        }
    }

    let open_blockers: Vec<String> = world
        .open_blockers()
        .iter()
        .map(|b| format!("[{}] {}", b.kind.label(), b.description))
        .collect();
    let human_blockers: Vec<String> = world
        .open_blockers()
        .iter()
        .filter(|b| b.requires_user || b.kind.requires_human())
        .map(|b| b.description.clone())
        .collect();

    let mut evidence_ids: Vec<String> = Vec::new();
    for requirement in world.spec.all_requirements() {
        for id in &requirement.evidence_ids {
            if !evidence_ids.contains(id) {
                evidence_ids.push(id.clone());
            }
        }
    }
    for deliverable in &world.spec.deliverables {
        for id in &deliverable.evidence_ids {
            if !evidence_ids.contains(id) {
                evidence_ids.push(id.clone());
            }
        }
    }
    for evidence in &world.knowledge.evidence {
        if evidence.verified && !evidence_ids.contains(&evidence.id) {
            evidence_ids.push(evidence.id.clone());
        }
    }
    let is_verified = |id: &String| {
        world
            .knowledge
            .evidence
            .iter()
            .any(|e| e.verified && e.id == *id)
    };
    let has_verified_evidence = verification.map(|v| v.reached).unwrap_or(false)
        || world.knowledge.evidence.iter().any(|e| e.verified);
    let claimed_only: Vec<String> = world
        .spec
        .explicit_requirements
        .iter()
        .filter(|r| !r.removed && r.satisfied && !r.evidence_ids.iter().any(is_verified))
        .map(|r| format!("{}: {}", r.id, r.description))
        .collect();

    let all_satisfied = !active.is_empty() && unsatisfied_requirements.is_empty();
    let deliverables_ok = missing_deliverables.is_empty();

    let mut limitations: Vec<String> = Vec::new();
    for statement in &unsatisfied_requirements {
        limitations.push(format!("Unresolved requirement: {statement}"));
    }
    for statement in &claimed_only {
        limitations.push(format!("Not confirmed by an observation: {statement}"));
    }
    for deliverable in &missing_deliverables {
        limitations.push(format!("Missing deliverable: {deliverable}"));
    }
    for blocker in &open_blockers {
        limitations.push(format!("Open blocker: {blocker}"));
    }
    for fact in &world.knowledge.facts {
        if matches!(
            fact.status,
            FactStatus::Unknown | FactStatus::Conflicting | FactStatus::Outdated
        ) {
            limitations.push(format!("{:?} information: {}", fact.status, fact.statement));
        }
    }

    let status = if !human_blockers.is_empty() {
        CompletionStatus::NeedsUserInput
    } else if !open_blockers.is_empty() {
        CompletionStatus::Blocked
    } else if all_satisfied && deliverables_ok {
        if !has_verified_evidence {
            CompletionStatus::Unverified
        } else if claimed_only.is_empty() {
            CompletionStatus::VerifiedComplete
        } else {
            CompletionStatus::CompleteOnClaims
        }
    } else if requested_finish
        && (!unsatisfied_requirements.is_empty() || !missing_deliverables.is_empty())
    {
        if active.iter().any(|r| r.satisfied) || !delivered_deliverables.is_empty() || has_verified_evidence {
            CompletionStatus::PartiallyComplete
        } else {
            CompletionStatus::Unverified
        }
    } else if !unsatisfied_requirements.is_empty() || !missing_deliverables.is_empty() {
        if active.iter().any(|r| r.satisfied) || !delivered_deliverables.is_empty() {
            CompletionStatus::PartiallyComplete
        } else {
            CompletionStatus::Unverified
        }
    } else {
        CompletionStatus::Unverified
    };

    let summary = match status {
        CompletionStatus::VerifiedComplete => format!(
            "Verified complete: {}/{} requirements satisfied, {} deliverable(s) produced, {} evidence record(s).",
            active.iter().filter(|r| r.satisfied).count(),
            active.len(),
            delivered_deliverables.len(),
            evidence_ids.len()
        ),
        CompletionStatus::CompleteOnClaims => format!(
            "Complete, but {} stated requirement(s) are not confirmed by anything Teachflow observed.",
            claimed_only.len()
        ),
        CompletionStatus::PartiallyComplete => format!(
            "Partially complete: {} requirement(s) unresolved and {} deliverable(s) missing.",
            unsatisfied_requirements.len(),
            missing_deliverables.len()
        ),
        CompletionStatus::NeedsUserInput => format!(
            "Needs user input: {} unresolved human handoff point(s).",
            human_blockers.len()
        ),
        CompletionStatus::Blocked => format!(
            "Blocked: {} open blocker(s) prevent verified completion.",
            open_blockers.len()
        ),
        CompletionStatus::Answered => "Answered.".to_string(),
        CompletionStatus::Failed => "Failed: the task could not be completed.".to_string(),
        CompletionStatus::Unverified => {
            if all_satisfied && deliverables_ok {
                "Unverified: requirements look satisfied but there is no supporting evidence.".to_string()
            } else {
                format!(
                    "Unverified: {} requirement(s) unresolved, {} deliverable(s) missing.",
                    unsatisfied_requirements.len(),
                    missing_deliverables.len()
                )
            }
        }
    };

    CompletionReport {
        can_finish: status == CompletionStatus::VerifiedComplete,
        status,
        summary,
        requirements,
        unsatisfied_requirements,
        missing_deliverables,
        delivered_deliverables,
        open_blockers,
        human_blockers,
        evidence_ids,
        has_verified_evidence,
        claimed_only,
        limitations,
        checked_at: Utc::now(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intent::baseline_spec;
    use crate::planner;

    fn world() -> WorldState {
        let spec = baseline_spec("Compare monitors under $300 and recommend one");
        let plan = GoalGraph::from_drafts("g", planner::build_adaptive_plan(&spec, &WorldState::new("t", "g", spec.clone(), GoalGraph::default(), PermissionState::default()), "init"));
        WorldState::new("t", "goal", spec, plan, PermissionState::default())
    }

    #[test]
    fn empty_progress_is_not_complete() {
        let w = world();
        let report = evaluate_completion(&w, true, Some("Done, here is my answer."), None);
        assert!(!report.can_finish);
        assert!(matches!(
            report.status,
            CompletionStatus::PartiallyComplete | CompletionStatus::Unverified
        ));
    }

    #[test]
    fn satisfied_requirements_and_deliverables_with_evidence_verify() {
        let mut w = world();
        let evidence = Evidence::new("Three monitors compared with current prices", "test", true);
        let evidence_id = evidence.id.clone();
        w.knowledge.evidence.push(evidence);
        let req_ids: Vec<String> = w
            .spec
            .explicit_requirements
            .iter()
            .chain(w.spec.implicit_requirements.iter())
            .map(|r| r.id.clone())
            .collect();
        for id in req_ids {
            let req = w.spec.requirement_mut(&id).unwrap();
            req.satisfied = true;
            req.evidence_ids.push(evidence_id.clone());
        }
        for deliverable in &mut w.spec.deliverables {
            deliverable.completed = true;
        }
        let report = evaluate_completion(&w, true, Some("Monitor A is the recommendation because..."), None);
        assert!(report.can_finish, "{:?} {}", report.status, report.summary);
        assert_eq!(report.status, CompletionStatus::VerifiedComplete);
    }

    #[test]
    fn missing_evidence_means_unverified() {
        let mut w = world();
        let ids: Vec<String> = w
            .spec
            .explicit_requirements
            .iter()
            .chain(w.spec.implicit_requirements.iter())
            .map(|r| r.id.clone())
            .collect();
        for id in ids {
            if let Some(req) = w.spec.requirement_mut(&id) {
                req.satisfied = true;
            }
        }
        for deliverable in &mut w.spec.deliverables {
            deliverable.completed = true;
        }
        let report = evaluate_completion(&w, true, Some("Here is the answer you asked for."), None);
        assert_eq!(report.status, CompletionStatus::Unverified);
        assert!(!report.can_finish);
    }

    #[test]
    fn unverified_claims_do_not_make_a_task_verified() {
        let mut w = world();
        let claim = Evidence::new("I compared them all", "brain", false);
        let claim_id = claim.id.clone();
        w.knowledge.evidence.push(claim);
        let ids: Vec<String> = w.spec.all_requirements().map(|r| r.id.clone()).collect();
        for id in ids {
            let req = w.spec.requirement_mut(&id).unwrap();
            req.satisfied = true;
            req.evidence_ids.push(claim_id.clone());
        }
        for deliverable in &mut w.spec.deliverables {
            deliverable.completed = true;
        }
        let report = evaluate_completion(&w, true, Some("Here is the answer you asked for."), None);
        assert_eq!(report.status, CompletionStatus::Unverified);

        // Something unrelated was observed: finished, but labelled honestly.
        w.knowledge
            .evidence
            .push(Evidence::new("The page changed", "verification:click", true));
        let report = evaluate_completion(&w, true, Some("Here is the answer you asked for."), None);
        assert_eq!(report.status, CompletionStatus::CompleteOnClaims);
        assert!(!report.can_finish);
        assert_eq!(report.claimed_only.len(), w.spec.explicit_requirements.len());
    }

    #[test]
    fn human_blocker_needs_user() {
        let mut w = world();
        w.add_blocker("Sign in to continue", BlockerKind::Authentication, true, None);
        let report = evaluate_completion(&w, true, Some("I found the prices but need your login."), None);
        assert_eq!(report.status, CompletionStatus::NeedsUserInput);
    }

    #[test]
    fn non_human_blocker_blocks() {
        let mut w = world();
        w.add_blocker("Network error on the pricing page", BlockerKind::Network, false, None);
        let report = evaluate_completion(&w, true, Some("Trying again shortly."), None);
        assert_eq!(report.status, CompletionStatus::Blocked);
    }
}

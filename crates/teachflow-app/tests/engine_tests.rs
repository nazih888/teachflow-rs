//! End-to-end engine tests using ScriptedBrain + MockComputer.

use std::sync::Arc;
use std::time::{Duration, Instant};
use teachflow_app::engine::{load_checkpoint, Engine, EngineOptions, EnginePhase, EngineSnapshot};
use teachflow_computer::{simple_observation, FileAdapter, MockComputer};
use teachflow_core::computer::AgentComputer;
use teachflow_core::intervention::{PendingApproval, UserPrompt};
use teachflow_core::provider::{
    decision, mock_analysis, BrainError, BrainHandoff, BrainHandoffKind, BrainProvider,
    BrainReadiness, ScriptedBrain,
};
use teachflow_core::types::*;

fn base_options(goal: &str) -> EngineOptions {
    EngineOptions {
        goal: goal.to_string(),
        approval_mode: ApprovalMode::Automatic,
        publication_budget: 1,
        max_actions: 50,
        max_cycles: 30,
        authorize_existing_tabs: true,
        ..Default::default()
    }
}

fn spawn_engine(
    workspace: &std::path::Path,
    options: EngineOptions,
    brain: Arc<dyn BrainProvider>,
    configure: impl FnOnce(&MockComputer),
) -> (Arc<Engine>, Arc<MockComputer>) {
    let files = FileAdapter::new(workspace).expect("file adapter");
    let mock = Arc::new(MockComputer::new(workspace).expect("mock computer"));
    configure(&mock);
    let computer: Arc<dyn AgentComputer> = mock.clone();
    let engine = Arc::new(Engine::new(options, brain, computer, files));
    let runner = engine.clone();
    tokio::spawn(async move {
        runner.run().await;
    });
    (engine, mock)
}

fn timeline_dump(snap: &EngineSnapshot) -> String {
    snap.timeline
        .iter()
        .map(|e| format!("#{} [{}] {} — {}", e.cycle, e.kind, e.title, e.detail))
        .collect::<Vec<_>>()
        .join("\n")
}

async fn wait_until(
    engine: &Arc<Engine>,
    what: &str,
    cond: impl Fn(&EngineSnapshot) -> bool,
) -> EngineSnapshot {
    let start = Instant::now();
    loop {
        let snap = engine.snapshot();
        if cond(&snap) {
            return snap;
        }
        if snap.phase.is_terminal() && start.elapsed() > Duration::from_millis(200) {
            panic!(
                "engine reached terminal phase {:?} while waiting for {what}.\nTimeline:\n{}",
                snap.phase,
                timeline_dump(&snap)
            );
        }
        if start.elapsed() > Duration::from_secs(10) {
            panic!(
                "timeout waiting for {what}; phase {:?}.\nTimeline:\n{}",
                snap.phase,
                timeline_dump(&snap)
            );
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

async fn wait_terminal(engine: &Arc<Engine>) -> EngineSnapshot {
    wait_until(engine, "terminal phase", |s| s.phase.is_terminal()).await
}

async fn wait_approval(engine: &Arc<Engine>) -> (EngineSnapshot, PendingApproval) {
    let snap = wait_until(engine, "pending approval", |s| {
        s.phase == EnginePhase::WaitingForApproval && s.pending_approval.is_some()
    })
    .await;
    let pending = snap.pending_approval.clone().unwrap();
    (snap, pending)
}

async fn wait_prompt(engine: &Arc<Engine>) -> (EngineSnapshot, UserPrompt) {
    let snap = wait_until(engine, "pending prompt", |s| {
        s.phase == EnginePhase::WaitingForUser && s.pending_prompt.is_some()
    })
    .await;
    let prompt = snap.pending_prompt.clone().unwrap();
    (snap, prompt)
}

fn finish_decision(analysis: &GoalAnalysis, message: &str) -> BrainDecision {
    let spec = &analysis.task_spec;
    let plan = GoalGraph::from_drafts(&spec.objective, analysis.initial_plan.clone());
    let complete: Vec<String> = plan.steps.iter().map(|s| s.id.clone()).collect();
    let evidence = format!("The observed page shows «{SEEN}».");
    BrainDecision {
        turn: "finish".into(),
        state_assessment: "All requirements were verified with evidence.".into(),
        plan_update: Some(PlanUpdate {
            complete,
            note: Some("All steps finished".into()),
            ..Default::default()
        }),
        facts: vec![FactDraft {
            statement: "Monitor A is the best value under $300.".into(),
            status: Some(FactStatus::Confirmed),
            source: Some("shop.example".into()),
            evidence: Some(evidence.clone()),
        }],
        requirement_updates: spec
            .all_requirements()
            .map(|r| RequirementUpdate {
                id: r.id.clone(),
                satisfied: Some(true),
                removed: None,
                evidence: Some(evidence.clone()),
            })
            .collect(),
        deliverable_updates: spec
            .deliverables
            .iter()
            .map(|d| DeliverableUpdate {
                id: d.id.clone(),
                completed: Some(true),
                evidence: Some(format!("Produced: {}", d.description)),
            })
            .collect(),
        action: Some(ComputerAction::Finish {
            message: message.to_string(),
        }),
        purpose: "Deliver the verified result".into(),
        confidence: 0.95,
        ..Default::default()
    }
}

fn element(
    id: &str,
    role: &str,
    tag: &str,
    label: &str,
    input_type: Option<&str>,
    secret: bool,
) -> UIElement {
    UIElement {
        id: id.into(),
        role: role.into(),
        label: label.into(),
        text: label.into(),
        value: None,
        placeholder: Some(label.into()),
        href: None,
        src: None,
        tag: tag.into(),
        input_type: input_type.map(str::to_string),
        bounds: Bounds {
            x: 20.0,
            y: 20.0,
            width: 160.0,
            height: 36.0,
        },
        visible: true,
        enabled: true,
        checked: None,
        selected: None,
        expanded: None,
        readonly: false,
        secret,
        identifier: None,
        region: Some("main-content".into()),
        context: None,
        sources: vec!["test".into()],
        confidence: 0.95,
        spatial: SpatialRelations::default(),
    }
}

fn kinds(snap: &EngineSnapshot) -> Vec<&str> {
    snap.timeline.iter().map(|e| e.kind.as_str()).collect()
}

const GOAL: &str = "Compare monitors under $300 and recommend the best one";

/// Shown in the title of every test page, so that evidence can quote it.
const SEEN: &str = "Monitor A $249";

fn page_title(name: &str) -> String {
    format!("{name}: {SEEN}")
}

/// A shop tab the agent may use from the start.
fn shop_tab(mock: &MockComputer) {
    mock.add_tab("tab-1", "https://shop.example/", &page_title("Shop"));
}

// ---------------------------------------------------------------------------
// 1. Happy path
// ---------------------------------------------------------------------------

#[tokio::test]
async fn happy_path_finishes_with_verified_completion() {
    let analysis = mock_analysis(GOAL);
    let brain = ScriptedBrain::new(
        Some(analysis.clone()),
        vec![finish_decision(&analysis, "Monitor A is the best value under $300.")],
    );
    let dir = tempfile::tempdir().unwrap();
    let (engine, _mock) = spawn_engine(dir.path(), base_options(GOAL), Arc::new(brain), shop_tab);
    let snap = wait_terminal(&engine).await;
    assert_eq!(
        snap.phase,
        EnginePhase::Completed,
        "timeline:\n{}",
        timeline_dump(&snap)
    );
    let completion = snap.completion.as_ref().expect("completion report");
    assert!(completion.can_finish);
    assert_eq!(completion.status, teachflow_core::completion::CompletionStatus::VerifiedComplete);
    assert!(snap.final_message.as_deref().unwrap().contains("Monitor A"));
    let ks = kinds(&snap);
    assert!(ks.contains(&"completion_check"));
    assert!(ks.contains(&"finished"));
    assert!(ks.contains(&"plan"));
    let checkpoint = dir.path().join(".teachflow").join("checkpoints").join("latest.json");
    assert!(checkpoint.exists(), "checkpoint should be written on completion");
    let loaded = load_checkpoint(&checkpoint).expect("checkpoint loads");
    assert_eq!(loaded.goal, GOAL);
    assert_eq!(loaded.world.cycle, snap.cycle);
}

// ---------------------------------------------------------------------------
// 2. Premature finish is rejected, then accepted after verification
// ---------------------------------------------------------------------------

#[tokio::test]
async fn premature_finish_is_rejected_then_completed() {
    let analysis = mock_analysis(GOAL);
    let premature = BrainDecision {
        action: Some(ComputerAction::Finish {
            message: "Done.".into(),
        }),
        purpose: "Finish early".into(),
        ..Default::default()
    };
    let brain = ScriptedBrain::new(
        Some(analysis.clone()),
        vec![
            premature,
            finish_decision(&analysis, "Monitor A is the best value under $300."),
        ],
    );
    let dir = tempfile::tempdir().unwrap();
    let (engine, _mock) = spawn_engine(dir.path(), base_options(GOAL), Arc::new(brain), shop_tab);
    let snap = wait_terminal(&engine).await;
    assert_eq!(snap.phase, EnginePhase::Completed, "timeline:\n{}", timeline_dump(&snap));
    let ks = kinds(&snap);
    assert!(ks.contains(&"completion_rejected"), "timeline:\n{}", timeline_dump(&snap));
    assert!(ks.contains(&"completion_check"));
    let rejected = snap
        .timeline
        .iter()
        .find(|e| e.kind == "completion_rejected")
        .unwrap();
    assert!(rejected.title.contains("Finish rejected"));
    assert!(
        rejected.detail.contains("Unsatisfied requirements"),
        "detail: {}",
        rejected.detail
    );
    assert!(
        snap.world
            .as_ref()
            .unwrap()
            .feedback
            .iter()
            .any(|f| f.contains("Finish rejected")),
        "completion feedback should be recorded in the world state"
    );
    assert_eq!(snap.cycle, 2, "second decision turn should complete the task");
}

// ---------------------------------------------------------------------------
// 3. Review-mode approval granted
// ---------------------------------------------------------------------------

#[tokio::test]
async fn review_mode_waits_for_approval_and_runs_when_granted() {
    let analysis = mock_analysis(GOAL);
    let click = decision(
        ComputerAction::Click {
            tab_id: "tab-1".into(),
            ref_id: "e2".into(),
        },
        "Click the search button",
    );
    let brain = ScriptedBrain::new(
        Some(analysis.clone()),
        vec![
            click,
            finish_decision(&analysis, "Monitor A is the best value under $300."),
        ],
    );
    let mut options = base_options(GOAL);
    options.approval_mode = ApprovalMode::Review;
    let dir = tempfile::tempdir().unwrap();
    let (engine, _mock) = spawn_engine(dir.path(), options, Arc::new(brain), shop_tab);

    let (snap, pending) = wait_approval(&engine).await;
    assert!(
        matches!(pending.action, ComputerAction::Click { .. }),
        "unexpected pending action: {:?}",
        pending.action
    );
    assert!(pending.reason.contains("review mode"), "reason: {}", pending.reason);
    let nonce = snap.turn_nonce.clone().expect("approval turn nonce");

    // A stale nonce must be rejected before the real approval is accepted.
    let stale = engine.resolve_approval(&pending.id, true, "stale", Some("n-wrong"));
    assert!(stale.is_err(), "stale nonce must be rejected");
    engine
        .resolve_approval(&pending.id, true, "go ahead", Some(&nonce))
        .expect("approval accepted");

    let snap = wait_terminal(&engine).await;
    assert_eq!(snap.phase, EnginePhase::Completed, "timeline:\n{}", timeline_dump(&snap));
    let ks = kinds(&snap);
    assert!(ks.contains(&"approval_requested"));
    assert!(ks.contains(&"approval_granted"));
    assert!(ks.contains(&"action"));
    let world = snap.world.as_ref().unwrap();
    assert_eq!(world.permissions.total_actions, 1);
    let granted = snap.timeline.iter().find(|e| e.kind == "approval_granted").unwrap();
    assert!(granted.detail.contains("go ahead"));
}

// ---------------------------------------------------------------------------
// 4. Denied approval blocks the action
// ---------------------------------------------------------------------------

#[tokio::test]
async fn denied_approval_blocks_the_action() {
    let analysis = mock_analysis(GOAL);
    let click = decision(
        ComputerAction::Click {
            tab_id: "tab-1".into(),
            ref_id: "e2".into(),
        },
        "Click the search button",
    );
    // The brain retries after the denial, so the engine waits at a second
    // approval request; we stop it there and verify nothing was executed.
    let brain = ScriptedBrain::new(Some(analysis.clone()), vec![click.clone(), click]);
    let mut options = base_options(GOAL);
    options.approval_mode = ApprovalMode::Review;
    let dir = tempfile::tempdir().unwrap();
    let (engine, _mock) = spawn_engine(dir.path(), options, Arc::new(brain), shop_tab);

    let (snap, pending) = wait_approval(&engine).await;
    engine
        .resolve_approval(
            &pending.id,
            false,
            "not now",
            snap.turn_nonce.as_deref(),
        )
        .expect("denial accepted");

    let snap = wait_until(&engine, "second approval request", |s| {
        s.phase == EnginePhase::WaitingForApproval
            && s.timeline
                .iter()
                .filter(|e| e.kind == "approval_requested")
                .count()
                >= 2
    })
    .await;
    let denied = snap.timeline.iter().find(|e| e.kind == "approval_denied").unwrap();
    assert!(denied.detail.contains("not now"));
    assert!(
        !snap.timeline.iter().any(|e| e.kind == "approval_granted"),
        "no approval was granted"
    );
    let world = snap.world.as_ref().unwrap();
    assert_eq!(world.permissions.total_actions, 0, "denied action must not execute");
    assert!(!snap.timeline.iter().any(|e| e.kind == "action"));

    engine.request_stop();
    let snap = wait_terminal(&engine).await;
    assert_eq!(snap.phase, EnginePhase::Stopped, "timeline:\n{}", timeline_dump(&snap));
    let world = snap.world.as_ref().unwrap();
    assert_eq!(world.permissions.total_actions, 0);
}

// ---------------------------------------------------------------------------
// 5. Human handoff: the sign-in card asks; AskUser auto-continues in Automatic
// ---------------------------------------------------------------------------

#[tokio::test]
async fn blocker_opens_sign_in_card_and_ask_user_auto_continues() {
    let analysis = mock_analysis(GOAL);
    let blocker_decision = BrainDecision {
        state_assessment: "The shop requires signing in.".into(),
        blocker: Some(BlockerReport {
            description: "Sign in to shop.example to view prices".into(),
            kind: Some(BlockerKind::Authentication),
            requires_user: true,
        }),
        note: Some("Waiting for the user to sign in".into()),
        ..Default::default()
    };
    let ask_decision = BrainDecision {
        action: Some(ComputerAction::AskUser {
            message: "Which monitor matters more: price or panel size?".into(),
            reason: AskReason::UserChoice,
        }),
        purpose: "Ask the user for a preference".into(),
        ..Default::default()
    };
    let brain = ScriptedBrain::new(
        Some(analysis.clone()),
        vec![
            blocker_decision,
            ask_decision,
            finish_decision(&analysis, "Monitor A is the best value under $300."),
        ],
    );
    let dir = tempfile::tempdir().unwrap();
    let (engine, _mock) = spawn_engine(dir.path(), base_options(GOAL), Arc::new(brain), shop_tab);

    // Handoff 1: the authentication blocker opens the sign-in card.
    let (snap, prompt) = wait_prompt(&engine).await;
    assert_eq!(prompt.reason, "sign_in", "message: {}", prompt.message);
    assert!(prompt.message.contains("Sign in"));
    engine
        .answer_prompt(&prompt.id, "skip", snap.turn_nonce.as_deref())
        .expect("handoff answer accepted");

    // Handoff 2: in Automatic mode the brain's question is answered by
    // continuing — no waiting card, and no user words to thread through.
    let snap = wait_terminal(&engine).await;
    assert_eq!(snap.phase, EnginePhase::Completed, "timeline:\n{}", timeline_dump(&snap));
    let ks = kinds(&snap);
    assert!(ks.contains(&"sign_in_requested"), "timeline:\n{}", timeline_dump(&snap));
    assert!(ks.contains(&"sign_in_failed"));
    assert!(ks.contains(&"ask_user"));
    assert!(ks.contains(&"auto_continue"), "timeline:\n{}", timeline_dump(&snap));
    let world = snap.world.as_ref().unwrap();
    assert!(world.open_blockers().is_empty(), "blocker should be resolved");
    assert!(!world
        .spec
        .preferences
        .iter()
        .any(|p| p.contains("Price matters most")));
    assert!(!world
        .feedback
        .iter()
        .any(|f| f.contains("Price matters most")));
}

// ---------------------------------------------------------------------------
// 6. Loop recovery -> AskUser escalation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn repeated_failing_action_escalates_and_continues_in_automatic() {
    let analysis = mock_analysis(GOAL);
    let mut failing_click = decision(
        ComputerAction::Click {
            tab_id: "tab-1".into(),
            ref_id: "e2".into(),
        },
        "Click the search button",
    );
    failing_click.expected_outcome = Some(ExpectedOutcome {
        kind: OutcomeKind::UrlContains,
        description: "The URL contains never-here".into(),
        target: Some("never-here".into()),
        evidence_keywords: vec![],
    });
    let mut decisions = vec![failing_click; 6];
    decisions.push(finish_decision(
        &analysis,
        "Monitor A is the best value under $300.",
    ));
    let brain = ScriptedBrain::new(Some(analysis.clone()), decisions);
    let dir = tempfile::tempdir().unwrap();
    let (engine, _mock) = spawn_engine(dir.path(), base_options(GOAL), Arc::new(brain), shop_tab);

    // Automatic mode: the escalation question is answered by continuing,
    // so the run finishes the script without ever waiting for the user.
    let snap = wait_terminal(&engine).await;
    assert_eq!(snap.phase, EnginePhase::Completed, "timeline:\n{}", timeline_dump(&snap));
    let ks = kinds(&snap);
    assert!(ks.contains(&"recovery"), "timeline:\n{}", timeline_dump(&snap));
    assert!(ks.contains(&"recovery_ask_user"), "timeline:\n{}", timeline_dump(&snap));
    assert!(ks.contains(&"auto_continue"), "timeline:\n{}", timeline_dump(&snap));
    let failed_verifications = snap
        .timeline
        .iter()
        .filter(|e| e.kind == "verification" && e.data["reached"] == false)
        .count();
    assert!(failed_verifications >= 3, "expected repeated failed verifications");
    let actions = snap.timeline.iter().filter(|e| e.kind == "action").count();
    assert_eq!(actions, 6, "six clicks, then the scripted finish");
    assert!(!snap
        .world
        .as_ref()
        .unwrap()
        .spec
        .preferences
        .iter()
        .any(|p| p.contains("Stop clicking")));
}

// ---------------------------------------------------------------------------
// 7. Checkpoint save + resume
// ---------------------------------------------------------------------------

#[tokio::test]
async fn checkpoint_is_saved_and_resumed_to_completion() {
    let analysis = mock_analysis(GOAL);
    let dir = tempfile::tempdir().unwrap();

    // First run: one click, then the brain runs out of decisions -> Failed,
    // and the engine writes a checkpoint of the world state.
    let click = decision(
        ComputerAction::Click {
            tab_id: "tab-1".into(),
            ref_id: "e2".into(),
        },
        "Click the search button",
    );
    let brain1 = ScriptedBrain::new(Some(analysis.clone()), vec![click]);
    let (engine1, _mock1) = spawn_engine(dir.path(), base_options(GOAL), Arc::new(brain1), shop_tab);
    let snap1 = wait_terminal(&engine1).await;
    assert_eq!(snap1.phase, EnginePhase::Failed, "timeline:\n{}", timeline_dump(&snap1));
    assert!(snap1.error.as_deref().unwrap_or("").contains("ran out of steps"));
    let checkpoint_path = dir.path().join(".teachflow").join("checkpoints").join("latest.json");
    assert!(checkpoint_path.exists());
    let loaded = load_checkpoint(&checkpoint_path).expect("checkpoint parses");
    assert_eq!(loaded.world.permissions.total_actions, 1);
    let cycle_before = loaded.world.cycle;
    let task_id = loaded.task_id.clone();

    // Second run: resume from the checkpoint in the same workspace with a new mock.
    let brain2 = ScriptedBrain::new(
        Some(analysis.clone()),
        vec![finish_decision(&analysis, "Monitor A is the best value under $300.")],
    );
    let mut options2 = base_options(GOAL);
    options2.goal = String::new(); // goal comes from the checkpoint
    options2.resume_from = Some(checkpoint_path.clone());
    let (engine2, _mock2) = spawn_engine(dir.path(), options2, Arc::new(brain2), shop_tab);
    let snap2 = wait_terminal(&engine2).await;
    assert_eq!(snap2.phase, EnginePhase::Completed, "timeline:\n{}", timeline_dump(&snap2));
    assert_eq!(snap2.task_id, task_id, "resume keeps the task id");
    assert_eq!(snap2.goal, GOAL);
    let ks = kinds(&snap2);
    assert!(ks.contains(&"resumed"), "timeline:\n{}", timeline_dump(&snap2));
    let world2 = snap2.world.as_ref().unwrap();
    assert_eq!(world2.permissions.total_actions, 1, "action count survives resume");
    assert!(snap2.cycle > cycle_before, "resume continues from the saved cycle");
    assert_eq!(world2.knowledge.facts.len(), 1, "saved facts are kept and new ones added");
}

// ---------------------------------------------------------------------------
// 8. Secret fields and the brain tab are always denied
// ---------------------------------------------------------------------------

#[tokio::test]
async fn secret_field_and_brain_tab_are_denied_by_policy() {
    let analysis = mock_analysis(GOAL);
    let type_password = BrainDecision {
        action: Some(ComputerAction::TypeText {
            tab_id: "tab-1".into(),
            ref_id: "e1".into(),
            text: "hunter2".into(),
        }),
        purpose: "Type the password".into(),
        expected_outcome: Some(ExpectedOutcome {
            kind: OutcomeKind::StateChanged,
            description: "The password field is filled".into(),
            target: Some("e1".into()),
            evidence_keywords: vec![],
        }),
        ..Default::default()
    };
    let touch_brain_tab = BrainDecision {
        action: Some(ComputerAction::TypeText {
            tab_id: "brain-tab".into(),
            ref_id: "e1".into(),
            text: "hello".into(),
        }),
        purpose: "Type in the chat tab".into(),
        ..Default::default()
    };
    let brain = ScriptedBrain::new(
        Some(analysis.clone()),
        vec![
            type_password,
            touch_brain_tab,
            finish_decision(&analysis, "Monitor A is the best value under $300."),
        ],
    );
    let mut options = base_options(GOAL);
    options.brain_tab_id = Some("brain-tab".into());
    options.brain_url_markers = vec!["chatgpt.com".into()];
    let dir = tempfile::tempdir().unwrap();
    let (engine, _mock) = spawn_engine(dir.path(), options, Arc::new(brain), |mock| {
        mock.add_tab("brain-tab", "https://chatgpt.com/c/123", "ChatGPT");
        mock.add_tab("tab-1", "https://shop.example/login", &page_title("Sign in"));
        let obs = simple_observation(
            "tab-1",
            "https://shop.example/login",
            &page_title("Sign in"),
            vec![
                element("e1", "textbox", "input", "Password", Some("password"), true),
                element("e2", "button", "button", "Sign in", None, false),
            ],
        );
        mock.set_observation(obs);
    });

    let snap = wait_terminal(&engine).await;
    assert_eq!(snap.phase, EnginePhase::Completed, "timeline:\n{}", timeline_dump(&snap));
    let denials: Vec<&str> = snap
        .timeline
        .iter()
        .filter(|e| e.kind == "policy_denied")
        .map(|e| e.detail.as_str())
        .collect();
    assert_eq!(denials.len(), 2, "both actions must be denied:\n{}", timeline_dump(&snap));
    assert!(
        denials[0].contains("login form") && denials[0].contains("sign_in"),
        "login field denial missing: {}",
        denials[0]
    );
    assert!(
        denials[1].contains("brain") && denials[1].contains("off-limits"),
        "brain tab denial missing: {}",
        denials[1]
    );
    assert!(!snap.timeline.iter().any(|e| e.kind == "action"));
    let world = snap.world.as_ref().unwrap();
    assert_eq!(world.permissions.total_actions, 0);
    let brain_tab = world.permissions.tab("brain-tab").unwrap();
    assert!(brain_tab.is_brain_tab && !brain_tab.authorized);
    // The chat tab must never become the active tab.
    assert_eq!(world.environment.active_tab_id.as_deref(), Some("tab-1"));
}

// ---------------------------------------------------------------------------
// 9. Publication approval + publication budget exhaustion
// ---------------------------------------------------------------------------

#[tokio::test]
async fn publication_requires_approval_and_budget_is_enforced() {
    let analysis = mock_analysis(GOAL);
    let publish_once = decision(
        ComputerAction::Click {
            tab_id: "tab-1".into(),
            ref_id: "e1".into(),
        },
        "Publish the announcement",
    );
    let publish_twice = decision(
        ComputerAction::Click {
            tab_id: "tab-1".into(),
            ref_id: "e1".into(),
        },
        "Publish the announcement again",
    );
    let brain = ScriptedBrain::new(
        Some(analysis.clone()),
        vec![
            publish_once,
            publish_twice,
            finish_decision(&analysis, "Published once; the second publication was blocked."),
        ],
    );
    let mut options = base_options(GOAL);
    options.approval_mode = ApprovalMode::Automatic;
    options.publication_budget = 1;
    let dir = tempfile::tempdir().unwrap();
    let (engine, _mock) = spawn_engine(dir.path(), options, Arc::new(brain), |mock| {
        mock.add_tab("tab-1", "https://social.example/compose", &page_title("Compose"));
        let obs = simple_observation(
            "tab-1",
            "https://social.example/compose",
            &page_title("Compose"),
            vec![
                element("e1", "button", "button", "Publish", None, false),
                element("e2", "textbox", "textarea", "Post text", None, false),
            ],
        );
        mock.set_observation(obs);
    });

    // Even in automatic mode a publication-like action requires explicit approval.
    let (snap, pending) = wait_approval(&engine).await;
    assert!(
        pending.reason.contains("publication-like action"),
        "unexpected reason: {}",
        pending.reason
    );
    assert!(
        pending.reason.contains("publication budget remaining: 1"),
        "unexpected reason: {}",
        pending.reason
    );
    engine
        .resolve_approval(&pending.id, true, "", snap.turn_nonce.as_deref())
        .expect("publication approved");

    // Second publication attempt must be denied by the exhausted budget.
    let snap = wait_until(&engine, "publication budget denial", |s| {
        s.timeline
            .iter()
            .any(|e| e.kind == "policy_denied" && e.detail.contains("publication budget is exhausted"))
    })
    .await;
    let denied = snap
        .timeline
        .iter()
        .find(|e| e.kind == "policy_denied")
        .unwrap();
    assert!(
        denied.detail.contains("1/1"),
        "budget detail should mention 1/1: {}",
        denied.detail
    );
    assert_eq!(
        snap.timeline.iter().filter(|e| e.kind == "action").count(),
        1,
        "only the approved publication may execute"
    );

    let snap = wait_terminal(&engine).await;
    assert_eq!(snap.phase, EnginePhase::Completed, "timeline:\n{}", timeline_dump(&snap));
    let world = snap.world.as_ref().unwrap();
    assert_eq!(world.permissions.publications_used, 1);
    assert_eq!(world.permissions.total_actions, 1);
}

// ---------------------------------------------------------------------------
// 10. Evidence: what the brain says is not proof
// ---------------------------------------------------------------------------

/// The same finish, but every piece of evidence is just an assertion.
fn finish_on_words_alone(analysis: &GoalAnalysis) -> BrainDecision {
    let mut decision = finish_decision(analysis, "Monitor A is the best value under $300.");
    let claim = Some("I checked everything carefully and it is all correct.".to_string());
    for fact in &mut decision.facts {
        fact.evidence = claim.clone();
    }
    for update in &mut decision.requirement_updates {
        update.evidence = claim.clone();
    }
    for update in &mut decision.deliverable_updates {
        update.evidence = claim.clone();
    }
    decision
}

#[tokio::test]
async fn claims_without_any_observation_never_finish_a_task() {
    let analysis = mock_analysis(GOAL);
    let claim = finish_on_words_alone(&analysis);
    let brain = ScriptedBrain::new(Some(analysis), vec![claim.clone(), claim]);
    let dir = tempfile::tempdir().unwrap();
    let (engine, _mock) = spawn_engine(dir.path(), base_options(GOAL), Arc::new(brain), |_| {});
    let snap = wait_terminal(&engine).await;
    assert_eq!(snap.phase, EnginePhase::Failed, "timeline:\n{}", timeline_dump(&snap));
    assert!(kinds(&snap).contains(&"completion_rejected"));
}

#[tokio::test]
async fn unconfirmed_claims_are_challenged_once_and_then_labelled() {
    let analysis = mock_analysis(GOAL);
    let click = decision(
        ComputerAction::Click {
            tab_id: "tab-1".into(),
            ref_id: "e2".into(),
        },
        "Click the search button",
    );
    let claim = finish_on_words_alone(&analysis);
    let brain = ScriptedBrain::new(Some(analysis), vec![click, claim.clone(), claim]);
    let dir = tempfile::tempdir().unwrap();
    let (engine, _mock) = spawn_engine(dir.path(), base_options(GOAL), Arc::new(brain), shop_tab);
    let snap = wait_terminal(&engine).await;
    assert_eq!(snap.phase, EnginePhase::Completed, "timeline:\n{}", timeline_dump(&snap));
    let rejected: Vec<_> = snap
        .timeline
        .iter()
        .filter(|e| e.kind == "completion_rejected")
        .collect();
    assert_eq!(rejected.len(), 1);
    assert!(rejected[0].detail.contains("guillemets"), "{}", rejected[0].detail);
    let report = snap.completion.as_ref().unwrap();
    assert_eq!(
        report.status,
        teachflow_core::completion::CompletionStatus::CompleteOnClaims
    );
    assert!(!report.claimed_only.is_empty());
}

// ---------------------------------------------------------------------------
// 11. The brain asks for the user before it can work
// ---------------------------------------------------------------------------

/// A brain that is not signed in until the test says so.
struct SignInBrain {
    inner: ScriptedBrain,
    signed_in: std::sync::atomic::AtomicBool,
    accepted: std::sync::atomic::AtomicBool,
    optional: bool,
}

impl SignInBrain {
    fn new(optional: bool) -> Arc<Self> {
        let analysis = mock_analysis(GOAL);
        let finish = finish_decision(&analysis, "Monitor A is the best value under $300.");
        Arc::new(Self {
            inner: ScriptedBrain::new(Some(analysis), vec![finish]),
            signed_in: false.into(),
            accepted: false.into(),
            optional,
        })
    }
}

#[async_trait::async_trait]
impl BrainProvider for SignInBrain {
    fn name(&self) -> &str {
        "sign-in-test"
    }
    async fn analyze(
        &self,
        raw_goal: &str,
        baseline: &TaskSpec,
        prompt: &str,
    ) -> Result<GoalAnalysis, BrainError> {
        self.inner.analyze(raw_goal, baseline, prompt).await
    }
    async fn decide(&self, prompt: &str, world: &WorldState) -> Result<BrainDecision, BrainError> {
        self.inner.decide(prompt, world).await
    }
    async fn readiness(&self) -> Result<BrainReadiness, BrainError> {
        use std::sync::atomic::Ordering::SeqCst;
        if self.signed_in.load(SeqCst) || self.accepted.load(SeqCst) {
            return Ok(BrainReadiness::Ready);
        }
        Ok(BrainReadiness::NeedsUser(BrainHandoff {
            kind: BrainHandoffKind::SignIn,
            message: "Sign in to the chat".into(),
            optional: self.optional,
        }))
    }
    fn accept_as_is(&self) {
        self.accepted.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

#[tokio::test]
async fn the_task_continues_by_itself_after_the_sign_in() {
    let brain = SignInBrain::new(false);
    let dir = tempfile::tempdir().unwrap();
    let (engine, _mock) = spawn_engine(dir.path(), base_options(GOAL), brain.clone(), shop_tab);
    let (snap, prompt) = wait_prompt(&engine).await;
    assert_eq!(prompt.reason, "brain:sign_in");
    assert!(snap.world.is_none(), "nothing may start before the brain is ready");

    // Saying "done" without being signed in only brings the question back.
    engine.answer_prompt(&prompt.id, "", snap.turn_nonce.as_deref()).unwrap();
    let snap = wait_until(&engine, "the question again", |s| {
        s.pending_prompt.as_ref().map(|p| p.id != prompt.id).unwrap_or(false)
    })
    .await;
    assert_eq!(snap.phase, EnginePhase::WaitingForUser);

    brain.signed_in.store(true, std::sync::atomic::Ordering::SeqCst);
    let snap = wait_terminal(&engine).await;
    assert_eq!(snap.phase, EnginePhase::Completed, "timeline:\n{}", timeline_dump(&snap));
    assert!(kinds(&snap).contains(&"brain_ready"));
}

#[tokio::test]
async fn an_optional_sign_in_continues_by_itself_in_automatic() {
    // Automatic mode never asks about an optional sign-in: the task
    // continues as a guest right away, with no waiting card.
    let brain = SignInBrain::new(true);
    let dir = tempfile::tempdir().unwrap();
    let (engine, _mock) = spawn_engine(dir.path(), base_options(GOAL), brain, shop_tab);
    let snap = wait_terminal(&engine).await;
    assert_eq!(snap.phase, EnginePhase::Completed, "timeline:\n{}", timeline_dump(&snap));
    assert!(snap.pending_prompt.is_none());
    let ready = snap
        .timeline
        .iter()
        .find(|e| e.kind == "brain_ready")
        .expect("brain_ready event");
    assert!(
        ready.detail.contains("without signing in"),
        "timeline:\n{}",
        timeline_dump(&snap)
    );

    let dir = tempfile::tempdir().unwrap();
    let (engine, _mock) = spawn_engine(dir.path(), base_options(GOAL), SignInBrain::new(false), shop_tab);
    wait_prompt(&engine).await;
    engine.request_stop();
    let snap = wait_terminal(&engine).await;
    assert_eq!(snap.phase, EnginePhase::Stopped);
    assert!(snap.pending_prompt.is_none());
}

// ---------------------------------------------------------------------------
// 12. Checkpoints, nonces and tool output
// ---------------------------------------------------------------------------

#[tokio::test]
async fn progress_is_saved_while_the_task_is_still_running() {
    let analysis = mock_analysis(GOAL);
    let click = decision(
        ComputerAction::Click {
            tab_id: "tab-1".into(),
            ref_id: "e2".into(),
        },
        "Click the search button",
    );
    let command = decision(
        ComputerAction::TerminalExec {
            command: "echo hello".into(),
            timeout_ms: None,
            allow_outside_workspace: None,
            background: None,
        },
        "Say hello",
    );
    let brain = ScriptedBrain::new(Some(analysis), vec![click, command]);
    let dir = tempfile::tempdir().unwrap();
    let (engine, _mock) = spawn_engine(dir.path(), base_options(GOAL), Arc::new(brain), shop_tab);
    // Terminal commands wait for the user even in automatic mode.
    let (snap, pending) = wait_approval(&engine).await;
    assert!(matches!(pending.action, ComputerAction::TerminalExec { .. }));
    let saved = load_checkpoint(&dir.path().join(".teachflow/checkpoints/latest.json")).unwrap();
    assert_eq!(saved.world.permissions.total_actions, 1, "the click before this is on disk");

    // An answer has to prove that it belongs to the request on screen.
    assert!(engine.resolve_approval(&pending.id, true, "", None).is_err());
    engine
        .resolve_approval(&pending.id, false, "", snap.turn_nonce.as_deref())
        .unwrap();
    wait_terminal(&engine).await;
}

/// Records every prompt it gets.
struct RecordingBrain {
    inner: ScriptedBrain,
    prompts: std::sync::Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl BrainProvider for RecordingBrain {
    fn name(&self) -> &str {
        "recording"
    }
    async fn analyze(
        &self,
        raw_goal: &str,
        baseline: &TaskSpec,
        prompt: &str,
    ) -> Result<GoalAnalysis, BrainError> {
        self.inner.analyze(raw_goal, baseline, prompt).await
    }
    async fn decide(&self, prompt: &str, world: &WorldState) -> Result<BrainDecision, BrainError> {
        self.prompts.lock().unwrap().push(prompt.to_string());
        self.inner.decide(prompt, world).await
    }
}

#[tokio::test]
async fn files_and_failed_commands_reach_the_brain_unabridged() {
    let analysis = mock_analysis(GOAL);
    let dir = tempfile::tempdir().unwrap();
    let notes: String = (0..200).map(|i| format!("row {i}: value\n")).collect();
    std::fs::write(dir.path().join("notes.txt"), &notes).unwrap();
    let read = decision(ComputerAction::ReadFile { path: "notes.txt".into() }, "Read the notes");
    let failing = decision(
        ComputerAction::TerminalExec {
            command: "echo step one; echo 'the real reason' >&2; exit 1".into(),
            timeout_ms: None,
            allow_outside_workspace: None,
            background: None,
        },
        "Build",
    );
    let brain = Arc::new(RecordingBrain {
        inner: ScriptedBrain::new(Some(analysis), vec![read, failing]),
        prompts: Default::default(),
    });
    let mut options = base_options(GOAL);
    options.auto_approve_terminal = true;
    let (engine, _mock) = spawn_engine(dir.path(), options, brain.clone(), shop_tab);
    wait_terminal(&engine).await;
    let prompts = brain.prompts.lock().unwrap();
    assert_eq!(prompts.len(), 3, "read, build, and the turn after them");
    assert!(prompts[1].contains(notes.trim_end()), "the file arrived cut or flattened");
    assert!(prompts[2].contains("stderr:\nthe real reason"), "the error output is missing");
}

#[tokio::test]
async fn a_greeting_gets_an_answer_and_no_task() {
    let dir = tempfile::tempdir().unwrap();
    let analysis = GoalAnalysis {
        reply: Some("Hello! What shall we build?".into()),
        ..GoalAnalysis::default()
    };
    let brain = Arc::new(ScriptedBrain::new(Some(analysis), vec![]));
    let (engine, _mock) = spawn_engine(dir.path(), base_options("hello"), brain, |_| {});
    let snap = wait_terminal(&engine).await;
    assert_eq!(snap.phase, EnginePhase::Completed, "{:?}", snap.error);
    assert_eq!(snap.final_message.as_deref(), Some("Hello! What shall we build?"));
    assert_eq!(snap.completion.unwrap().status, teachflow_core::completion::CompletionStatus::Answered);
    assert!(snap.world.is_none());
}

#[tokio::test]
async fn steps_show_what_they_did() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.rs"), "let a = 1;\nlet b = 2;\n").unwrap();
    let goal = "Change b to 3";
    let brain = Arc::new(ScriptedBrain::new(
        Some(mock_analysis(goal)),
        vec![
            decision(ComputerAction::SearchFiles { query: "let b".into(), path: None }, "Find it"),
            decision(
                ComputerAction::EditFile {
                    path: "a.rs".into(),
                    old_text: "let b = 2;".into(),
                    new_text: "let b = 3;".into(),
                },
                "Change it",
            ),
            decision(
                ComputerAction::TerminalExec {
                    command: "cat a.rs; exit 3".into(),
                    timeout_ms: None,
                    allow_outside_workspace: None,
                    background: None,
                },
                "Look at it",
            ),
        ],
    ));
    let mut options = base_options(goal);
    options.auto_approve_terminal = true;
    let (engine, _mock) = spawn_engine(dir.path(), options, brain, |_| {});
    let snap = wait_terminal(&engine).await;
    let done: Vec<&serde_json::Value> = snap
        .timeline
        .iter()
        .filter(|e| e.kind == "action" || e.kind == "action_failed")
        .map(|e| &e.data)
        .collect();
    assert_eq!(done.len(), 3, "{}", timeline_dump(&snap));
    assert!(done[0]["result"]["output"].as_str().unwrap().contains("a.rs:2: let b = 2;"));
    assert_eq!(done[1]["input"]["path"], "a.rs");
    assert!(done[1]["input"].get("new_text").is_none());
    assert_eq!(done[1]["result"]["diff"]["added"], 1);
    assert_eq!(done[2]["tool"], "terminal_exec");
    assert_eq!(done[2]["result"]["exit_code"], 3);
    assert_eq!(done[2]["result"]["output"], "let a = 1;\nlet b = 3;");
}

#[tokio::test]
async fn stop_does_not_wait_for_a_long_command() {
    let dir = tempfile::tempdir().unwrap();
    let goal = "Wait for a long time";
    let command = ComputerAction::TerminalExec {
        command: "sleep 30".into(),
        timeout_ms: None,
        allow_outside_workspace: None,
        background: None,
    };
    let brain = Arc::new(ScriptedBrain::new(
        Some(mock_analysis(goal)),
        vec![decision(command, "Wait")],
    ));
    let mut options = base_options(goal);
    options.auto_approve_terminal = true;
    let (engine, _mock) = spawn_engine(dir.path(), options, brain, |_| {});
    wait_until(&engine, "the decision", |s| s.timeline.iter().any(|e| e.kind == "decision")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let asked = Instant::now();
    engine.request_stop();
    assert_eq!(wait_terminal(&engine).await.phase, EnginePhase::Stopped);
    assert!(asked.elapsed() < Duration::from_secs(5));
}


struct PlainChatBrain;

#[async_trait::async_trait]
impl BrainProvider for PlainChatBrain {
    fn name(&self) -> &str {
        "plain-chat"
    }

    async fn ask_text(&self, prompt: &str) -> Result<String, BrainError> {
        assert!(prompt.contains("direct message"), "{prompt}");
        Ok("```\nDirect answer, no JSON.\n```".to_string())
    }

    async fn analyze(
        &self,
        _raw_goal: &str,
        _baseline: &TaskSpec,
        _prompt: &str,
    ) -> Result<GoalAnalysis, BrainError> {
        Err(BrainError::Request(
            "analyze must not be called for a conversational message".into(),
        ))
    }

    async fn decide(
        &self,
        _prompt: &str,
        _world: &WorldState,
    ) -> Result<BrainDecision, BrainError> {
        Err(BrainError::Request("decide must not be called".into()))
    }

    async fn readiness(&self) -> Result<BrainReadiness, BrainError> {
        Ok(BrainReadiness::Ready)
    }
}

#[tokio::test]
async fn a_plain_question_gets_a_plain_answer_without_analysis() {
    let dir = tempfile::tempdir().unwrap();
    let options = base_options("hello i need your answer not any model brain");
    let (engine, _mock) = spawn_engine(dir.path(), options, Arc::new(PlainChatBrain), |_| {});
    let snap = wait_until(&engine, "conversational answer", |s| {
        s.phase == EnginePhase::Completed
    })
    .await;
    assert_eq!(snap.final_message.as_deref(), Some("Direct answer, no JSON."));
}

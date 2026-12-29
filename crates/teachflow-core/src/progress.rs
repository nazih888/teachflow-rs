//! Expected-outcome verification and semantic progress evaluation.
//!
//! The agent never treats "the action did not error" as success. Every mutation
//! declares an [`ExpectedOutcome`]; after execution the next observation is
//! compared against that expectation. Independently, the [`ProgressTracker`]
//! detects action loops, navigation loops, repeated states and semantic
//! stagnation (many actions that move the task nowhere).

use crate::types::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoopKind {
    ActionLoop,
    NavigationLoop,
    StateLoop,
    SemanticLoop,
}

impl LoopKind {
    pub fn label(&self) -> &'static str {
        match self {
            LoopKind::ActionLoop => "action loop",
            LoopKind::NavigationLoop => "navigation loop",
            LoopKind::StateLoop => "repeated state",
            LoopKind::SemanticLoop => "semantic loop (no task progress)",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProgressEvaluation {
    pub new_facts_discovered: usize,
    pub requirements_satisfied: usize,
    pub new_capabilities_available: usize,
    pub subgoals_completed: usize,
    pub blockers_resolved: usize,
    pub expected_outcome_reached: bool,
    pub repeated_action: bool,
    pub repeated_state: bool,
    pub meaningful_progress: bool,
    pub stagnation: u32,
    pub loop_detected: Option<LoopKind>,
    pub recommendation: String,
}

impl ProgressEvaluation {
    pub fn has_loop(&self) -> bool {
        self.loop_detected.is_some()
    }

    pub fn direct_progress(&self) -> usize {
        self.new_facts_discovered
            + self.requirements_satisfied
            + self.subgoals_completed
            + self.blockers_resolved
            + self.new_capabilities_available
            + usize::from(self.expected_outcome_reached)
    }
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

fn obs_blob(obs: &Observation) -> String {
    let mut blob = String::new();
    blob.push_str(&obs.url);
    blob.push(' ');
    blob.push_str(&obs.title);
    blob.push(' ');
    blob.push_str(&obs.text_excerpt);
    blob.push(' ');
    blob.push_str(&obs.accessibility_summary.join(" "));
    blob.push(' ');
    blob.push_str(&obs.state.notifications.join(" "));
    blob.push(' ');
    blob.push_str(&obs.state.errors.join(" "));
    for region in &obs.regions {
        blob.push(' ');
        blob.push_str(&region.name);
    }
    for element in &obs.elements {
        blob.push(' ');
        blob.push_str(&element.role);
        blob.push(' ');
        blob.push_str(&element.label);
        blob.push(' ');
        blob.push_str(&element.text);
        if let Some(placeholder) = &element.placeholder {
            blob.push(' ');
            blob.push_str(placeholder);
        }
        if let Some(value) = &element.value {
            if !element.secret {
                blob.push(' ');
                blob.push_str(value);
            }
        }
        if let Some(context) = &element.context {
            blob.push(' ');
            blob.push_str(context);
        }
    }
    blob.to_lowercase()
}

fn explicit_keywords(expected: &ExpectedOutcome) -> Vec<String> {
    expected
        .evidence_keywords
        .iter()
        .map(|k| k.trim().to_lowercase())
        .filter(|k| !k.is_empty())
        .collect()
}

const STOPWORDS: &[&str] = &[
    "the", "and", "for", "with", "that", "this", "from", "into", "are", "was", "were", "will",
    "should", "would", "could", "have", "has", "had", "been", "being", "its", "their", "there",
    "then", "than", "when", "where", "which", "while", "after", "before", "about", "expected",
    "visible", "displayed", "appears", "appear", "shown", "show", "opens", "opened", "dialog",
    "page", "screen", "section", "element", "button", "field", "click", "clicking", "type",
    "typing", "select", "selected", "press", "enter", "wait", "result", "success", "successful",
];

fn derived_keywords(text: &str) -> Vec<String> {
    let mut words: Vec<String> = text
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 4 && !STOPWORDS.contains(w))
        .map(|w| w.to_string())
        .collect();
    words.sort();
    words.dedup();
    words
}

fn keywords_match(blob: &str, keywords: &[String], require_all: bool) -> bool {
    if keywords.is_empty() {
        return false;
    }
    if require_all {
        keywords.iter().all(|k| blob.contains(k))
    } else {
        keywords.iter().any(|k| blob.contains(k))
    }
}

fn target_element<'a>(observation: Option<&'a Observation>, target: &str) -> Option<&'a UIElement> {
    let observation = observation?;
    let normalized = Observation::norm_ref(target);
    observation
        .elements
        .iter()
        .find(|e| e.id == normalized || e.id == target)
}

fn observe_summary(observation: Option<&Observation>) -> String {
    match observation {
        Some(obs) => truncate(
            &format!(
                "url={} title=\"{}\" elements={} loading={} modal={} hash={}",
                obs.url,
                obs.title,
                obs.elements.len(),
                obs.state.loading,
                obs.state.modal,
                &obs.content_hash.chars().take(12).collect::<String>()
            ),
            320,
        ),
        None => "no observation available".to_string(),
    }
}

/// Compare the actual post-action observation against the expectation.
pub fn evaluate_expectation(
    expected: &ExpectedOutcome,
    action_result: &ActionResult,
    previous: Option<&Observation>,
    current: Option<&Observation>,
) -> VerificationResult {
    let summary = observe_summary(current);
    if !action_result.ok {
        return VerificationResult {
            reached: false,
            confidence: 0.95,
            observation: summary,
            evidence_ids: Vec::new(),
            discrepancy: Some(truncate(
                &format!(
                    "Action failed: {} (expected: {})",
                    action_result.summary, expected.description
                ),
                400,
            )),
        };
    }

    let blob = current.map(obs_blob).unwrap_or_default();
    let explicit = explicit_keywords(expected);
    let target = expected.target.as_deref().unwrap_or("").trim().to_lowercase();
    let derived = if explicit.is_empty() {
        let mut words = derived_keywords(&expected.description);
        if !target.is_empty() {
            words.extend(derived_keywords(&target));
            words.sort();
            words.dedup();
        }
        words
    } else {
        Vec::new()
    };
    let keyword_hit = if !explicit.is_empty() {
        keywords_match(&blob, &explicit, true)
    } else {
        keywords_match(&blob, &derived, false)
    };

    let (reached, confidence, detail) = match expected.kind {
        OutcomeKind::StateChanged => {
            let changed = match (previous, current) {
                (Some(prev), Some(cur)) => {
                    prev.content_hash != cur.content_hash
                        || prev.url != cur.url
                        || prev.scroll != cur.scroll
                        || prev.elements.len() != cur.elements.len()
                }
                _ => action_result.mutated || action_result.navigated,
            };
            let confidence = if previous.is_some() && current.is_some() {
                0.85
            } else {
                0.55
            };
            (
                changed,
                confidence,
                if changed {
                    "the observable state changed after the action".to_string()
                } else {
                    "no observable state change was detected".to_string()
                },
            )
        }
        OutcomeKind::ElementVisible => {
            let by_ref = if target.is_empty() {
                false
            } else {
                target_element(current, &target)
                    .map(|e| e.visible)
                    .unwrap_or(false)
            };
            let by_keyword = keyword_hit;
            let reached = by_ref || by_keyword;
            (
                reached,
                0.85,
                if by_ref {
                    format!("element '{target}' is visible")
                } else if by_keyword {
                    "expected control text is present".to_string()
                } else {
                    "expected element was not found or is not visible".to_string()
                },
            )
        }
        OutcomeKind::TextPresent => {
            let reached = keyword_hit;
            (
                reached,
                0.8,
                if reached {
                    "expected text is present".to_string()
                } else {
                    "expected text is not present".to_string()
                },
            )
        }
        OutcomeKind::DialogVisible => {
            let dialog = current
                .map(|obs| {
                    obs.state.modal
                        || obs.page_type == InterfaceType::ModalDialog
                        || obs.elements.iter().any(|e| {
                            e.visible
                                && matches!(
                                    e.role.as_str(),
                                    "dialog" | "alertdialog" | "modal"
                                )
                        })
                })
                .unwrap_or(false);
            let reached = dialog || keyword_hit;
            (
                reached,
                0.85,
                if reached {
                    "a dialog/modal surface is present".to_string()
                } else {
                    "no dialog/modal surface detected".to_string()
                },
            )
        }
        OutcomeKind::UrlContains => {
            let needle = if !target.is_empty() {
                target.clone()
            } else {
                expected.description.to_lowercase()
            };
            let url = current.map(|o| o.url.to_lowercase()).unwrap_or_default();
            let reached = !needle.is_empty() && url.contains(&needle);
            (
                reached,
                0.9,
                if reached {
                    format!("URL now contains '{needle}'")
                } else {
                    format!("URL does not contain '{needle}'")
                },
            )
        }
        OutcomeKind::ValueChanged => {
            let mut reached = false;
            let mut detail = "no value change detected".to_string();
            if !target.is_empty() {
                let prev_value = target_element(previous, &target).and_then(|e| {
                    e.value.clone().or_else(|| Some(e.text.clone())).filter(|v| !v.is_empty())
                });
                let cur_element = target_element(current, &target);
                if let Some(cur) = cur_element {
                    let cur_value = cur
                        .value
                        .clone()
                        .or_else(|| Some(cur.text.clone()))
                        .filter(|v| !v.is_empty());
                    if cur_value != prev_value && cur_value.is_some() {
                        reached = true;
                        detail = format!("value of '{target}' changed");
                    } else if keyword_hit {
                        reached = true;
                        detail = "value contains the expected evidence".to_string();
                    }
                }
            } else if let (Some(prev), Some(cur)) = (previous, current) {
                reached = cur.elements.iter().any(|cur_el| {
                    prev.elements
                        .iter()
                        .find(|p| p.id == cur_el.id)
                        .map(|prev_el| prev_el.value != cur_el.value || prev_el.checked != cur_el.checked)
                        .unwrap_or(false)
                });
                if reached {
                    detail = "a control value changed".to_string();
                }
            }
            (reached, 0.8, detail)
        }
        OutcomeKind::DownloadStarted => {
            let reached = action_result.download_path.is_some()
                || action_result.artifact.is_some()
                || !action_result.data.get("download").map(|v| v.is_null()).unwrap_or(true);
            let detail = action_result
                .download_path
                .clone()
                .or_else(|| action_result.artifact.as_ref().map(|a| a.path.clone()))
                .unwrap_or_else(|| "no download artifact reported".to_string());
            (reached, 0.9, detail)
        }
        OutcomeKind::NavigationCompleted => {
            let url_changed = match (previous, current) {
                (Some(prev), Some(cur)) => prev.url != cur.url,
                _ => action_result.navigated,
            };
            let target_ok = if target.is_empty() {
                true
            } else {
                current
                    .map(|c| c.url.to_lowercase().contains(&target))
                    .unwrap_or(false)
            };
            let loading = current.map(|c| c.state.loading).unwrap_or(false);
            let reached = (url_changed || action_result.navigated) && target_ok && !loading;
            (
                reached,
                0.85,
                if reached {
                    "navigation completed".to_string()
                } else if loading {
                    "page is still loading".to_string()
                } else {
                    "navigation did not complete as expected".to_string()
                },
            )
        }
        OutcomeKind::Custom => {
            let reached = action_result.ok
                && (keyword_hit || (explicit.is_empty() && (action_result.mutated || action_result.navigated)));
            (
                reached,
                0.65,
                if reached {
                    "custom evidence matched".to_string()
                } else {
                    "custom expectation not evidenced".to_string()
                },
            )
        }
    };

    let discrepancy = if reached {
        None
    } else {
        Some(truncate(
            &format!(
                "Expected {} ({:?}) but {}. Observed: {}",
                expected.description, expected.kind, detail, summary
            ),
            400,
        ))
    };

    VerificationResult {
        reached,
        confidence,
        observation: summary,
        evidence_ids: Vec::new(),
        discrepancy,
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub cycle: u32,
    pub fingerprint: String,
    pub content_key: String,
    pub url: String,
    pub facts: usize,
    pub satisfied: usize,
    pub completed: usize,
    pub blockers_open: usize,
    pub capabilities: usize,
    pub action_sig: Option<String>,
    pub action_ok: bool,
    pub expected_reached: Option<bool>,
    pub meaningful: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProgressTracker {
    snapshots: Vec<Snapshot>,
    stagnation: u32,
}

impl ProgressTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.snapshots.clear();
        self.stagnation = 0;
    }

    pub fn stagnation(&self) -> u32 {
        self.stagnation
    }

    pub fn last(&self) -> Option<&Snapshot> {
        self.snapshots.last()
    }

    fn count_satisfied(world: &WorldState) -> usize {
        world.spec.all_requirements().filter(|r| r.satisfied).count()
    }

    /// Record the state after an action and produce a semantic progress report.
    pub fn record(
        &mut self,
        world: &WorldState,
        cycle: u32,
        action_sig: Option<&str>,
        action_ok: bool,
        verification: Option<&VerificationResult>,
        capabilities: usize,
    ) -> ProgressEvaluation {
        let previous = self.snapshots.last().cloned();
        let facts = world.knowledge.facts.len();
        let satisfied = Self::count_satisfied(world);
        let completed = world.plan.completed_steps().len();
        let blockers_open = world.open_blockers().len();
        let (content_key, url) = world
            .last_observation
            .as_ref()
            .map(|o| (format!("{}|{}", o.url, o.content_hash), o.url.clone()))
            .unwrap_or_else(|| ("none".to_string(), String::new()));

        let expected_reached = verification.map(|v| v.reached);
        let (new_facts, new_satisfied, new_completed, resolved_blockers, new_caps) =
            match &previous {
                Some(prev) => (
                    facts.saturating_sub(prev.facts),
                    satisfied.saturating_sub(prev.satisfied),
                    completed.saturating_sub(prev.completed),
                    prev.blockers_open.saturating_sub(blockers_open),
                    capabilities.saturating_sub(prev.capabilities),
                ),
                None => (facts, satisfied, completed, 0, capabilities),
            };
        let repeated_action = action_sig.is_some()
            && previous
                .as_ref()
                .map(|p| p.action_sig.as_deref() == action_sig)
                .unwrap_or(false);
        let repeated_state = previous
            .as_ref()
            .map(|p| p.content_key == content_key && content_key != "none")
            .unwrap_or(false);
        let meaningful = expected_reached == Some(true)
            || new_facts > 0
            || new_satisfied > 0
            || new_completed > 0
            || resolved_blockers > 0
            || new_caps > 0
            || (previous.is_none()
                && (facts > 0 || satisfied > 0 || completed > 0 || capabilities > 0));

        self.stagnation = if meaningful { 0 } else { self.stagnation + 1 };

        let snapshot = Snapshot {
            cycle,
            fingerprint: world.state_fingerprint(),
            content_key: content_key.clone(),
            url: url.clone(),
            facts,
            satisfied,
            completed,
            blockers_open,
            capabilities,
            action_sig: action_sig.map(str::to_string),
            action_ok,
            expected_reached,
            meaningful,
        };
        self.snapshots.push(snapshot);
        if self.snapshots.len() > 80 {
            self.snapshots.drain(0..self.snapshots.len() - 80);
        }

        let loop_detected = self.detect_loop();

        let recommendation = match loop_detected {
            Some(LoopKind::ActionLoop) => "reassess the interface; do not repeat the same action",
            Some(LoopKind::NavigationLoop) => "stop cycling pages and replan the subgoal",
            Some(LoopKind::StateLoop) => "the state is unchanged; look for loading, errors or a blocker",
            Some(LoopKind::SemanticLoop) => "replan the subgoal or ask the user; actions are not making progress",
            None if repeated_action => "reassess before repeating this action",
            None if repeated_state => "check whether the page is still loading or blocked",
            None if self.stagnation >= 3 => "consider replanning the current subgoal",
            _ => "continue",
        }
        .to_string();

        ProgressEvaluation {
            new_facts_discovered: new_facts,
            requirements_satisfied: new_satisfied,
            new_capabilities_available: new_caps,
            subgoals_completed: new_completed,
            blockers_resolved: resolved_blockers,
            expected_outcome_reached: expected_reached.unwrap_or(false),
            repeated_action,
            repeated_state,
            meaningful_progress: meaningful,
            stagnation: self.stagnation,
            loop_detected,
            recommendation,
        }
    }

    fn detect_loop(&self) -> Option<LoopKind> {
        let n = self.snapshots.len();
        if n >= 3 {
            let last3 = &self.snapshots[n - 3..];
            let same_sig = last3[0].action_sig.is_some()
                && last3.iter().all(|s| s.action_sig == last3[0].action_sig);
            let no_progress = last3.iter().all(|s| !s.meaningful);
            if same_sig && no_progress {
                return Some(LoopKind::ActionLoop);
            }
        }
        if n >= 4 {
            let last4 = &self.snapshots[n - 4..];
            let keys: Vec<&str> = last4.iter().map(|s| s.content_key.as_str()).collect();
            if !keys[0].is_empty()
                && keys[0] != "none"
                && keys[0] == keys[2]
                && keys[1] == keys[3]
                && keys[0] != keys[1]
                && last4.iter().all(|s| !s.meaningful)
            {
                return Some(LoopKind::NavigationLoop);
            }
            if last4
                .iter()
                .all(|s| s.fingerprint == last4[0].fingerprint && !s.meaningful)
            {
                return Some(LoopKind::StateLoop);
            }
        }
        if self.stagnation >= 6 {
            return Some(LoopKind::SemanticLoop);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn obs(url: &str, hash: &str, text: &str) -> Observation {
        Observation {
            id: format!("obs-{hash}"),
            tab_id: "t1".into(),
            url: url.into(),
            title: "Title".into(),
            captured_at: Utc::now(),
            viewport: Viewport::default(),
            scroll: ScrollOffset::default(),
            elements: vec![],
            regions: vec![],
            page_type: InterfaceType::Unknown,
            state: PageState::default(),
            text_excerpt: text.into(),
            document_text_length: text.len(),
            screenshot_path: None,
            screenshot_digest: None,
            content_hash: hash.into(),
            source_channels: vec![],
            accessibility_summary: vec![],
            auth_form: None,
        }
    }

    fn ok_result() -> ActionResult {
        ActionResult {
            ok: true,
            summary: "done".into(),
            data: serde_json::Value::Null,
            mutated: true,
            navigated: false,
            artifact: None,
            download_path: None,
        }
    }

    fn failed_result() -> ActionResult {
        ActionResult {
            ok: false,
            summary: "boom".into(),
            data: serde_json::Value::Null,
            mutated: false,
            navigated: false,
            artifact: None,
            download_path: None,
        }
    }

    fn expected(kind: OutcomeKind, description: &str) -> ExpectedOutcome {
        ExpectedOutcome {
            kind,
            description: description.into(),
            target: None,
            evidence_keywords: vec![],
        }
    }

    #[test]
    fn failed_action_never_verifies() {
        let result = evaluate_expectation(
            &expected(OutcomeKind::StateChanged, "something changes"),
            &failed_result(),
            None,
            Some(&obs("https://x", "h1", "hello")),
        );
        assert!(!result.reached);
        assert!(result.discrepancy.unwrap().contains("boom"));
    }

    #[test]
    fn state_change_and_navigation_verification() {
        let prev = obs("https://shop.example/a", "h1", "a");
        let cur = obs("https://shop.example/b", "h2", "b");
        let state = evaluate_expectation(
            &expected(OutcomeKind::StateChanged, "the page changes"),
            &ok_result(),
            Some(&prev),
            Some(&cur),
        );
        assert!(state.reached);
        let nav = evaluate_expectation(
            &ExpectedOutcome {
                kind: OutcomeKind::UrlContains,
                description: "go to b".into(),
                target: Some("/b".into()),
                evidence_keywords: vec![],
            },
            &ok_result(),
            Some(&prev),
            Some(&cur),
        );
        assert!(nav.reached);
    }

    #[test]
    fn text_and_dialog_verification_uses_keywords() {
        let cur = obs("https://shop.example", "h", "Export options are displayed");
        let text = evaluate_expectation(
            &ExpectedOutcome {
                kind: OutcomeKind::TextPresent,
                description: "export options visible".into(),
                target: None,
                evidence_keywords: vec!["export options".into()],
            },
            &ok_result(),
            None,
            Some(&cur),
        );
        assert!(text.reached);
        let missing = evaluate_expectation(
            &ExpectedOutcome {
                kind: OutcomeKind::TextPresent,
                description: "battery life".into(),
                target: None,
                evidence_keywords: vec!["battery life".into()],
            },
            &ok_result(),
            None,
            Some(&cur),
        );
        assert!(!missing.reached);
        let dialog = evaluate_expectation(
            &expected(OutcomeKind::DialogVisible, "a dialog opens"),
            &ok_result(),
            None,
            Some(&cur),
        );
        assert!(!dialog.reached);
        let mut modal = cur.clone();
        modal.state.modal = true;
        let dialog = evaluate_expectation(
            &expected(OutcomeKind::DialogVisible, "a dialog opens"),
            &ok_result(),
            None,
            Some(&modal),
        );
        assert!(dialog.reached);
    }

    fn world_with_obs(hash: &str, facts: usize) -> WorldState {
        let spec = crate::intent::baseline_spec("Research monitors");
        let plan = GoalGraph::from_drafts("g", crate::intent::baseline_plan(&spec));
        let mut world = WorldState::new("t", "g", spec, plan, PermissionState::default());
        let o = obs("https://shop.example", hash, "some text");
        world.record_observation(&o);
        for i in 0..facts {
            world.add_fact(
                FactDraft {
                    statement: format!("fact {i}"),
                    status: Some(FactStatus::Confirmed),
                    source: None,
                    evidence: None,
                },
                "test",
            );
        }
        world
    }

    #[test]
    fn detects_action_and_semantic_loops() {
        let mut tracker = ProgressTracker::new();
        let mut world = world_with_obs("h", 0);
        for cycle in 0..3 {
            let eval = tracker.record(&world, cycle, Some("click:t1"), true, None, 0);
            if cycle < 2 {
                assert!(!eval.has_loop(), "loop should require 3 snapshots");
            } else {
                assert_eq!(eval.loop_detected, Some(LoopKind::ActionLoop));
            }
        }
        // A different action but no progress eventually becomes semantic.
        for cycle in 3..9 {
            let _ = tracker.record(&world, cycle, Some(&format!("type:t1:{cycle}")), true, None, 0);
        }
        let last = tracker.record(&world, 9, Some("press:t1:Enter"), true, None, 0);
        assert!(last.has_loop());
        // Facts break the loop.
        world.add_fact(
            FactDraft {
                statement: "new".into(),
                status: Some(FactStatus::Confirmed),
                source: None,
                evidence: None,
            },
            "test",
        );
        let eval = tracker.record(&world, 10, Some("press:t1:Enter"), true, None, 0);
        assert!(eval.meaningful_progress);
        assert!(eval.new_facts_discovered >= 1);
    }

    #[test]
    fn detects_navigation_loop() {
        let mut tracker = ProgressTracker::new();
        let mut world = world_with_obs("a", 0);
        for (cycle, hash) in ["a", "b", "a", "b"].iter().enumerate() {
            let o = obs("https://shop.example", hash, "text");
            world.record_observation(&o);
            let eval = tracker.record(&world, cycle as u32, Some(&format!("click:{cycle}")), true, None, 0);
            if cycle == 3 {
                assert_eq!(eval.loop_detected, Some(LoopKind::NavigationLoop));
            }
        }
    }
}

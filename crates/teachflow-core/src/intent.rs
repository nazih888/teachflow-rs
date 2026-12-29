//! Intent Understanding Engine.
//!
//! Converts a raw natural-language objective into a structured task
//! specification, classifies missing information, and merges the host's
//! baseline extraction with the central brain's richer analysis.

use crate::types::*;
use chrono::Utc;
use regex::Regex;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AmbiguityAction {
    /// Missing information can be gathered safely from the environment.
    DiscoverSafely,
    /// A reasonable reversible default may be used and recorded.
    AssumeReversible,
    /// The missing information materially changes the result; ask the user.
    AskUser,
    /// The missing detail precedes a sensitive or irreversible action.
    RequireConfirmation,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AmbiguityItem {
    pub question: String,
    pub action: AmbiguityAction,
    pub default_assumption: Option<String>,
}

fn re(pattern: &'static str) -> &'static Regex {
    static CACHE: OnceLock<std::sync::Mutex<std::collections::HashMap<&'static str, &'static Regex>>> =
        OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut guard = cache.lock().unwrap();
    if let Some(existing) = guard.get(pattern) {
        return existing;
    }
    let compiled: &'static Regex = Box::leak(Box::new(Regex::new(pattern).expect("valid intent regex")));
    guard.insert(pattern, compiled);
    compiled
}

/// Clean the raw goal without changing its meaning.
pub fn normalize_goal(raw: &str) -> String {
    let collapsed = re(r"[\r\n\t]+").replace_all(raw.trim(), " ");
    let squeezed = re(r"\s{2,}").replace_all(&collapsed, " ");
    let stripped = re(r"(?i)^(?:please|could you|can you|i need you to|i want you to|help me to)\s+")
        .replace(&squeezed, "");
    let mut chars = stripped.trim().chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

fn detect_currency(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    if lower.contains('$') || lower.contains("usd") || lower.contains("dollar") || lower.contains("دولار") {
        Some("USD")
    } else if lower.contains('€') || lower.contains("eur") || lower.contains("euro") || lower.contains("يورو") {
        Some("EUR")
    } else if lower.contains('£') || lower.contains("gbp") || lower.contains("pound") || lower.contains("جنيه") {
        Some("GBP")
    } else if lower.contains("mad") || lower.contains("درهم") || lower.contains("dirham") {
        Some("MAD")
    } else {
        None
    }
}

fn extract_budget(goal: &str) -> Option<String> {
    let patterns = [
        r"(?i)(?:under|below|less than|max(?:imum)?|budget(?: of)?|up to|at most|within)\s*[\$€£]?\s*(\d[\d,\.]*)",
        r"(?i)[\$€£]\s*(\d[\d,\.]*)",
        r"(?i)(?:أقل من|تحت|ميزانية(?:\s*حتى)?|بحد أقصى|لا يتجاوز)\s*[\$€£]?\s*(\d[\d,\.]*)",
        r"(?i)(\d[\d,\.]*)\s*(?:dollars?|usd|eur|euros?|gbp|mad|درهم|دولار|يورو)",
    ];
    for pattern in patterns {
        if let Some(captures) = re(pattern).captures(goal) {
            if let Some(value) = captures.get(1) {
                let number = value.as_str().replace(',', "");
                let currency = detect_currency(goal).unwrap_or("currency not specified");
                return Some(format!("Budget: {} {}", number, currency));
            }
        }
    }
    None
}

fn contains_any(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| text.contains(needle))
}

/// Deterministic baseline extraction from the raw goal.
///
/// The central brain receives this as a draft and can enrich it; the host
/// never lets the brain silently drop explicit requirements.
pub fn baseline_spec(raw_goal: &str) -> TaskSpec {
    let goal = normalize_goal(raw_goal);
    let lower = goal.to_lowercase();
    let mut spec = TaskSpec::new(goal.clone());
    spec.intent_summary = format!("Achieve the user's objective and verify it with evidence: {goal}");

    let mut explicit = Vec::new();
    explicit.push(Requirement {
        id: format!("r-{}", short_id()),
        description: goal.clone(),
        explicit: true,
        satisfied: false,
        removed: false,
        evidence_ids: Vec::new(),
    });
    spec.explicit_requirements = explicit;

    if let Some(budget) = extract_budget(&goal) {
        spec.constraints.push(Constraint::new(budget, true));
    }
    if lower.contains("today") || lower.contains("اليوم") {
        spec.constraints.push(Constraint::new("Deadline: today", true));
    } else if lower.contains("tomorrow") || lower.contains("غدا") || lower.contains("غداً") {
        spec.constraints.push(Constraint::new("Deadline: tomorrow", true));
    } else if lower.contains("this week") || lower.contains("هذا الأسبوع") {
        spec.constraints.push(Constraint::new("Deadline: this week", true));
    }
    if contains_any(&lower, &["arabic", "العربية", "عربي"]) {
        spec.preferences.push("Respond in Arabic".into());
    } else if contains_any(&lower, &["english", "الإنجليزية", "انجليزي"]) {
        spec.preferences.push("Respond in English".into());
    }

    let mut prohibited = Vec::new();
    if contains_any(
        &lower,
        &[
            "do not buy",
            "don't buy",
            "do not purchase",
            "don't purchase",
            "without buying",
            "without purchasing",
            "no purchase",
            "لا تشتر",
            "لا تدفع",
            "بدون شراء",
            "بدون دفع",
        ],
    ) {
        prohibited.push("purchase".to_string());
        prohibited.push("payment".to_string());
        spec.constraints.push(Constraint::new("Do not purchase or pay", true));
    }
    if contains_any(
        &lower,
        &["do not delete", "don't delete", "without deleting", "لا تحذف", "بدون حذف"],
    ) {
        prohibited.push("delete".to_string());
        spec.constraints.push(Constraint::new("Do not delete anything", true));
    }
    if contains_any(
        &lower,
        &["do not send", "don't send", "do not publish", "don't publish", "لا ترسل", "لا تنشر"],
    ) {
        prohibited.push("publish".to_string());
        prohibited.push("send".to_string());
        spec.constraints.push(Constraint::new("Do not send or publish without explicit approval", true));
    }
    spec.prohibited_actions = prohibited;

    // Does it sound like the computer itself is needed? Only a hint: the
    // engine asks the user before anything outside the project is touched.
    if crate::desktop::wants_computer(raw_goal) {
        spec.unknowns.push(UnknownInfo::new(COMPUTER_QUESTION, true, false));
    }

    // Deliverables inferred from the requested output shape.
    fn ensure_deliverable(list: &mut Vec<Deliverable>, kind: &str, description: &str) {
        if !list.iter().any(|d| d.kind == kind) {
            list.push(Deliverable {
                id: format!("d-{}", short_id()),
                description: description.to_string(),
                kind: kind.to_string(),
                completed: false,
                artifact_id: None,
                evidence_ids: Vec::new(),
            });
        }
    }
    if contains_any(&lower, &["compare", "comparison", "versus", "vs ", "vs.", "مقارنة", "قارن"]) {
        ensure_deliverable(&mut spec.deliverables, "comparison", "Comparison of the relevant options using comparable criteria");
    }
    if contains_any(&lower, &["recommend", "recommendation", "best", "أفضل", "توصية", "انصح"]) {
        ensure_deliverable(&mut spec.deliverables, "recommendation", "A recommendation supported by the collected evidence");
    }
    if contains_any(&lower, &["shortlist", "list of", "options", "خيارات", "قائمة"]) {
        ensure_deliverable(&mut spec.deliverables, "shortlist", "A shortlist of suitable options");
    }
    if contains_any(&lower, &["report", "تقرير"]) {
        ensure_deliverable(&mut spec.deliverables, "report", "A concise report of findings");
    }
    if contains_any(&lower, &["summary", "summarize", "ملخص", "لخص"]) {
        ensure_deliverable(&mut spec.deliverables, "summary", "A summary of the findings or result");
    }
    fn has_word(text: &str, words: &[&str]) -> bool {
        text.split(|c: char| !c.is_alphanumeric())
            .any(|word| words.iter().any(|w| w.eq_ignore_ascii_case(word)))
    }
    if has_word(&lower, &["code", "script", "program", "كود", "برنامج", "سكربت"]) {
        ensure_deliverable(&mut spec.deliverables, "code", "Working code that has been compiled or executed and verified");
    }
    if contains_any(&lower, &["pdf"]) {
        ensure_deliverable(&mut spec.deliverables, "pdf", "A PDF document saved in the workspace");
    }
    if contains_any(&lower, &["image", "photo", "picture", "صورة", "صور"]) {
        ensure_deliverable(&mut spec.deliverables, "image", "The requested image asset saved and verified");
    }
    if spec.deliverables.is_empty() {
        ensure_deliverable(&mut spec.deliverables, "answer", "A concise final answer in the user's language");
    }

    // Implicit requirements grounded in the objective's verbs.
    let mut implicit = Vec::new();
    let mut require = |description: &str| {
        implicit.push(Requirement {
            id: format!("r-{}", short_id()),
            description: description.to_string(),
            explicit: false,
            satisfied: false,
            removed: false,
            evidence_ids: Vec::new(),
        });
    };
    if contains_any(&lower, &["find", "search", "research", "identif", "ابحث", "جد", "أوجد"]) {
        require("Gather candidates from actual reachable sources rather than guessing");
    }
    if contains_any(&lower, &["compare", "recommend", "best", "أفضل", "مقارنة", "توصية"]) {
        require("Verify the attributes used for comparison against observed evidence");
    }
    if contains_any(&lower, &["current", "latest", "today", "price", "availability", "حديث", "سعر", "متوفر"]) {
        require("Confirm that time-sensitive facts are current and note their sources");
    }
    require("Report the verified outcome, including any unresolved limitation");
    spec.implicit_requirements = implicit;

    spec.completion_criteria = vec![
        CompletionCriterion {
            id: format!("cc-{}", short_id()),
            description: "Every explicit requirement is satisfied with supporting evidence".into(),
            verified: false,
            evidence_ids: Vec::new(),
        },
        CompletionCriterion {
            id: format!("cc-{}", short_id()),
            description: "Required deliverables are produced and verifiable".into(),
            verified: false,
            evidence_ids: Vec::new(),
        },
        CompletionCriterion {
            id: format!("cc-{}", short_id()),
            description: "No prohibited action was taken and no blocker remains unresolved".into(),
            verified: false,
            evidence_ids: Vec::new(),
        },
    ];
    spec.created_at = Some(Utc::now());
    spec
}

fn merge_requirement_list(
    baseline: Vec<Requirement>,
    analyzed: Vec<Requirement>,
    explicit: bool,
) -> Vec<Requirement> {
    if analyzed.is_empty() {
        return baseline;
    }
    let mut merged = analyzed;
    for item in baseline {
        let exists = merged
            .iter()
            .any(|x| x.description.trim().to_lowercase() == item.description.trim().to_lowercase());
        if !exists {
            let mut extra = item;
            extra.explicit = explicit;
            extra.id = format!("r-{}", short_id());
            merged.push(extra);
        }
    }
    merged
}

/// Is "the computer itself is needed?" one of the open questions?
pub fn asks_for_computer(spec: &TaskSpec) -> bool {
    spec.unknowns.iter().any(|u| u.question.starts_with(COMPUTER_QUESTION))
}

/// Start of the question that [`asks_for_computer`] looks for.
pub const COMPUTER_QUESTION: &str = "Needs the computer itself";

/// Combine the deterministic baseline with the brain's analysis.
/// Explicit constraints extracted by the host cannot disappear.
pub fn merge_specs(baseline: TaskSpec, analyzed: TaskSpec) -> TaskSpec {
    let mut merged = analyzed;
    if merged.objective.trim().is_empty() {
        merged.objective = baseline.objective.clone();
    }
    if merged.intent_summary.trim().is_empty() {
        merged.intent_summary = baseline.intent_summary.clone();
    }
    if merged.explicit_requirements.is_empty() {
        merged.explicit_requirements = baseline.explicit_requirements.clone();
    } else {
        merged.explicit_requirements = merge_requirement_list(
            baseline.explicit_requirements.clone(),
            merged.explicit_requirements,
            true,
        );
    }
    if merged.implicit_requirements.is_empty() {
        merged.implicit_requirements = baseline.implicit_requirements.clone();
    } else {
        merged.implicit_requirements = merge_requirement_list(
            baseline.implicit_requirements.clone(),
            merged.implicit_requirements,
            false,
        );
    }

    let add_unique = |target: &mut Vec<String>, source: &[String]| {
        for item in source {
            if !target
                .iter()
                .any(|x| x.trim().to_lowercase() == item.trim().to_lowercase())
            {
                target.push(item.clone());
            }
        }
    };
    // The host's own hint about the computer is not something the chat was
    // asked; it stays only when it was in the baseline.
    if !baseline.unknowns.iter().any(|u| u.question.starts_with(COMPUTER_QUESTION)) {
        merged.unknowns.retain(|u| !u.question.starts_with(COMPUTER_QUESTION));
    }
    for unknown in &baseline.unknowns {
        if unknown.question.starts_with(COMPUTER_QUESTION)
            && !merged.unknowns.iter().any(|u| u.question.starts_with(COMPUTER_QUESTION))
        {
            merged.unknowns.push(unknown.clone());
        }
    }
    add_unique(&mut merged.preferences, &baseline.preferences);
    add_unique(&mut merged.prohibited_actions, &baseline.prohibited_actions);

    for constraint in baseline.constraints {
        let exists = merged
            .constraints
            .iter()
            .any(|c| c.description.trim().to_lowercase() == constraint.description.trim().to_lowercase());
        if !exists {
            merged.constraints.push(constraint);
        }
    }
    if merged.deliverables.is_empty() {
        merged.deliverables = baseline.deliverables;
    } else {
        for deliverable in baseline.deliverables {
            let exists = merged
                .deliverables
                .iter()
                .any(|d| d.kind == deliverable.kind || d.description.trim().to_lowercase() == deliverable.description.trim().to_lowercase());
            if !exists {
                merged.deliverables.push(deliverable);
            }
        }
    }
    if merged.completion_criteria.is_empty() {
        merged.completion_criteria = baseline.completion_criteria;
    }
    for assumption in baseline.assumptions {
        if !merged
            .assumptions
            .iter()
            .any(|a| a.statement.trim().to_lowercase() == assumption.statement.trim().to_lowercase())
        {
            merged.assumptions.push(assumption);
        }
    }
    if merged.created_at.is_none() {
        merged.created_at = Some(Utc::now());
    }
    merged
}

/// Fallback dynamic plan used when the brain has not produced one yet.
pub fn baseline_plan(spec: &TaskSpec) -> Vec<PlanStepDraft> {
    let has_browser = true;
    let mut steps = vec![PlanStepDraft {
        id: Some("understand".into()),
        title: "Understand the objective and constraints".into(),
        description: "Review the structured task specification, unknowns and completion criteria.".into(),
        depends_on: vec![],
        goal_refs: spec
            .explicit_requirements
            .iter()
            .map(|r| r.id.clone())
            .collect(),
        verification: false,
    }];
    if has_browser {
        steps.push(PlanStepDraft {
            id: Some("inspect".into()),
            title: "Inspect the current environment".into(),
            description: "Observe the active authorized tab or open a relevant tab if none exists.".into(),
            depends_on: vec!["understand".into()],
            goal_refs: vec![],
            verification: false,
        });
    }
    steps.push(PlanStepDraft {
        id: Some("execute".into()),
        title: "Perform the required work through authorized interfaces".into(),
        description: "Use semantic computer actions, verifying the expected outcome after each mutation.".into(),
        depends_on: vec!["inspect".into()],
        goal_refs: spec
            .explicit_requirements
            .iter()
            .map(|r| r.id.clone())
            .collect(),
        verification: false,
    });
    steps.push(PlanStepDraft {
        id: Some("verify".into()),
        title: "Verify requirements and produce the deliverable".into(),
        description: "Check every completion criterion against collected evidence before finishing.".into(),
        depends_on: vec!["execute".into()],
        goal_refs: spec
            .completion_criteria
            .iter()
            .map(|c| c.id.clone())
            .collect(),
        verification: true,
    });
    steps
}

/// Classify each open unknown into one of the four ambiguity actions.
pub fn classify_unknown(unknown: &UnknownInfo) -> AmbiguityAction {
    let sensitive = {
        let q = unknown.question.to_lowercase();
        ["buy", "purchase", "pay", "delete", "send", "publish", "share", "password", "account", "شراء", "دفع", "حذف", "نشر"]
            .iter()
            .any(|k| q.contains(k))
    };
    if unknown.can_discover_safely {
        AmbiguityAction::DiscoverSafely
    } else if sensitive {
        AmbiguityAction::RequireConfirmation
    } else if unknown.material {
        if unknown.default_assumption.is_some() {
            AmbiguityAction::AssumeReversible
        } else {
            AmbiguityAction::AskUser
        }
    } else {
        AmbiguityAction::AssumeReversible
    }
}

pub fn classify_ambiguities(spec: &TaskSpec) -> Vec<AmbiguityItem> {
    spec.unknowns
        .iter()
        .map(|unknown| AmbiguityItem {
            question: unknown.question.clone(),
            action: classify_unknown(unknown),
            default_assumption: unknown.default_assumption.clone(),
        })
        .collect()
}

/// Questions that genuinely need a human answer before work can continue.
pub fn questions_requiring_user(spec: &TaskSpec) -> Vec<String> {
    classify_ambiguities(spec)
        .into_iter()
        .filter(|item| {
            matches!(
                item.action,
                AmbiguityAction::AskUser | AmbiguityAction::RequireConfirmation
            )
        })
        .map(|item| item.question)
        .filter(|q| !q.starts_with(COMPUTER_QUESTION))
        .collect()
}

/// Apply a live user intervention to the task specification.
/// Returns true when the plan needs to be revised.
pub fn apply_intervention(spec: &mut TaskSpec, text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_lowercase();
    let is_add = lower.starts_with("add requirement:")
        || lower.starts_with("add:")
        || lower.starts_with("also ")
        || trimmed.starts_with("أضف");
    let is_remove = lower.starts_with("remove:")
        || lower.starts_with("remove requirement:")
        || lower.starts_with("drop:")
        || trimmed.starts_with("احذف المتطلب");

    if is_remove {
        let target = trimmed
            .split_once(':')
            .map(|(_, v)| v.trim())
            .unwrap_or(trimmed);
        let needle = target.to_lowercase();
        let mut changed = false;
        for req in spec
            .explicit_requirements
            .iter_mut()
            .chain(spec.implicit_requirements.iter_mut())
        {
            if req.description.to_lowercase().contains(&needle) {
                req.removed = true;
                changed = true;
            }
        }
        if !changed {
            // Record a preference instead so the brain sees the instruction.
            spec.preferences.push(format!("Correction from user: {trimmed}"));
        }
        return true;
    }

    if is_add {
        let target = trimmed
            .split_once(':')
            .map(|(_, v)| v.trim())
            .unwrap_or(trimmed);
        let description = target
            .strip_prefix("also ")
            .or_else(|| target.strip_prefix("Also "))
            .unwrap_or(target)
            .trim();
        if !description.is_empty() {
            spec.explicit_requirements.push(Requirement {
                id: format!("r-{}", short_id()),
                description: description.to_string(),
                explicit: true,
                satisfied: false,
                removed: false,
                evidence_ids: Vec::new(),
            });
            spec.preferences.push(format!("Added by user during execution: {description}"));
            return true;
        }
    }

    spec.preferences.push(format!("Live correction from user: {trimmed}"));
    true
}

/// Is this a plain conversational message (greeting, thanks, a direct
/// question) rather than a task for the computer? Conversational
/// messages get a plain-text chat answer — forcing them through the
/// JSON task-spec ritual makes the chat emit raw schema JSON at the
/// user, exactly the ugliness this avoids. Explicit computer work
/// (open/download/fix/run...) always wins over chat shape.
pub fn is_conversational(raw: &str) -> bool {
    let text = raw.trim();
    if text.is_empty() || text.chars().count() > 240 {
        return false;
    }
    let lower = text.to_lowercase();
    const TASK_MARKERS: &[&str] = &[
        "http://",
        "https://",
        "www.",
        "go to ",
        "navigate",
        "visit ",
        "download",
        "upload",
        "click",
        "save to",
        "save the file",
        "create a file",
        "make a file",
        "run the",
        "execute",
        "install",
        "fix the",
        "debug",
        "delete the",
        "remove the file",
        "move the file",
        "rename",
        "cargo ",
        "npm ",
        "git push",
        "search for ",
        "search the web",
        "look up online",
    ];
    if TASK_MARKERS.iter().any(|m| lower.contains(m)) {
        return false;
    }
    fn starts_with_word(lower: &str, word: &str) -> bool {
        lower == word
            || lower.starts_with(&format!("{word} "))
            || lower.starts_with(&format!("{word},"))
            || lower.starts_with(&format!("{word}،"))
            || lower.starts_with(&format!("{word}!"))
            || lower.starts_with(&format!("{word}."))
            || lower.starts_with(&format!("{word}?"))
            || lower.starts_with(&format!("{word}؟"))
    }
    const GREETINGS: &[&str] = &[
        "hello",
        "hi",
        "hey",
        "salam",
        "marhaban",
        "good morning",
        "good evening",
        "good afternoon",
        "how are you",
        "thanks",
        "thank you",
        "bye",
        "goodbye",
        "ok",
        "okay",
        "yes",
        "مرحبا",
        "سلام",
        "شكرا",
        "صباح الخير",
        "مساء الخير",
    ];
    if GREETINGS.iter().any(|g| starts_with_word(&lower, g)) {
        return true;
    }
    const QUESTION_STARTS: &[&str] = &[
        "what",
        "why",
        "how",
        "when",
        "where",
        "who",
        "whom",
        "which",
        "can you",
        "could you",
        "do you",
        "does it",
        "is it",
        "are you",
        "is there",
        "tell me",
        "explain",
        "describe",
        "translate",
        "give me an example",
        "ما",
        "لماذا",
        "كيف",
        "متى",
        "أين",
        "هل",
    ];
    QUESTION_STARTS.iter().any(|q| starts_with_word(&lower, q))
        || text.ends_with('?')
        || text.ends_with('؟')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_budget_and_prohibitions() {
        let spec = baseline_spec("Find a good laptop for programming under $1,000 and do not purchase it");
        assert!(spec.constraints.iter().any(|c| c.description.contains("1000 USD")));
        assert!(spec.prohibited_actions.contains(&"purchase".to_string()));
        assert!(spec.deliverables.iter().any(|d| d.kind == "answer"));
    }

    #[test]
    fn classifies_ambiguity_actions() {
        let discover = UnknownInfo::new("Current price", true, true);
        assert_eq!(classify_unknown(&discover), AmbiguityAction::DiscoverSafely);
        let ask = UnknownInfo::new("Which size do you prefer?", true, false);
        assert_eq!(classify_unknown(&ask), AmbiguityAction::AskUser);
        let sensitive = UnknownInfo::new("Should I purchase it?", true, false);
        assert_eq!(classify_unknown(&sensitive), AmbiguityAction::RequireConfirmation);
        let assume = UnknownInfo::new("Preferred sort order", false, false);
        assert_eq!(classify_unknown(&assume), AmbiguityAction::AssumeReversible);
    }

    #[test]
    fn intervention_updates_spec_and_marks_replan() {
        let mut spec = baseline_spec("Compare monitors under $300");
        let before = spec.explicit_requirements.len();
        assert!(apply_intervention(&mut spec, "Also it must support USB-C"));
        assert_eq!(spec.explicit_requirements.len(), before + 1);
        assert!(apply_intervention(&mut spec, "remove: monitors"));
        assert!(spec.explicit_requirements.iter().any(|r| r.removed));
    }

    #[test]
    fn greetings_and_questions_are_conversational() {
        assert!(is_conversational("hello i need your answer not any model brain"));
        assert!(is_conversational("What is the capital of France?"));
        assert!(is_conversational("thanks!"));
        assert!(is_conversational("سلام، كيف حالك؟"));
        assert!(is_conversational("Explain recursion briefly"));
    }

    #[test]
    fn computer_tasks_are_not_conversational() {
        assert!(!is_conversational("Open https://example.com and save the first video"));
        assert!(!is_conversational("Fix the bug in src/main.rs"));
        assert!(!is_conversational("Download the report from the site"));
        assert!(!is_conversational("normalize the file names in this folder"));
        assert!(!is_conversational("Search for wireless headphones on the shop site"));
    }
}

import sys
sys.path.insert(0, '/tmp/tf')
from e import edit

edit('crates/teachflow-core/src/types.rs', [
    ('pub enum BlockerKind {\n    Authentication,\n    Captcha,', 'pub enum BlockerKind {\n    Authentication,\n    /// The agent needs the computer itself: files and programs outside the\n    /// project folder, the screen. The user is asked once.\n    ComputerAccess,\n    Captcha,'),
    ('    /// The task needs files, programs or the screen outside the project\n    /// folder. The user is asked once before it gets them.\n    #[serde(default)]\n    pub needs_computer: bool,\n}',
     '    /// The task needs files, programs or the screen outside the project\n    /// folder. The user is asked once before it gets them.\n    #[serde(default)]\n    pub needs_computer: bool,\n    /// Why, in a few words, for the question to the user.\n    #[serde(default)]\n    pub needs_computer_reason: Option<String>,\n}'),
    ('    pub fn sign_in_for(&self, origin: &str) -> Option<&SignInPlan> {\n        self.sign_in_grants.iter().rev().find(|p| p.origin == origin)\n    }',
     '    pub fn sign_in_for(&self, origin: &str) -> Option<&SignInPlan> {\n        self.sign_in_grants.iter().rev().find(|p| crate::desktop::same_site(&p.origin, origin))\n    }'),
    ('    async fn press_key(&self, key: &str) -> Result<(), String>;\n}\n',
     '    async fn press_key(&self, key: &str) -> Result<(), String>;\n}\n\n/// What the user wants done about access to the computer itself.\n#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]\n#[serde(rename_all = "snake_case")]\npub enum ComputerAnswer {\n    /// Let the agent use files outside the project, programs and the screen.\n    Allow,\n    /// Only for this one time it asked.\n    Once,\n    /// Keep the work inside the project folder.\n    #[default]\n    Deny,\n}\n'),
])

edit('crates/teachflow-core/src/world.rs', [
    ('BlockerKind::Authentication => "authentication",', 'BlockerKind::Authentication => "authentication",\n            BlockerKind::ComputerAccess => "computer access",'),
    ('    pub resolved_blockers: Vec<String>,\n    pub plan_replaced: bool,\n}',
     '    pub resolved_blockers: Vec<String>,\n    pub plan_replaced: bool,\n    /// The brain says it needs the computer itself, and why.\n    pub computer_wanted: Option<String>,\n}'),
    ('    let mut summary = WorldUpdateSummary::default();\n\n    if let Some(update) = &decision.plan_update {',
     '    let mut summary = WorldUpdateSummary::default();\n\n    if decision.needs_computer && !world.permissions.may_use_computer() {\n        let why = decision\n            .needs_computer_reason\n            .as_deref()\n            .map(str::trim)\n            .filter(|w| !w.is_empty())\n            .map(str::to_string)\n            .or_else(|| Some(decision.purpose.trim().to_string()).filter(|p| !p.is_empty()))\n            .unwrap_or_else(|| "the task needs more than the project folder".to_string());\n        let already = world.open_blockers().into_iter().any(|b| b.kind == BlockerKind::ComputerAccess);\n        if !already {\n            world.add_blocker(why.clone(), BlockerKind::ComputerAccess, true, None);\n            summary.blocker_added = Some(BlockerKind::ComputerAccess.label().to_string());\n        }\n        summary.computer_wanted = Some(why);\n    }\n\n    if let Some(update) = &decision.plan_update {'),
    ('            !matches!(\n                b.kind,\n                BlockerKind::Authentication\n                    | BlockerKind::Captcha',
     '            !matches!(\n                b.kind,\n                BlockerKind::Authentication\n                    | BlockerKind::ComputerAccess\n                    | BlockerKind::Captcha'),
    ('            if world.resolve_blocker(&target) {\n                summary.resolved_blockers.push(target);\n            }',
     '            // Access to the computer is given by the user, not by the brain.\n            let access = world\n                .blockers\n                .iter()\n                .any(|b| b.id == target && b.kind == BlockerKind::ComputerAccess);\n            if access {\n                continue;\n            }\n            if world.resolve_blocker(&target) {\n                summary.resolved_blockers.push(target);\n            }'),
    ('    if let Some(complete_step) = &decision.complete_step {',
     '    if let Some(why) = &summary.computer_wanted {\n        world.push_feedback(format!(\n            "You asked for the computer ({why}). The user is asked now; go on with what can be done inside the project folder meanwhile."\n        ));\n    }\n\n    if let Some(complete_step) = &decision.complete_step {'),
])

edit('crates/teachflow-core/src/intent.rs', [
    ('    spec.prohibited_actions = prohibited;\n',
     '    spec.prohibited_actions = prohibited;\n\n    // Does it sound like the computer itself is needed? Only a hint: the\n    // engine asks the user before anything outside the project is touched.\n    if crate::desktop::wants_computer(raw) {\n        spec.unknowns.push(UnknownInfo::new(COMPUTER_QUESTION, true, false));\n    }\n'),
    ('/// Combine the deterministic baseline with the brain\'s analysis.',
     '/// Is "the computer itself is needed?" one of the open questions?\npub fn asks_for_computer(spec: &TaskSpec) -> bool {\n    spec.unknowns.iter().any(|u| u.question.starts_with(COMPUTER_QUESTION))\n}\n\n/// Start of the question that [`asks_for_computer`] looks for.\npub const COMPUTER_QUESTION: &str = "Needs the computer itself";\n\n/// Combine the deterministic baseline with the brain\'s analysis.'),
    ('    add_unique(&mut merged.preferences, &baseline.preferences);',
     '    // The host\'s own hint about the computer is not something the chat was\n    // asked; it stays only when it was in the baseline.\n    if !baseline.unknowns.iter().any(|u| u.question.starts_with(COMPUTER_QUESTION)) {\n        merged.unknowns.retain(|u| !u.question.starts_with(COMPUTER_QUESTION));\n    }\n    for unknown in &baseline.unknowns {\n        if unknown.question.starts_with(COMPUTER_QUESTION)\n            && !merged.unknowns.iter().any(|u| u.question.starts_with(COMPUTER_QUESTION))\n        {\n            merged.unknowns.push(unknown.clone());\n        }\n    }\n    add_unique(&mut merged.preferences, &baseline.preferences);'),
    ('        .map(|item| item.question)\n        .collect()\n}',
     '        .map(|item| item.question)\n        .filter(|q| !q.starts_with(COMPUTER_QUESTION))\n        .collect()\n}'),
])
print('ok')

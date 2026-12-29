//! Permission Engine — deterministic policy checked before every computer
//! action, independent of what the brain asks for.
//!
//! Three outcomes:
//!  - `Allow`: execute immediately.
//!  - `RequireApproval`: needs an explicit user approval (live in the UI).
//!  - `Deny`: never executed; the brain receives the reason as feedback.
//!
//! Safety principles:
//!  - Browser actions only touch tabs the user explicitly authorized, never
//!    the brain tab.
//!  - File and terminal actions are scoped to the workspace unless outside
//!    access was explicitly enabled (and even then require approval).
//!  - Password / OTP / secret fields and CAPTCHA / anti-bot challenges are
//!    user-handoff points; the agent never fills or solves them.
//!  - Prohibited actions from the task specification are enforced here.
//!  - Publication actions are bounded by a per-task budget and require approval.
//!  - Every terminal command is shown to the user first, unless they turned
//!    that off. The deny list below is a seat belt, not a sandbox: a shell has
//!    endless ways to spell the same command.
//!  - `.teachflow` inside the workspace holds the browser profile (and so the
//!    signed-in brain session); the agent cannot touch it.

use crate::types::*;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum PolicyDecision {
    Allow,
    RequireApproval { reason: String },
    Deny { reason: String },
}

impl PolicyDecision {
    pub fn is_allow(&self) -> bool {
        matches!(self, PolicyDecision::Allow)
    }
    pub fn is_deny(&self) -> bool {
        matches!(self, PolicyDecision::Deny { .. })
    }
    pub fn reason(&self) -> Option<&str> {
        match self {
            PolicyDecision::RequireApproval { reason } | PolicyDecision::Deny { reason } => {
                Some(reason)
            }
            PolicyDecision::Allow => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    #[error("path is empty or invalid")]
    Empty,
    #[error("path is outside the workspace: {0}")]
    OutsideWorkspace(String),
    #[error("path resolves outside the workspace through a link: {0}")]
    EscapesThroughLink(String),
    #[error("path escapes the workspace: {0}")]
    Escapes(String),
}

/// Pure lexical normalization (does not touch the filesystem).
pub fn lexical_normalize(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !result.pop() {
                    result.push("..");
                }
            }
            Component::RootDir | Component::Prefix(_) | Component::Normal(_) => {
                result.push(component.as_os_str());
            }
        }
    }
    if result.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        result
    }
}

fn canonical_workspace(workspace: &Path) -> PathBuf {
    std::fs::canonicalize(workspace).unwrap_or_else(|_| lexical_normalize(workspace))
}

/// Resolve an existing ancestor to catch symlinks that leave the workspace.
fn real_path_for(normalized: &Path) -> Result<PathBuf, PathError> {
    let mut probe = normalized.to_path_buf();
    let mut suffix: Vec<OsString> = Vec::new();
    loop {
        if std::fs::symlink_metadata(&probe).is_ok() {
            let canonical = std::fs::canonicalize(&probe)
                .map_err(|_| PathError::EscapesThroughLink(normalized.display().to_string()))?;
            let mut real = canonical;
            for part in suffix.into_iter().rev() {
                real.push(part);
            }
            return Ok(real);
        }
        match probe.file_name() {
            Some(name) => {
                suffix.push(name.to_os_string());
                if !probe.pop() {
                    return Err(PathError::Escapes(normalized.display().to_string()));
                }
            }
            None => return Err(PathError::Escapes(normalized.display().to_string())),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspacePath {
    /// Resolved real path inside the workspace.
    Inside(PathBuf),
    /// Resolved real path outside the workspace (only produced when
    /// `allow_outside` is true).
    Outside(PathBuf),
}

impl WorkspacePath {
    pub fn path(&self) -> &Path {
        match self {
            WorkspacePath::Inside(p) | WorkspacePath::Outside(p) => p,
        }
    }
    pub fn is_outside(&self) -> bool {
        matches!(self, WorkspacePath::Outside(_))
    }
}

/// Resolve `raw` against the workspace and enforce containment.
///
/// * Relative paths are resolved against the workspace root.
/// * `..` traversal and symlinks that escape the workspace are rejected.
/// * When `allow_outside` is false, absolute paths outside the workspace are
///   rejected with [`PathError::OutsideWorkspace`].
pub fn resolve_workspace_path(
    workspace: &Path,
    raw: &str,
    allow_outside: bool,
) -> Result<WorkspacePath, PathError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(PathError::Empty);
    }
    let ws = canonical_workspace(workspace);
    let candidate = Path::new(trimmed);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        ws.join(candidate)
    };
    let normalized = lexical_normalize(&joined);
    let lexical_inside = normalized.starts_with(&ws);
    if !lexical_inside && !allow_outside {
        return Err(PathError::OutsideWorkspace(trimmed.to_string()));
    }
    let real = real_path_for(&normalized)?;
    let real_inside = real.starts_with(&ws);
    if real_inside {
        return Ok(WorkspacePath::Inside(real));
    }
    if lexical_inside {
        // The lexical path looked contained, but a symlink points outside.
        return Err(PathError::EscapesThroughLink(trimmed.to_string()));
    }
    if allow_outside {
        Ok(WorkspacePath::Outside(real))
    } else {
        Err(PathError::OutsideWorkspace(trimmed.to_string()))
    }
}

/// True when `raw` resolves inside the workspace.
pub fn is_inside_workspace(workspace: &Path, raw: &str) -> bool {
    matches!(
        resolve_workspace_path(workspace, raw, false),
        Ok(WorkspacePath::Inside(_))
    )
}

/// Teachflow's own state inside the workspace: browser profile, checkpoints.
pub const STATE_DIR: &str = ".teachflow";

/// The folder of the saved sign-ins, next to Teachflow's other state.
pub const VAULT_DIR: &str = "vault";

/// True for paths inside a Teachflow state folder, wherever it is: the signed-in
/// browser profile belongs to one folder, and a project can lie above or next
/// to it. The saved sign-ins are private wherever they are. The workspace's
/// own screenshots are results the user and the agent may look at.
pub fn is_private_state(workspace: &Path, resolved: &Path) -> bool {
    let root = canonical_workspace(workspace);
    let inside = resolved.strip_prefix(&root).unwrap_or(resolved);
    let components: Vec<&std::ffi::OsStr> = resolved.components().map(|c| c.as_os_str()).collect();
    // `…/.teachflow/vault` anywhere: the saved sign-ins and their key.
    if components
        .windows(2)
        .any(|pair| pair[0] == STATE_DIR && pair[1] == VAULT_DIR)
    {
        return true;
    }
    match inside.components().position(|c| c.as_os_str() == STATE_DIR) {
        None => false,
        Some(0) => !resolved.starts_with(root.join(STATE_DIR).join("screenshots")),
        Some(_) => true,
    }
}

// ---------------------------------------------------------------------------
// Text classification
// ---------------------------------------------------------------------------

pub fn tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
        .map(|w| w.to_string())
        .collect()
}

fn has_token(toks: &[String], words: &[&str]) -> bool {
    toks.iter().any(|t| words.iter().any(|w| w == t))
}

const PUBLICATION_TOKENS: &[&str] = &[
    "publish",
    "publishing",
    "tweet",
    "repost",
    "comment",
    "reply",
    "share",
    "broadcast",
    "نشر",
    "انشر",
    "تغريدة",
    "تعليق",
    "رد",
    "شارك",
    "مشاركة",
    "ارسال",
    "أرسل",
    "إرسال",
    "publier",
    "envoyer",
    "partager",
    "commenter",
];

const SEND_COMPANIONS: &[&str] = &[
    "message", "email", "mail", "reply", "invite", "post", "tweet", "dm", "رسالة", "بريد", "إيميل",
    "دعوة", "منشور",
];

const SUBMIT_COMPANIONS: &[&str] = &["post", "publish", "tweet", "comment", "reply", "publication"];

/// Does this text describe a publication / send-to-others action?
fn is_publication_tokens(toks: &[String]) -> Option<String> {
    if let Some(hit) = toks.iter().find(|t| PUBLICATION_TOKENS.contains(&t.as_str())) {
        return Some(hit.clone());
    }
    if has_token(toks, &["post", "submit"]) {
        if has_token(toks, &["post"]) {
            return Some("post".to_string());
        }
        if has_token(toks, SUBMIT_COMPANIONS) {
            return Some("submit".to_string());
        }
    }
    if has_token(toks, &["send"]) && has_token(toks, SEND_COMPANIONS) {
        return Some("send".to_string());
    }
    None
}

const FINANCE_TOKENS: &[&str] = &[
    "buy", "buying", "purchase", "purchasing", "checkout", "pay", "payment", "paying",
    "paypal", "stripe", "billing", "اشتر", "اشتري", "شراء", "ادفع", "الدفع", "دفع",
    "acheter", "achat", "payer", "paiement", "commander", "donate",
];

const DESTRUCTIVE_TOKENS: &[&str] = &[
    "delete", "deleting", "remove", "removing", "trash", "erase", "destroy", "deactivate",
    "unsubscribe", "reset", "archive", "احذف", "حذف", "امسح", "مسح", "إزالة", "ازالة",
    "إلغاء", "الغاء", "إيقاف", "ايقاف", "supprimer", "effacer",
];

const ACCOUNT_TOKENS: &[&str] = &[
    "invite", "grant", "revoke", "transfer", "withdraw", "permission", "permissions", "role",
    "دعوة", "تحويل", "سحب", "صلاحية", "صلاحيات",
];

/// Words on a control that commit the user to something. They are matched on the
/// control itself, never on the brain's description of what it is doing.
const COMMIT_TOKENS: &[&str] = &[
    "subscribe", "confirm", "enroll", "enrol", "authorize", "authorise", "submit", "register",
    "upgrade", "اشترك", "اشتراك", "تأكيد", "أكد", "تاكيد", "اطلب", "احجز", "تبرع", "تسجيل",
    "أوافق", "اوافق", "موافقة", "confirmer", "valider", "réserver", "abonner", "inscrire",
];

/// The same idea for words that are harmless alone ("order" in "Sort order").
const COMMIT_PHRASES: &[&str] = &[
    "place order", "place your order", "place my order", "complete order", "complete your order",
    "order now", "book now", "reserve now", "apply now", "sign up", "start trial",
    "start free trial", "i agree", "i accept", "accept and", "agree and",
];

/// Labels of forms that only look something up.
const LOOKUP_TOKENS: &[&str] = &[
    "search", "find", "filter", "filters", "sort", "lookup", "بحث", "ابحث", "البحث",
    "تصفية", "فلترة", "ترتيب", "rechercher", "recherche", "chercher", "filtrer", "trier",
];

/// Added to an element's context by the page snapshot when clicking the
/// element submits a form that is not a search form.
pub const SUBMITS_FORM_MARK: &str = "submits a form";

fn commit_reason(control_text: &str) -> Option<String> {
    let toks = tokens(control_text);
    if let Some(hit) = toks.iter().find(|t| COMMIT_TOKENS.contains(&t.as_str())) {
        return Some(format!("control that commits you to something (\"{hit}\")"));
    }
    let joined = format!(" {} ", toks.join(" "));
    COMMIT_PHRASES
        .iter()
        .find(|p| joined.contains(&format!(" {p} ")))
        .map(|p| format!("control that commits you to something (\"{p}\")"))
}

fn is_lookup_control(element: &UIElement) -> bool {
    element.role == "searchbox"
        || element.input_type.as_deref() == Some("search")
        || has_token(
            &tokens(&format!(
                "{} {} {}",
                element.label,
                element.text,
                element.placeholder.as_deref().unwrap_or("")
            )),
            LOOKUP_TOKENS,
        )
}

/// Is this key press able to send a form or activate the focused control?
fn is_activation_key(key: &str) -> bool {
    let last = key.rsplit('+').next().unwrap_or("").trim().to_lowercase();
    matches!(last.as_str(), "" | "enter" | "return" | "space" | "spacebar")
}

/// The field or control the agent used last in this tab, which is the one a
/// key press goes to.
fn focused_element<'a>(world: &'a WorldState, tab_id: &str) -> Option<&'a UIElement> {
    let last = &world.execution.last_action.as_ref()?.action;
    if last.tab_id() != Some(tab_id) {
        return None;
    }
    let observation = world.last_observation.as_ref()?;
    if observation.tab_id != tab_id {
        return None;
    }
    observation.element(last.ref_id()?)
}

/// Text of the UI control targeted by an action (never includes typed text).
fn element_text_for_policy(action: &ComputerAction, world: &WorldState) -> String {
    let Some(tab_id) = action.tab_id() else {
        return action.tool_name().to_string();
    };
    let Some(ref_id) = action.ref_id() else {
        return action.tool_name().to_string();
    };
    let Some(observation) = world.last_observation.as_ref() else {
        return action.tool_name().to_string();
    };
    if observation.tab_id != tab_id {
        return action.tool_name().to_string();
    }
    match observation.element(ref_id) {
        Some(element) => format!(
            "{} {} {} {}",
            element.label,
            element.text,
            element.placeholder.clone().unwrap_or_default(),
            element.context.clone().unwrap_or_default()
        ),
        None => action.tool_name().to_string(),
    }
}

fn policy_text(action: &ComputerAction, world: &WorldState, purpose: &str) -> String {
    let mut text = purpose.to_string();
    match action {
        ComputerAction::TerminalExec { command, .. }
        | ComputerAction::TerminalSpawn { command, .. } => {
            text.push(' ');
            text.push_str(command);
        }
        ComputerAction::ReadFile { path }
        | ComputerAction::WriteFile { path, .. }
        | ComputerAction::EditFile { path, .. } => {
            text.push(' ');
            text.push_str(path);
        }
        _ => {
            text.push(' ');
            text.push_str(&element_text_for_policy(action, world));
        }
    }
    text
}

/// Detect CAPTCHA / anti-bot / Cloudflare challenge surfaces in a control's
/// text or context. These are always user-handoff points.
pub fn is_security_challenge_text(text: &str) -> bool {
    let lower = text.to_lowercase();
    const MARKERS: &[&str] = &[
        "captcha",
        "recaptcha",
        "hcaptcha",
        "turnstile",
        "cloudflare",
        "verify you are human",
        "verify you are a human",
        "i'm not a robot",
        "i am not a robot",
        "checking your browser",
        "cf-challenge",
        "challenge-platform",
        "are you a robot",
        "أنا لست روبوت",
        "لست روبوت",
        "تحقق من أنك بشري",
        "التحقق البشري",
    ];
    MARKERS.iter().any(|m| lower.contains(m))
}

/// Explain why an action counts as a publication, if it does.
pub fn publication_reason(
    action: &ComputerAction,
    world: &WorldState,
    purpose: &str,
) -> Option<String> {
    match action {
        ComputerAction::Click { .. }
        | ComputerAction::DoubleClick { .. }
        | ComputerAction::Press { .. }
        | ComputerAction::Download { .. }
        | ComputerAction::SelectOption { .. } => {}
        _ => return None,
    }
    let toks = tokens(&policy_text(action, world, purpose));
    is_publication_tokens(&toks).map(|hit| format!("publication-like action (matched \"{hit}\")"))
}

pub fn is_publication(action: &ComputerAction, world: &WorldState, purpose: &str) -> bool {
    publication_reason(action, world, purpose).is_some()
}

fn prohibited_reason(action: &ComputerAction, world: &WorldState, purpose: &str) -> Option<String> {
    let prohibited: Vec<String> = world
        .spec
        .prohibited_actions
        .iter()
        .map(|p| p.to_lowercase())
        .collect();
    if prohibited.is_empty() {
        return None;
    }
    let text = policy_text(action, world, purpose);
    let toks = tokens(&text);
    let purchase_blocked = prohibited.iter().any(|p| matches!(p.as_str(), "purchase" | "payment" | "buy" | "checkout"));
    if purchase_blocked && has_token(&toks, FINANCE_TOKENS) {
        return Some(
            "the task specification prohibits purchase/payment actions, and the target looks financial"
                .to_string(),
        );
    }
    let delete_blocked = prohibited.iter().any(|p| matches!(p.as_str(), "delete" | "remove"));
    if delete_blocked && has_token(&toks, DESTRUCTIVE_TOKENS) {
        return Some(
            "the task specification prohibits deletion, and the target looks destructive"
                .to_string(),
        );
    }
    let publish_blocked = prohibited
        .iter()
        .any(|p| matches!(p.as_str(), "publish" | "send" | "post" | "share"));
    if publish_blocked && is_publication_tokens(&toks).is_some() {
        return Some(
            "the task specification prohibits publishing/sending, and the target looks like a publication or send action"
                .to_string(),
        );
    }
    None
}

fn risky_reason(text: &str) -> Option<String> {
    let toks = tokens(text);
    if has_token(&toks, FINANCE_TOKENS) {
        return Some("financial or purchase-like control".to_string());
    }
    if has_token(&toks, DESTRUCTIVE_TOKENS) {
        return Some("destructive control (delete/remove/reset/archive)".to_string());
    }
    if has_token(&toks, ACCOUNT_TOKENS) {
        return Some("access, sharing or account permissions control".to_string());
    }
    // "cancel" alone is usually a harmless dialog dismissal; only sensitive
    // when cancelling an order/subscription/account/booking.
    if toks.iter().any(|t| t == "cancel")
        && has_token(&toks, &["subscription", "order", "account", "booking", "membership", "plan", "اشتراك", "طلب", "حساب", "حجز"])
    {
        return Some("cancellation of a commitment".to_string());
    }
    None
}

/// Whether executing this action can change environment or persistent state.
pub fn action_is_mutating(action: &ComputerAction) -> bool {
    !matches!(
        action,
        ComputerAction::Observe { .. }
            | ComputerAction::ListTabs
            | ComputerAction::ExtractText { .. }
            | ComputerAction::Screenshot { .. }
            | ComputerAction::Wait { .. }
            | ComputerAction::Scroll { .. }
            | ComputerAction::Hover { .. }
            | ComputerAction::ReadFile { .. }
            | ComputerAction::ListFiles
            | ComputerAction::SearchFiles { .. }
            | ComputerAction::ListDir { .. }
            | ComputerAction::TerminalRead { .. }
            | ComputerAction::TerminalListJobs
            | ComputerAction::AskUser { .. }
            | ComputerAction::Finish { .. }
            | ComputerAction::ObserveScreen
            | ComputerAction::SignIn { .. }
            | ComputerAction::SignUp { .. }
    )
}

fn app_args(action: &ComputerAction) -> String {
    match action {
        ComputerAction::LaunchApp { args, .. } => args.join(" "),
        _ => String::new(),
    }
}

/// Is this plainly the name of a program, rather than a command line?
pub fn is_program(command: &str) -> bool {
    let name = command.trim();
    !name.is_empty()
        && name.len() <= 80
        && !name.contains(['/', '\\', ';', '|', '&', '$', '`', '>', '<', '\n', '"', '\'', '(', ')'])
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+' | ' '))
}

pub fn desktop_tool(action: &ComputerAction) -> Option<DesktopTool> {
    match action {
        ComputerAction::ObserveScreen => Some(DesktopTool::ObserveScreen),
        ComputerAction::ClickAt { .. } => Some(DesktopTool::ClickAt),
        ComputerAction::TypeOnScreen { .. } => Some(DesktopTool::TypeOnScreen),
        ComputerAction::PressOnScreen { .. } => Some(DesktopTool::PressOnScreen),
        ComputerAction::LaunchApp { .. } => Some(DesktopTool::LaunchApp),
        _ => None,
    }
}

/// The words of a step on the screen, for sentences like "click on the screen".
pub fn desktop_words(tool: DesktopTool) -> &'static str {
    match tool {
        DesktopTool::ObserveScreen => "looking at the screen",
        DesktopTool::ClickAt => "a click",
        DesktopTool::TypeOnScreen => "typing",
        DesktopTool::PressOnScreen => "a key press",
        DesktopTool::LaunchApp => "starting a program",
    }
}

pub fn tab_authorized(permissions: &PermissionState, tab_id: &str) -> bool {
    permissions
        .tab(tab_id)
        .map(|tab| tab.authorized && !tab.is_brain_tab)
        .unwrap_or(false)
}

fn tab_denial(permissions: &PermissionState, tab_id: &str) -> Option<String> {
    match permissions.tab(tab_id) {
        None => Some(format!(
            "tab '{tab_id}' is not authorized for this task (authorize it or open a new tab first)"
        )),
        Some(tab) if tab.is_brain_tab => Some(format!(
            "tab '{tab_id}' is the brain's own conversation tab and is off-limits"
        )),
        Some(tab) if !tab.authorized => Some(format!("tab '{tab_id}' is not authorized")),
        Some(_) => None,
    }
}

const DANGEROUS_TERMINAL: &[&str] = &[
    "rm -rf /",
    "rm -fr /",
    "rm -rf /*",
    "rm -rf ~",
    "rm -rf $home",
    "sudo ",
    "mkfs",
    "dd if=",
    ":(){",
    "shutdown",
    "reboot",
    "poweroff",
    "chmod -r 777 /",
    "chmod 777 /",
    "> /dev/sd",
    ">/dev/sd",
    "> /etc/",
    ">/etc/",
    "| sh",
    "| bash",
    "| zsh",
    "base64 -d |",
    "nc -e",
    "netcat -e",
    "curl | sh",
    "wget -o- | sh",
];

const APPROVAL_TERMINAL: &[(&str, &str)] = &[
    ("rm -rf", "recursive deletion inside the workspace"),
    ("rm -fr", "recursive deletion inside the workspace"),
    ("git push", "pushing to a remote repository"),
    ("git reset --hard", "discarding local changes"),
    ("git clean -fd", "removing untracked files"),
    ("npm publish", "publishing a package"),
    ("cargo publish", "publishing a crate"),
    ("pip install", "installing packages from the network"),
    ("npm install", "installing packages from the network"),
    ("pnpm add", "installing packages from the network"),
    ("yarn add", "installing packages from the network"),
    ("apt-get", "system package management"),
    ("apt ", "system package management"),
    ("curl ", "network download"),
    ("wget ", "network download"),
    ("ssh ", "remote shell access"),
    ("scp ", "remote file transfer"),
    ("docker ", "container management"),
    ("kill -9", "force-killing a process"),
];

/// Does a command mention something private of Teachflow's, or leave the project?
fn command_reaches_outside(command: &str, workspace: &Path) -> bool {
    if command.contains("~/") || command.contains("$HOME") || command.contains("$home") {
        return true;
    }
    command.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ';' | '|' | '&' | '=' | '<' | '>' | '(' | ')' | ',')).any(|word| {
        let word = word.trim_end_matches('/');
        word.starts_with('/') && !word.starts_with("/dev/null") && !Path::new(word).starts_with(workspace)
    })
}

fn mentions_private(command: &str, permissions: &PermissionState) -> bool {
    let lower = command.to_lowercase();
    if lower.contains(&format!("{STATE_DIR}/{VAULT_DIR}")) || lower.contains(&format!("{STATE_DIR} {VAULT_DIR}")) {
        return true;
    }
    let spaced = lower.replace(['\\', '/'], " ");
    if spaced.split_whitespace().collect::<Vec<_>>().windows(2).any(|p| p[0] == STATE_DIR && p[1] == VAULT_DIR) {
        return true;
    }
    permissions.private_paths.iter().any(|dir| {
        let text = dir.to_string_lossy().to_lowercase();
        !text.is_empty() && lower.contains(text.trim_end_matches('/'))
    })
}

fn terminal_policy(
    command: &str,
    mut allow_outside_requested: bool,
    permissions: &PermissionState,
    workspace: &Path,
    b: &mut PolicyBuilder,
) {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        b.deny("terminal command is empty");
        return;
    }
    let normalized: String = trimmed
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    for pattern in DANGEROUS_TERMINAL {
        if normalized.contains(pattern) {
            b.deny(format!(
                "terminal command matches a forbidden destructive or privilege-escalation pattern ('{pattern}')"
            ));
            return;
        }
    }
    if mentions_private(trimmed, permissions) {
        b.deny("this command names Teachflow's own data (saved sign-ins or the browser profile); the agent may never touch it");
        return;
    }
    if !allow_outside_requested && command_reaches_outside(trimmed, workspace) {
        allow_outside_requested = true;
    }
    for (pattern, why) in APPROVAL_TERMINAL {
        if normalized.contains(pattern) {
            b.needs_approval(format!("terminal command needs approval: {why}"));
        }
    }
    if !permissions.auto_approve_terminal {
        b.needs_approval("runs a terminal command on your computer");
    }
    if allow_outside_requested && !permissions.may_use_computer() {
        if permissions.allow_outside_workspace {
            b.needs_approval("running a terminal command outside the workspace");
        } else {
            b.deny("running outside the workspace is not permitted for this task; set needs_computer to ask the user for the computer");
        }
    }
}

struct PolicyBuilder {
    reasons: Vec<String>,
    deny: Option<String>,
}

impl PolicyBuilder {
    fn new() -> Self {
        Self {
            reasons: Vec::new(),
            deny: None,
        }
    }
    fn deny(&mut self, reason: impl Into<String>) {
        if self.deny.is_none() {
            self.deny = Some(reason.into());
        }
    }
    fn needs_approval(&mut self, reason: impl Into<String>) {
        let reason = reason.into();
        if !self.reasons.contains(&reason) {
            self.reasons.push(reason);
        }
    }
    fn finish(self) -> PolicyDecision {
        if let Some(reason) = self.deny {
            PolicyDecision::Deny { reason }
        } else if !self.reasons.is_empty() {
            PolicyDecision::RequireApproval {
                reason: self.reasons.join("; "),
            }
        } else {
            PolicyDecision::Allow
        }
    }
}

fn check_ref_target(
    action: &ComputerAction,
    world: &WorldState,
    b: &mut PolicyBuilder,
) -> Option<UIElement> {
    let (Some(tab_id), Some(ref_id)) = (action.tab_id(), action.ref_id()) else {
        return None;
    };
    let observation = world.last_observation.as_ref()?;
    if observation.tab_id != tab_id {
        return None;
    }
    let Some(element) = observation.element(ref_id) else {
        b.deny(format!(
            "ref '{ref_id}' is not present in the current observation of tab '{tab_id}'. Observe again before acting."
        ));
        return None;
    };
    if !element.visible {
        b.deny(format!("ref '{ref_id}' is not visible in the current observation"));
    } else if !element.enabled {
        b.deny(format!("ref '{ref_id}' is disabled"));
    }
    if element.secret || is_secret_field(element) {
        if matches!(action, ComputerAction::TypeText { .. } | ComputerAction::SelectOption { .. }) {
            b.deny(format!(
                "ref '{ref_id}' is a secret/OTP field; the user must fill it manually (for a login use sign_in, which asks them)"
            ));
        }
    }
    if matches!(action, ComputerAction::TypeText { .. }) && element.readonly {
        b.deny(format!("ref '{ref_id}' is read-only"));
    }
    let target_text = format!(
        "{} {} {} {} {}",
        element.label,
        element.text,
        element.placeholder.clone().unwrap_or_default(),
        element.context.clone().unwrap_or_default(),
        action.tool_name()
    );
    if is_security_challenge_text(&target_text) || element.secret && is_challenge_element(element) {
        b.deny(
            "CAPTCHA / anti-bot challenge controls are user-handoff points and cannot be interacted with automatically",
        );
    }
    Some(element.clone())
}

/// A form nobody recognised may still send, order or sign something.
fn gate_form_submit(element: Option<&UIElement>, b: &mut PolicyBuilder) {
    let Some(element) = element else { return };
    if submits_a_login(element) {
        return;
    }
    let submits = element
        .context
        .as_deref()
        .map(|c| c.contains(SUBMITS_FORM_MARK))
        .unwrap_or(false);
    if submits && !is_lookup_control(element) {
        b.needs_approval(format!("\"{}\" submits a form", element.display_name()));
    }
}

/// The "Log in" or "Create account" button of a login form. Sending a form the
/// user asked to sign in to is part of the sign-in; the engine asks about the
/// sign-in itself.
pub fn submits_a_login(element: &UIElement) -> bool {
    let submits = element
        .context
        .as_deref()
        .map(|c| c.contains(SUBMITS_FORM_MARK))
        .unwrap_or(false);
    let label = format!("{} {}", element.label, element.text);
    submits && crate::credentials::is_auth_control(&label)
}

/// The site of a tab as the last observation saw it.
fn tab_origin(world: &WorldState, tab_id: &str) -> String {
    world
        .environment
        .tabs
        .iter()
        .find(|t| t.id == tab_id)
        .map(|t| origin_of(&t.url))
        .filter(|o| !o.is_empty())
        .or_else(|| {
            world
                .last_observation
                .as_ref()
                .filter(|o| o.tab_id == tab_id)
                .map(|o| origin_of(&o.url))
        })
        .unwrap_or_default()
}

/// Pressing Enter or typing into a page the user let the agent sign in to.
fn typing_is_agreed(permissions: &PermissionState, world: &WorldState, tab_id: &str) -> bool {
    let origin = tab_origin(world, tab_id);
    permissions
        .tab(tab_id)
        .map(|t| !origin.is_empty() && t.typed_origins.contains(&origin))
        .unwrap_or(false)
}

pub fn is_secret_field(element: &UIElement) -> bool {
    if element.secret {
        return true;
    }
    let input_type = element.input_type.as_deref().unwrap_or("").to_lowercase();
    if input_type == "password" {
        return true;
    }
    let hay = format!(
        "{} {} {} {}",
        element.label.to_lowercase(),
        element.placeholder.clone().unwrap_or_default().to_lowercase(),
        element.context.clone().unwrap_or_default().to_lowercase(),
        element
            .value
            .clone()
            .unwrap_or_default()
            .chars()
            .take(0)
            .collect::<String>()
    );
    const MARKERS: &[&str] = &[
        "password",
        "passcode",
        "one-time",
        "one time code",
        "otp",
        "2fa",
        "verification code",
        "security code",
        "cvv",
        "cvc",
        "card number",
        "credit card",
        "كلمة المرور",
        "كلمة السر",
        "رمز التحقق",
        "رمز الدخول",
        "رمز التحقق الثنائي",
    ];
    MARKERS.iter().any(|m| hay.contains(m))
}

fn is_challenge_element(element: &UIElement) -> bool {
    let hay = format!(
        "{} {} {} {} {}",
        element.id,
        element.label,
        element.text,
        element.context.clone().unwrap_or_default(),
        element.placeholder.clone().unwrap_or_default()
    )
    .to_lowercase();
    is_security_challenge_text(&hay)
        || hay.contains("cf-turnstile")
        || hay.contains("g-recaptcha")
        || hay.contains("h-captcha")
        || hay.contains("challenges.cloudflare.com")
}

/// Resolve a path for a file action, refusing Teachflow's own state folder.
fn resolve_for_agent(
    workspace: &Path,
    path: &str,
    allow_outside: bool,
) -> Result<WorkspacePath, String> {
    resolve_for_agent_with(workspace, path, allow_outside, &[])
}

/// `private` are more folders that hold Teachflow's own data (the app's home
/// folder, which can lie anywhere when the agent works on the whole computer).
pub fn resolve_for_agent_with(
    workspace: &Path,
    path: &str,
    allow_outside: bool,
    private: &[PathBuf],
) -> Result<WorkspacePath, String> {
    let resolved = resolve_workspace_path(workspace, path, allow_outside).map_err(|e| e.to_string())?;
    if private.iter().any(|dir| resolved.path().starts_with(dir)) {
        return Err("this folder holds Teachflow's own data, including saved sign-ins and the signed-in browser profile".to_string());
    }
    if is_private_state(workspace, resolved.path()) {
        return Err(format!(
            "{STATE_DIR} holds Teachflow's own data, including the signed-in browser profile"
        ));
    }
    Ok(resolved)
}

/// Main entry point: check an action against the permission policy.
pub fn check_action(
    action: &ComputerAction,
    permissions: &PermissionState,
    world: &WorldState,
    workspace: &Path,
    purpose: &str,
) -> PolicyDecision {
    let mut b = PolicyBuilder::new();

    if matches!(action, ComputerAction::Finish { .. }) {
        return PolicyDecision::Allow;
    }
    if matches!(action, ComputerAction::AskUser { .. }) {
        return PolicyDecision::Allow;
    }
    if permissions.total_actions >= permissions.max_actions {
        return PolicyDecision::Deny {
            reason: format!(
                "action budget exhausted ({} actions executed, maximum {})",
                permissions.total_actions, permissions.max_actions
            ),
        };
    }

    // Tab authorization (brain tab is never touchable).
    if let Some(tab_id) = action.tab_id() {
        if let Some(reason) = tab_denial(permissions, tab_id) {
            b.deny(reason);
        }
    }

    // Review mode gates every mutation.
    if permissions.approval_mode == ApprovalMode::Review && action_is_mutating(action) {
        b.needs_approval("review mode requires approval for mutating actions");
    }

    // Prohibitions from the task specification.
    if let Some(reason) = prohibited_reason(action, world, purpose) {
        b.deny(reason);
    }

    // Publication budget + approval.
    let publication = publication_reason(action, world, purpose);
    if let Some(reason) = &publication {
        if permissions.publications_remaining() == 0 {
            b.deny(format!(
                "{reason}, but the publication budget is exhausted ({}/{})",
                permissions.publications_used, permissions.publication_budget
            ));
        } else {
            b.needs_approval(format!(
                "{reason}; publication budget remaining: {}",
                permissions.publications_remaining()
            ));
        }
    }

    match action {
        ComputerAction::Finish { .. } | ComputerAction::AskUser { .. } => {}
        ComputerAction::ListTabs
        | ComputerAction::ListFiles
        | ComputerAction::TerminalListJobs
        | ComputerAction::Wait { .. } => {}

        ComputerAction::Observe { tab_id, .. } => {
            if let Some(tab_id) = tab_id {
                if let Some(reason) = tab_denial(permissions, tab_id) {
                    b.deny(reason);
                }
            }
        }
        ComputerAction::Screenshot { tab_id } | ComputerAction::ExtractText { tab_id, .. } => {
            if let Some(reason) = tab_denial(permissions, tab_id) {
                b.deny(reason);
            }
        }

        ComputerAction::Navigate { tab_id, url } => {
            if let Some(reason) = tab_denial(permissions, tab_id) {
                b.deny(reason);
            }
            let parsed = url::Url::parse(url);
            match parsed {
                Ok(u) if matches!(u.scheme(), "http" | "https") => {
                    let origin = u.origin().ascii_serialization();
                    let allowed = permissions
                        .tab(tab_id)
                        .map(|t| t.origins.iter().any(|o| o == &origin))
                        .unwrap_or(false)
                        || permissions.knows_origin(&origin)
                        || (permissions.allow_browsing
                            && permissions.approval_mode == ApprovalMode::Automatic);
                    if !allowed {
                        b.needs_approval(format!("navigating to a new origin ({origin})"));
                    }
                }
                _ => b.deny(format!(
                    "URL is not an allowed http(s) address: {url}"
                )),
            }
        }
        ComputerAction::OpenTab { url, .. } => {
            match url::Url::parse(url) {
                Ok(u) if matches!(u.scheme(), "http" | "https") => {
                    let origin = u.origin().ascii_serialization();
                    if !permissions.knows_origin(&origin)
                        && !(permissions.allow_browsing
                            && permissions.approval_mode == ApprovalMode::Automatic)
                    {
                        b.needs_approval(format!("opening a new site ({origin})"));
                    }
                }
                Ok(u) if u.as_str() == "about:blank" => {}
                _ => b.deny(format!(
                    "new tabs may only open http(s) URLs or about:blank: {url}"
                )),
            }
        }
        ComputerAction::CloseTab { tab_id } => {
            if let Some(reason) = tab_denial(permissions, tab_id) {
                b.deny(reason);
            }
        }

        ComputerAction::Click { .. } => {
            let element = check_ref_target(action, world, &mut b);
            gate_form_submit(element.as_ref(), &mut b);
        }
        ComputerAction::DoubleClick { .. } => {
            let element = check_ref_target(action, world, &mut b);
            gate_form_submit(element.as_ref(), &mut b);
        }
        ComputerAction::Hover { tab_id, .. } => {
            if let Some(reason) = tab_denial(permissions, tab_id) {
                b.deny(reason);
            }
            check_ref_target(action, world, &mut b);
        }
        ComputerAction::TypeText { tab_id, .. } => {
            if let Some(reason) = tab_denial(permissions, tab_id) {
                b.deny(reason);
            }
            check_ref_target(action, world, &mut b);
        }
        ComputerAction::Press { tab_id, key } => {
            if let Some(reason) = tab_denial(permissions, tab_id) {
                b.deny(reason);
            }
            if is_activation_key(key) {
                match focused_element(world, tab_id) {
                    Some(element) if is_lookup_control(element) => {}
                    Some(element)
                        if typing_is_agreed(permissions, world, tab_id)
                            || submits_a_login(element) => {}
                    Some(element) => b.needs_approval(format!(
                        "pressing {key} may submit \"{}\"",
                        element.display_name()
                    )),
                    None => b.needs_approval(format!(
                        "pressing {key} activates whatever is focused, and that is not known"
                    )),
                }
            }
        }
        ComputerAction::Scroll { tab_id, .. } => {
            if let Some(reason) = tab_denial(permissions, tab_id) {
                b.deny(reason);
            }
            if let Some(ref_id) = action.ref_id() {
                if let Some(observation) = world.last_observation.as_ref() {
                    if observation.tab_id == *tab_id && observation.element(ref_id).is_none() {
                        b.deny(format!(
                            "scroll target ref '{ref_id}' is not present in the current observation"
                        ));
                    }
                }
            }
        }
        ComputerAction::SelectOption { .. } => {
            check_ref_target(action, world, &mut b);
        }
        ComputerAction::UploadFile { path, .. } => {
            check_ref_target(action, world, &mut b);
            match resolve_for_agent_with(workspace, path, permissions.allow_outside_workspace, &permissions.private_paths) {
                Ok(WorkspacePath::Inside(real)) => {
                    if !real.is_file() {
                        b.deny(format!("upload file does not exist: {}", real.display()));
                    }
                }
                Ok(WorkspacePath::Outside(real)) => {
                    if real.is_file() {
                        b.needs_approval(format!(
                            "uploading a file from outside the workspace ({})",
                            real.display()
                        ));
                    } else {
                        b.deny(format!("upload file does not exist: {}", real.display()));
                    }
                }
                Err(err) => b.deny(format!("upload path rejected: {err}")),
            }
        }
        ComputerAction::Download { filename, .. } => {
            let element = check_ref_target(action, world, &mut b);
            gate_form_submit(element.as_ref(), &mut b);
            if let Some(name) = filename {
                let n = name.trim();
                if n.is_empty()
                    || n.contains('/')
                    || n.contains('\\')
                    || n.contains("..")
                    || n.starts_with('~')
                {
                    b.deny("download filename must be a simple file name without directories");
                }
            }
        }

        ComputerAction::SearchFiles { path: None, .. } => {}
        ComputerAction::ListDir { path: None } => {}
        ComputerAction::ListDir { path: Some(path) } => {
            match resolve_for_agent_with(workspace, path, permissions.allow_outside_workspace, &permissions.private_paths) {
                Ok(WorkspacePath::Inside(_)) => {}
                Ok(WorkspacePath::Outside(real)) => {
                    if !permissions.may_use_computer() {
                        b.needs_approval(format!("looking into a folder outside the project ({})", real.display()));
                    }
                }
                Err(err) => b.deny(format!("folder rejected: {err}")),
            }
        }
        ComputerAction::CopyFile { from, to } | ComputerAction::MoveFile { from, to } => {
            for path in [from, to] {
                match resolve_for_agent_with(workspace, path, permissions.allow_outside_workspace, &permissions.private_paths) {
                    Ok(WorkspacePath::Inside(_)) => {}
                    Ok(WorkspacePath::Outside(real)) => {
                        if !permissions.may_use_computer() {
                            b.needs_approval(format!("{} {} outside the project ({})", action.tool_name(), path, real.display()));
                        }
                    }
                    Err(err) => b.deny(format!("path rejected: {err}")),
                }
            }
            if matches!(action, ComputerAction::MoveFile { .. }) && !permissions.may_use_computer() {
                // Moving changes things elsewhere in the project than the file itself.
                let inside = [from, to].iter().all(|p| is_inside_workspace(workspace, p));
                if !inside {
                    b.needs_approval("moving something in or out of the project");
                }
            }
        }
        ComputerAction::DeletePath { path } => {
            match resolve_for_agent_with(workspace, path, permissions.allow_outside_workspace, &permissions.private_paths) {
                Ok(WorkspacePath::Inside(real)) => {
                    if real == canonical_workspace(workspace) || real.parent().is_none() {
                        b.deny("the project folder itself cannot be deleted");
                    }
                }
                Ok(WorkspacePath::Outside(real)) => {
                    if !permissions.may_use_computer() {
                        b.needs_approval(format!("deleting {} outside the project", real.display()));
                    }
                }
                Err(err) => b.deny(format!("path rejected: {err}")),
            }
            // It goes to a wastebasket, so it can be undone, but it is still a
            // deletion.
            b.needs_approval(format!("moving {path} to the wastebasket"));
        }
        ComputerAction::ReadFile { path }
        | ComputerAction::SearchFiles { path: Some(path), .. } => {
            match resolve_for_agent_with(workspace, path, permissions.allow_outside_workspace, &permissions.private_paths) {
                Ok(WorkspacePath::Inside(_)) => {}
                Ok(WorkspacePath::Outside(real)) => {
                    b.needs_approval(format!("reading a file outside the workspace ({})", real.display()));
                }
                Err(err) => b.deny(format!("read path rejected: {err}")),
            }
        }
        ComputerAction::WriteFile { path, .. } | ComputerAction::EditFile { path, .. } => {
            match resolve_for_agent_with(workspace, path, permissions.allow_outside_workspace, &permissions.private_paths) {
                Ok(WorkspacePath::Inside(_)) => {}
                Ok(WorkspacePath::Outside(real)) => {
                    b.needs_approval(format!("writing a file outside the workspace ({})", real.display()));
                }
                Err(err) => b.deny(format!("write path rejected: {err}")),
            }
        }
        ComputerAction::TerminalExec {
            command,
            allow_outside_workspace,
            ..
        }
        | ComputerAction::TerminalSpawn {
            command,
            allow_outside_workspace,
        } => {
            terminal_policy(
                command,
                allow_outside_workspace.unwrap_or(false),
                permissions,
                workspace,
                &mut b,
            );
        }
        // Input to a running shell is a command by another name.
        ComputerAction::TerminalWrite { text, .. } => {
            terminal_policy(text, false, permissions, workspace, &mut b);
        }
        ComputerAction::TerminalRead { .. } | ComputerAction::TerminalKill { .. } => {}

        ComputerAction::SignIn { tab_id, .. } | ComputerAction::SignUp { tab_id } => {
            if let Some(reason) = tab_denial(permissions, tab_id) {
                b.deny(reason);
            }
            if !permissions.allow_sign_in {
                b.deny(
                    "signing in is not allowed in this task; the user has to approve it first (the engine asks for it)",
                );
            }
        }
        ComputerAction::ObserveScreen => {
            if !permissions.may_use_computer() {
                b.needs_approval("looking at the screen of this computer");
            }
            if !permissions.allow_outside_workspace && !permissions.may_use_computer() {
                b.deny("the task works in the project folder only; set needs_computer to ask the user for the computer");
            }
        }
        ComputerAction::LaunchApp { command, .. } => {
            let name = command.trim();
            if name.is_empty() {
                b.deny("no program was named");
            } else if is_program(command) && !permissions.may_use_computer() {
                b.deny(format!(
                    "starting {name} needs the computer, not just the project folder; set needs_computer to ask the user for it"
                ));
            } else if !is_program(command) {
                // Anything that is not plainly a program is a command.
                terminal_policy(
                    &format!("{command} {}", app_args(action)),
                    false,
                    permissions,
                    workspace,
                    &mut b,
                );
            }
        }
        ComputerAction::ClickAt { .. }
        | ComputerAction::TypeOnScreen { .. }
        | ComputerAction::PressOnScreen { .. } => {
            let tool = desktop_tool(action);
            if !permissions.may_use_computer() {
                b.deny("working on the screen needs the computer, not just the project folder; set needs_computer to ask the user for it");
            } else if let Some(tool) = tool {
                if !permissions.desktop_grants.contains(&tool) {
                    b.needs_approval(format!("{} on the screen of this computer", desktop_words(tool)));
                }
            }
        }
    }

    // Risky UI controls require approval unless already denied.
    if b.deny.is_none() {
        let is_ui_action = matches!(
            action,
            ComputerAction::Click { .. }
                | ComputerAction::DoubleClick { .. }
                | ComputerAction::Press { .. }
                | ComputerAction::Download { .. }
                | ComputerAction::SelectOption { .. }
        );
        if is_ui_action {
            let text = policy_text(action, world, purpose);
            // Be conservative near sensitive controls: an unnecessary approval
            // is cheap, an unintended purchase or deletion is not.
            if let Some(why) = risky_reason(&text) {
                b.needs_approval(why);
            }
            if let Some(why) = commit_reason(&element_text_for_policy(action, world)) {
                b.needs_approval(why);
            }
        }
    }

    b.finish()
}

/// Human-readable capability list for the current environment.
pub fn discover_capabilities(
    permissions: &PermissionState,
    observation: Option<&Observation>,
) -> Vec<Capability> {
    let mut caps = Vec::new();
    caps.push(Capability {
        id: "browser.navigate".into(),
        name: "Navigate authorized tabs".into(),
        description: "Open http(s) pages in authorized tabs; new origins need approval.".into(),
        category: "browser".into(),
        risk: RiskLevel::Routine,
        target_ref: None,
    });
    caps.push(Capability {
        id: "browser.interact".into(),
        name: "Interact with visible controls".into(),
        description: "Click, type, select, scroll and upload inside authorized tabs (no secret fields, no CAPTCHA).".into(),
        category: "browser".into(),
        risk: RiskLevel::Routine,
        target_ref: None,
    });
    caps.push(Capability {
        id: "files.workspace".into(),
        name: "Workspace files".into(),
        description: "List, read and write files inside the workspace directory.".into(),
        category: "files".into(),
        risk: RiskLevel::Routine,
        target_ref: None,
    });
    caps.push(Capability {
        id: "terminal.workspace".into(),
        name: "Workspace terminal".into(),
        description: "Run commands in the workspace with a timeout. The user approves each command unless they turned that off.".into(),
        category: "terminal".into(),
        risk: RiskLevel::Sensitive,
        target_ref: None,
    });
    if permissions.may_use_computer() {
        caps.push(Capability {
            id: "computer.screen".into(),
            name: "The screen and programs of this computer".into(),
            description: "observe_screen, click_at, type_on_screen, press_on_screen and launch_app on Teachflow's own screen; files outside the project.".into(),
            category: "computer".into(),
            risk: RiskLevel::Sensitive,
            target_ref: None,
        });
    } else {
        caps.push(Capability {
            id: "computer.request".into(),
            name: "Ask for the computer".into(),
            description: "Set needs_computer to true in the decision when the task needs programs, the screen or files outside the project. The user is asked once.".into(),
            category: "computer".into(),
            risk: RiskLevel::Sensitive,
            target_ref: None,
        });
    }
    if permissions.publications_remaining() > 0 {
        caps.push(Capability {
            id: "browser.publish".into(),
            name: "Publish (approval required)".into(),
            description: format!(
                "Publication-like actions need user approval; budget remaining: {}.",
                permissions.publications_remaining()
            ),
            category: "browser".into(),
            risk: RiskLevel::Sensitive,
            target_ref: None,
        });
    }
    if let Some(obs) = observation {
        let mut seen = std::collections::BTreeSet::new();
        for element in &obs.elements {
            if !element.visible || !element.enabled || element.secret {
                continue;
            }
            if is_challenge_element(element) {
                continue;
            }
            let cap_id = match element.role.as_str() {
                "textbox" | "searchbox" => "ui.input",
                "button" => "ui.button",
                "link" => "ui.link",
                "combobox" | "option" => "ui.select",
                "checkbox" | "radio" | "switch" => "ui.toggle",
                "file" => "ui.upload",
                "tab" => "ui.tab",
                "menuitem" => "ui.menu",
                _ => continue,
            };
            if !seen.insert(cap_id.to_string()) {
                continue;
            }
            let prefix = match element.role.as_str() {
                "textbox" | "searchbox" => "Enter text into",
                "button" => "Activate",
                "link" => "Follow",
                "combobox" | "option" => "Choose options in",
                "checkbox" | "radio" | "switch" => "Toggle",
                "file" => "Upload into",
                "tab" => "Switch",
                "menuitem" => "Use menu",
                _ => "Use",
            };
            caps.push(Capability {
                id: cap_id.into(),
                name: format!("{prefix} {}", element.role),
                description: format!("e.g. \"{}\" on {}", element.display_name(), obs.title),
                category: "discovered_ui".into(),
                risk: RiskLevel::Routine,
                target_ref: Some(element.id.clone()),
            });
        }
    }
    caps
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intent::baseline_spec;
    use tempfile::tempdir;

    fn setup(goal: &str) -> (WorldState, PathBuf) {
        let dir = tempdir().unwrap();
        let workspace = dir.keep();
        let spec = baseline_spec(goal);
        let plan = GoalGraph::from_drafts("g", crate::intent::baseline_plan(&spec));
        let mut permissions = PermissionState::default();
        permissions.tabs.push(TabPermission::new("tab1", "Shop", "https://shop.example"));
        permissions.tabs.push(TabPermission {
            tab_id: "brain".into(),
            name: "Chat".into(),
            origins: vec!["https://chat.example".into()],
            authorized: true,
            is_brain_tab: true,
            typed_origins: Vec::new(),
        });
        let world = WorldState::new("t", goal, spec, plan, permissions);
        (world, workspace)
    }

    fn observation(tab_id: &str, elements: Vec<UIElement>) -> Observation {
        Observation {
            id: "obs".into(),
            tab_id: tab_id.into(),
            url: "https://shop.example/search".into(),
            title: "Shop".into(),
            captured_at: chrono::Utc::now(),
            viewport: Viewport::default(),
            scroll: ScrollOffset::default(),
            elements,
            regions: vec![],
            page_type: InterfaceType::SearchResults,
            state: PageState::default(),
            text_excerpt: String::new(),
            document_text_length: 0,
            screenshot_path: None,
            screenshot_digest: None,
            content_hash: "h".into(),
            source_channels: vec![],
            accessibility_summary: vec![],
            auth_form: None,
        }
    }

    fn el(id: &str, role: &str, label: &str, secret: bool) -> UIElement {
        UIElement {
            id: id.into(),
            role: role.into(),
            label: label.into(),
            text: String::new(),
            value: None,
            placeholder: None,
            href: None,
            src: None,
            tag: "button".into(),
            input_type: None,
            bounds: Bounds::default(),
            visible: true,
            enabled: true,
            checked: None,
            selected: None,
            expanded: None,
            readonly: false,
            secret,
            identifier: None,
            region: None,
            context: None,
            sources: vec![],
            confidence: 0.9,
            spatial: SpatialRelations::default(),
        }
    }

    fn with_obs(goal: &str, elements: Vec<UIElement>) -> (WorldState, PathBuf) {
        let (mut world, workspace) = setup(goal);
        let obs = observation("tab1", elements);
        world.last_observation = Some(obs.clone());
        world.record_observation(&obs);
        (world, workspace)
    }

    #[test]
    fn allows_search_click_in_workspace() {
        let (world, ws) = with_obs("Find laptops", vec![el("e1", "button", "Search", false)]);
        let action = ComputerAction::Click { tab_id: "tab1".into(), ref_id: "e1".into() };
        assert_eq!(
            check_action(&action, &world.permissions, &world, &ws, "Search for laptops"),
            PolicyDecision::Allow
        );
    }

    #[test]
    fn denies_brain_tab_and_unknown_tab() {
        let (world, ws) = setup("Find laptops");
        let a = ComputerAction::Observe { tab_id: Some("brain".into()), mode: None };
        assert!(check_action(&a, &world.permissions, &world, &ws, "").is_deny());
        let b = ComputerAction::Observe { tab_id: Some("nope".into()), mode: None };
        assert!(check_action(&b, &world.permissions, &world, &ws, "").is_deny());
    }

    #[test]
    fn denies_secret_fields_and_captcha() {
        let (world, ws) = with_obs(
            "Sign in",
            vec![
                el("e1", "textbox", "Password", true),
                el("e2", "button", "Verify you are human", false),
                el("e3", "textbox", "Search", false),
            ],
        );
        let type_secret = ComputerAction::TypeText { tab_id: "tab1".into(), ref_id: "e1".into(), text: "hunter2".into() };
        assert!(check_action(&type_secret, &world.permissions, &world, &ws, "Log in").is_deny());
        let click_captcha = ComputerAction::Click { tab_id: "tab1".into(), ref_id: "e2".into() };
        assert!(check_action(&click_captcha, &world.permissions, &world, &ws, "Continue").is_deny());
        let type_search = ComputerAction::TypeText { tab_id: "tab1".into(), ref_id: "e3".into(), text: "laptops".into() };
        assert!(check_action(&type_search, &world.permissions, &world, &ws, "Search").is_allow());
    }

    #[test]
    fn prohibited_purchase_is_denied() {
        let (world, ws) = with_obs(
            "Find a laptop under $1000 but do not buy it",
            vec![el("e1", "button", "Buy now", false)],
        );
        let action = ComputerAction::Click { tab_id: "tab1".into(), ref_id: "e1".into() };
        let decision = check_action(&action, &world.permissions, &world, &ws, "Open product");
        assert!(matches!(decision, PolicyDecision::Deny { .. }));
    }

    #[test]
    fn risky_controls_need_approval() {
        let (world, ws) = with_obs(
            "Find a laptop",
            vec![el("e1", "button", "Add to cart", false), el("e2", "button", "Delete account", false)],
        );
        let buy = ComputerAction::Click { tab_id: "tab1".into(), ref_id: "e1".into() };
        // "Add to cart" alone is not financial; deleting is.
        assert!(check_action(&buy, &world.permissions, &world, &ws, "Open product").is_allow());
        let del = ComputerAction::Click { tab_id: "tab1".into(), ref_id: "e2".into() };
        assert!(matches!(
            check_action(&del, &world.permissions, &world, &ws, "Clean up"),
            PolicyDecision::RequireApproval { .. }
        ));
    }

    #[test]
    fn publication_requires_approval_and_respects_budget() {
        let (world, ws) = with_obs("Post an update", vec![el("e1", "button", "Publish", false)]);
        let action = ComputerAction::Click { tab_id: "tab1".into(), ref_id: "e1".into() };
        assert!(matches!(
            check_action(&action, &world.permissions, &world, &ws, "Publish the post"),
            PolicyDecision::RequireApproval { .. }
        ));
        let mut exhausted = world.clone();
        exhausted.permissions.publications_used = exhausted.permissions.publication_budget;
        assert!(check_action(&action, &exhausted.permissions, &exhausted, &ws, "Publish").is_deny());
    }

    #[test]
    fn new_origin_browsing_is_free_in_automatic_and_asked_in_review() {
        let (world, ws) = setup("Research");
        let nav = ComputerAction::Navigate { tab_id: "tab1".into(), url: "https://other.example/page".into() };
        // Opening sites is ordinary work while browsing is allowed.
        assert!(check_action(&nav, &world.permissions, &world, &ws, "Open source").is_allow());
        // Asking first still approves a new site, and so does turning
        // browsing off.
        let mut review = world.clone();
        review.permissions.approval_mode = ApprovalMode::Review;
        assert!(matches!(
            check_action(&nav, &review.permissions, &review, &ws, "Open source"),
            PolicyDecision::RequireApproval { .. }
        ));
        let mut no_browse = world.clone();
        no_browse.permissions.allow_browsing = false;
        assert!(matches!(
            check_action(&nav, &no_browse.permissions, &no_browse, &ws, "Open source"),
            PolicyDecision::RequireApproval { .. }
        ));
        let same = ComputerAction::Navigate { tab_id: "tab1".into(), url: "https://shop.example/next".into() };
        assert_eq!(check_action(&same, &world.permissions, &world, &ws, "Next page"), PolicyDecision::Allow);
        let js = ComputerAction::Navigate { tab_id: "tab1".into(), url: "javascript:alert(1)".into() };
        assert!(check_action(&js, &world.permissions, &world, &ws, "").is_deny());
    }

    #[test]
    fn workspace_paths_enforced_including_symlink_escape() {
        let dir = tempdir().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("notes.txt"), "hello").unwrap();
        let outside = dir.path().join("secret.txt");
        std::fs::write(&outside, "nope").unwrap();

        assert!(resolve_workspace_path(&workspace, "notes.txt", false).is_ok());
        assert!(resolve_workspace_path(&workspace, "../secret.txt", false).is_err());
        assert!(resolve_workspace_path(&workspace, outside.to_str().unwrap(), false).is_err());
        assert!(matches!(
            resolve_workspace_path(&workspace, outside.to_str().unwrap(), true),
            Ok(WorkspacePath::Outside(_))
        ));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, workspace.join("link.txt")).unwrap();
            assert!(resolve_workspace_path(&workspace, "link.txt", false).is_err());
        }
    }

    #[test]
    fn file_actions_outside_workspace_denied_by_default() {
        let (world, ws) = setup("Do something");
        let read = ComputerAction::ReadFile { path: "/etc/hostname".into() };
        assert!(check_action(&read, &world.permissions, &world, &ws, "").is_deny());
        let write = ComputerAction::WriteFile { path: "out.txt".into(), content: "x".into() };
        assert!(check_action(&write, &world.permissions, &world, &ws, "").is_allow());
        let edit = |path: &str| ComputerAction::EditFile {
            path: path.into(),
            old_text: "a".into(),
            new_text: "b".into(),
        };
        assert!(check_action(&edit("src/main.rs"), &world.permissions, &world, &ws, "").is_allow());
        assert!(check_action(&edit("../other/main.rs"), &world.permissions, &world, &ws, "").is_deny());
        let search = |path: Option<&str>| ComputerAction::SearchFiles {
            query: "root".into(),
            path: path.map(str::to_string),
        };
        assert!(check_action(&search(None), &world.permissions, &world, &ws, "").is_allow());
        assert!(check_action(&search(Some("/etc")), &world.permissions, &world, &ws, "").is_deny());
    }

    #[test]
    fn terminal_policy_blocks_dangerous_and_gates_network_installs() {
        let (world, ws) = setup("Fix code");
        let sudo = ComputerAction::TerminalExec { command: "sudo rm -rf /".into(), timeout_ms: None, allow_outside_workspace: None, background: None };
        assert!(check_action(&sudo, &world.permissions, &world, &ws, "").is_deny());
        let build = ComputerAction::TerminalExec { command: "cargo test".into(), timeout_ms: None, allow_outside_workspace: None, background: None };
        assert!(matches!(
            check_action(&build, &world.permissions, &world, &ws, ""),
            PolicyDecision::RequireApproval { .. }
        ));
        let mut trusting = world.clone();
        trusting.permissions.auto_approve_terminal = true;
        assert!(check_action(&build, &trusting.permissions, &trusting, &ws, "").is_allow());
        assert!(check_action(&sudo, &trusting.permissions, &trusting, &ws, "").is_deny());
        // Text sent to a running shell follows the same rules.
        let typed = ComputerAction::TerminalWrite { job_id: "job-1".into(), text: "sudo reboot\n".into() };
        assert!(check_action(&typed, &trusting.permissions, &trusting, &ws, "").is_deny());
        let typed = ComputerAction::TerminalWrite { job_id: "job-1".into(), text: "ls\n".into() };
        assert!(!check_action(&typed, &world.permissions, &world, &ws, "").is_allow());
        let install = ComputerAction::TerminalExec { command: "npm install left-pad".into(), timeout_ms: None, allow_outside_workspace: None, background: None };
        assert!(matches!(
            check_action(&install, &trusting.permissions, &trusting, &ws, ""),
            PolicyDecision::RequireApproval { .. }
        ));
        let outside = ComputerAction::TerminalExec { command: "ls".into(), timeout_ms: None, allow_outside_workspace: Some(true), background: None };
        assert!(check_action(&outside, &world.permissions, &world, &ws, "").is_deny());
    }

    fn needs_approval(decision: PolicyDecision) -> bool {
        matches!(decision, PolicyDecision::RequireApproval { .. })
    }

    #[test]
    fn opening_an_unknown_site_is_free_in_automatic_and_asked_in_review() {
        let (world, ws) = setup("Research");
        let open = |url: &str| ComputerAction::OpenTab { url: url.into(), name: None };
        // Unknown sites open freely while browsing is allowed.
        assert!(check_action(&open("https://other.example/a"), &world.permissions, &world, &ws, "").is_allow());
        // Review mode gates opening a tab at all, known site or not.
        let mut review = world.clone();
        review.permissions.approval_mode = ApprovalMode::Review;
        assert!(needs_approval(check_action(&open("https://other.example/a"), &review.permissions, &review, &ws, "")));
        assert!(needs_approval(check_action(&open("https://chat.example/"), &review.permissions, &review, &ws, "")));
        // With browsing turned off, even Automatic asks about a new site.
        let mut no_browse = world.clone();
        no_browse.permissions.allow_browsing = false;
        assert!(needs_approval(check_action(&open("https://new.example/"), &no_browse.permissions, &no_browse, &ws, "")));
    }

    #[test]
    fn committing_controls_need_approval_in_any_wording() {
        let labels = [
            "Place order", "Subscribe", "Confirm", "Order now", "تأكيد الطلب", "اشترك الآن", "Commander", "Valider",
        ];
        let elements: Vec<UIElement> = labels
            .iter()
            .enumerate()
            .map(|(i, label)| el(&format!("e{i}"), "button", label, false))
            .collect();
        let (world, ws) = with_obs("Find a laptop", elements);
        for (i, label) in labels.iter().enumerate() {
            let click = ComputerAction::Click { tab_id: "tab1".into(), ref_id: format!("e{i}") };
            assert!(needs_approval(check_action(&click, &world.permissions, &world, &ws, "Continue")), "click {label}");
            let download = ComputerAction::Download { tab_id: "tab1".into(), ref_id: format!("e{i}"), filename: None };
            assert!(needs_approval(check_action(&download, &world.permissions, &world, &ws, "Continue")), "download {label}");
        }
    }

    #[test]
    fn unrecognised_form_submits_need_approval_but_searches_and_signins_do_not() {
        let mut send = el("e1", "button", "Apply", false);
        send.context = Some(SUBMITS_FORM_MARK.into());
        let mut search = el("e2", "button", "Search", false);
        search.context = Some(SUBMITS_FORM_MARK.into());
        let mut login = el("e4", "button", "Log in", false);
        login.context = Some(SUBMITS_FORM_MARK.into());
        let mut cont = el("e5", "button", "Continue", false);
        cont.context = Some(SUBMITS_FORM_MARK.into());
        let (world, ws) = with_obs("Find a laptop", vec![send, search, el("e3", "button", "Next page", false), login, cont]);
        let click = |id: &str| ComputerAction::Click { tab_id: "tab1".into(), ref_id: id.into() };
        assert!(needs_approval(check_action(&click("e1"), &world.permissions, &world, &ws, "Go on")));
        assert!(check_action(&click("e2"), &world.permissions, &world, &ws, "Go on").is_allow());
        assert!(check_action(&click("e3"), &world.permissions, &world, &ws, "Go on").is_allow());
        // Sending a login form is part of signing in; the sign-in card is
        // the approval, not every click.
        assert!(check_action(&click("e4"), &world.permissions, &world, &ws, "Go on").is_allow());
        assert!(check_action(&click("e5"), &world.permissions, &world, &ws, "Go on").is_allow());
    }

    #[test]
    fn enter_needs_approval_unless_it_runs_a_search() {
        let (mut world, ws) = with_obs(
            "Find a laptop",
            vec![el("e1", "searchbox", "Products", false), el("e2", "textbox", "Your message", false)],
        );
        let press = |key: &str| ComputerAction::Press { tab_id: "tab1".into(), key: key.into() };
        assert!(needs_approval(check_action(&press("Enter"), &world.permissions, &world, &ws, "")));
        assert!(check_action(&press("PageDown"), &world.permissions, &world, &ws, "").is_allow());
        let typed = |id: &str| ComputerAction::TypeText { tab_id: "tab1".into(), ref_id: id.into(), text: "x".into() };
        crate::world::record_action(&mut world, &typed("e1"), "typed", 1);
        assert!(check_action(&press("Enter"), &world.permissions, &world, &ws, "").is_allow());
        crate::world::record_action(&mut world, &typed("e2"), "typed", 2);
        assert!(needs_approval(check_action(&press("Control+Enter"), &world.permissions, &world, &ws, "")));
    }

    #[test]
    fn teachflow_state_is_off_limits_to_file_actions() {
        let (world, ws) = setup("Tidy up");
        let profile = ws.join(".teachflow/chrome-profile");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(profile.join("Cookies"), "session").unwrap();
        let read = ComputerAction::ReadFile { path: ".teachflow/chrome-profile/Cookies".into() };
        assert!(check_action(&read, &world.permissions, &world, &ws, "").is_deny());
        let sneaky = ComputerAction::ReadFile { path: "notes/../.teachflow/chrome-profile/Cookies".into() };
        assert!(check_action(&sneaky, &world.permissions, &world, &ws, "").is_deny());
        let write = ComputerAction::WriteFile { path: ".teachflow/x.txt".into(), content: "x".into() };
        assert!(check_action(&write, &world.permissions, &world, &ws, "").is_deny());
        // A project can contain the folder that holds the profile.
        let nested = ComputerAction::ReadFile { path: "Teachflow/.teachflow/chrome-profile/Cookies".into() };
        assert!(check_action(&nested, &world.permissions, &world, &ws, "").is_deny());
        let search = ComputerAction::SearchFiles { query: "session".into(), path: Some("Teachflow/.teachflow".into()) };
        assert!(check_action(&search, &world.permissions, &world, &ws, "").is_deny());
        let shot = ComputerAction::ReadFile { path: ".teachflow/screenshots/a.png".into() };
        assert!(check_action(&shot, &world.permissions, &world, &ws, "").is_allow());
        let upload = ComputerAction::UploadFile {
            tab_id: "tab1".into(),
            ref_id: "e1".into(),
            path: ".teachflow/chrome-profile/Cookies".into(),
        };
        assert!(check_action(&upload, &world.permissions, &world, &ws, "").is_deny());
        assert!(!is_private_state(&ws, &canonical_workspace(&ws).join(".teachflow/screenshots/a.png")));
    }

    #[test]
    fn review_mode_requires_approval_for_mutations() {
        let (world, ws) = with_obs("Find laptops", vec![el("e1", "button", "Search", false)]);
        let mut review = world.clone();
        review.permissions.approval_mode = ApprovalMode::Review;
        let action = ComputerAction::Click { tab_id: "tab1".into(), ref_id: "e1".into() };
        assert!(matches!(
            check_action(&action, &review.permissions, &review, &ws, "Search"),
            PolicyDecision::RequireApproval { .. }
        ));
        // Read-only observe still allowed.
        let obs = ComputerAction::Observe { tab_id: Some("tab1".into()), mode: None };
        assert!(check_action(&obs, &review.permissions, &review, &ws, "").is_allow());
    }
}

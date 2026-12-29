//! The brain center: an ordinary web chat (ChatGPT, Gemini, DeepSeek, Claude or
//! any other chat page) in its own small browser window. No API and no key: the
//! user signs in once in that window and Teachflow talks to the page.
//!
//! One turn works like this:
//!  1. Teachflow types a message with the current state of the task.
//!  2. The chat answers with one JSON object: what is true, what changed in the
//!     plan, and the next action.
//!  3. Teachflow reads that JSON back from the page, checks that it answers this
//!     very message, and hands it to the engine. The engine still decides what
//!     is allowed; the chat only proposes.
//!
//! The complete task state is in every message, so the conversation itself holds
//! nothing that cannot be lost. That is why a long or confused conversation is
//! simply replaced by a new one.

use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use teachflow_computer::{BrowserAdapter, CdpClient};
use teachflow_core::computer::ComputerError;
use teachflow_core::context::DECISION_HEADER;
use teachflow_core::protocol;
use teachflow_core::provider::{
    BrainError, BrainHandoff, BrainHandoffKind, BrainProvider, BrainReadiness,
};
use teachflow_core::types::*;
use tokio::sync::Mutex;

// ---------------------------------------------------------------------------
// Sites
// ---------------------------------------------------------------------------

pub struct ChatSite {
    pub name: &'static str,
    /// Opens a new, empty conversation.
    pub url: &'static str,
    /// Every host that belongs to this chat; all are off-limits to the agent.
    pub hosts: &'static [&'static str],
}

pub const CHAT_SITES: &[ChatSite] = &[
    ChatSite {
        name: "ChatGPT",
        url: "https://chatgpt.com/",
        hosts: &["chatgpt.com", "chat.openai.com"],
    },
    ChatSite {
        name: "Gemini",
        url: "https://gemini.google.com/app",
        hosts: &["gemini.google.com"],
    },
    ChatSite {
        name: "DeepSeek",
        url: "https://chat.deepseek.com/",
        hosts: &["chat.deepseek.com"],
    },
    ChatSite {
        name: "Claude",
        url: "https://claude.ai/new",
        hosts: &["claude.ai"],
    },
];

/// The site a chat address belongs to, when it is one of the known ones.
pub fn known_site(url: &str) -> Option<&'static ChatSite> {
    CHAT_SITES
        .iter()
        .find(|site| site.hosts.iter().any(|host| url_matches_marker(url, host)))
}

/// Markers for the sites the agent must stay away from while this chat is the
/// brain.
pub fn brain_markers_for_url(url: &str) -> Vec<String> {
    match known_site(url) {
        Some(site) => site.hosts.iter().map(|h| h.to_string()).collect(),
        None => vec![origin_of(url)].into_iter().filter(|o| !o.is_empty()).collect(),
    }
}

/// Where the chat's parts are on the page. Each list is tried in order, so a
/// site that changes its markup can still work through the general entries.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ChatSelectors {
    pub input: Vec<String>,
    pub response: Vec<String>,
    pub send: Vec<String>,
    pub busy: Vec<String>,
    /// Parts whose text only grows while the chat is still answering (for
    /// example DeepSeek's thinking block). Their growth means "busy" even
    /// when the site shows no stop button we can recognize.
    pub activity: Vec<String>,
}

const GENERAL_INPUT: &str = r#"textarea, [contenteditable]:not([contenteditable="false"])"#;
const GENERAL_RESPONSE: &str = r#"[data-message-author-role="assistant"],[data-role="assistant"],[data-author="assistant"],.assistant-message,.ds-markdown,.markdown,.prose,model-response,.standard-markdown"#;
const GENERAL_SEND: &str = r#"button[aria-label*="Send" i],button[aria-label*="Submit" i],button[title*="Send" i],button[aria-label*="Envoyer" i],button[aria-label*="إرسال"],button[data-testid*="send" i],button[data-testid="send-button"],button[aria-label*="Send prompt" i]"#;
const GENERAL_BUSY: &str = r#"button[aria-label*="Stop" i],button[title*="Stop" i],button[aria-label*="Arrêter" i],button[aria-label*="إيقاف"]"#;

pub fn chat_selectors_for_url(url: &str) -> ChatSelectors {
    let (input, response, send, busy, activity) = match known_site(url).map(|s| s.name) {
        Some("ChatGPT") => (
            r#"[data-composer-markdown][contenteditable="true"],#prompt-textarea,[aria-label="Message ChatGPT"][contenteditable="true"]"#,
            r#"[data-message-author-role="assistant"],[data-content-search-unit-key$=":assistant"]"#,
            r#"[data-testid="send-button"],button[aria-label="Send prompt"],button[aria-label="Send"],form button[type="submit"]"#,
            r#"[data-testid="stop-button"],[aria-label="Stop generating" i]"#,
            "",
        ),
        Some("Gemini") => (
            r#"rich-textarea [contenteditable="true"],rich-textarea textarea"#,
            "model-response .model-response-text,model-response,.model-response-text",
            r#"button[aria-label*="Send message" i],button.send-button"#,
            r#"button[aria-label*="Stop generating" i],button[aria-label="Stop response"],button[aria-label*="Stop" i]"#,
            "",
        ),
        Some("Claude") => (
            r#"[contenteditable="true"]"#,
            ".font-claude-response,.font-claude-message,.standard-markdown",
            r#"button[aria-label*="Send Message" i]"#,
            r#"button[aria-label*="Stop"]"#,
            "",
        ),
        Some("DeepSeek") => (
            "textarea",
            ".ds-markdown:not(.ds-think-content .ds-markdown)",
            r#"button[type="submit"],[role="button"][aria-label*="Send" i]"#,
            r#"[aria-label*="Stop" i],[aria-label*="停止"],[aria-label*="إيقاف"]"#,
            ".ds-think-content",
        ),
        _ => ("", "", "", "", ""),
    };
    let list = |specific: &str, general: &str| {
        [specific, general]
            .iter()
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
    };
    ChatSelectors {
        input: list(input, GENERAL_INPUT),
        response: list(response, GENERAL_RESPONSE),
        send: list(send, GENERAL_SEND),
        busy: list(busy, GENERAL_BUSY),
        activity: list(activity, ""),
    }
}

// ---------------------------------------------------------------------------
// Page scripts
// ---------------------------------------------------------------------------

/// Starts every message Teachflow types, so that its own messages are never
/// mistaken for an answer.
const MESSAGE_MARK: &str = "[Teachflow message";

const PAGE_HELPERS: &str = r#"
  const SEL = __SELECTORS__;
  const MARK = __MARK__;
  const visible = (e) => {
    try {
      return !!(e.getClientRects().length && getComputedStyle(e).visibility !== 'hidden' && !e.closest('[aria-hidden="true"]'));
    } catch (x) { return false; }
  };
  const all = (s) => { try { return Array.from(document.querySelectorAll(s)); } catch (x) { return []; } };
  const pick = (part) => {
    for (const s of SEL[part]) {
      const found = all(s).filter(visible);
      if (found.length) return found;
    }
    return [];
  };
  const composer = () => pick('input')[0] || null;
  const textOf = (e) => String(('value' in e && typeof e.value === 'string') ? e.value : (e.innerText || e.textContent || ''));
  const size = (t) => String(t || '').replace(/\s+/g, '').length;
  const inAnswer = (e) => SEL.response.some((s) => { try { return !!e.closest(s); } catch (x) { return false; } });
"#;

/// Is the page usable, or does it want something from the user first?
const PROBE_BODY: &str = r#"
  const label = (e) => String(e.getAttribute('aria-label') || e.innerText || e.value || '').replace(/\s+/g, ' ').trim();
  const SIGN_IN = /^(log ?in|sign ?in|sign ?up|log ?in or sign ?up|sign up for free|sign in with .{1,30}|log in with .{1,30}|continue with .{1,30}|تسجيل الدخول|تسجيل دخول|سجّل الدخول|سجل الدخول|إنشاء حساب|se connecter|connexion|s.inscrire|s.inscrire gratuitement|登录|登錄|登入|注册)$/i;
  const wants = all('a,button,[role="button"],input[type="submit"]').filter(visible).some((e) => !inAnswer(e) && SIGN_IN.test(label(e)));
  const password = all('input[type="password"]').some(visible);
  const frames = all('iframe[src*="challenges.cloudflare.com"],iframe[src*="recaptcha/api2/bframe"],iframe[src*="hcaptcha.com"]').some(visible);
  return {
    composer: !!composer(),
    sign_in: wants || password,
    challenge: frames || /^just a moment/i.test(document.title || ''),
    loading: document.readyState !== 'complete'
  };
"#;

const READ_BODY: &str = r#"
  const answers = pick('response').filter((e) => !textOf(e).includes(MARK));
  const last = answers.length ? answers[answers.length - 1] : null;
  let text = '';
  if (last) {
    // A code block holds the JSON exactly as written; ordinary chat text has
    // been through Markdown, which eats backslashes.
    const blocks = (s) => Array.from(last.querySelectorAll(s)).map((b) => String(b.textContent || '').trim()).filter((t) => t.includes('{'));
    let found = blocks('pre code, code-block code');
    if (!found.length) found = blocks('pre, code-block');
    const withTurn = found.filter((t) => t.includes('"turn"'));
    const pool = withTurn.length ? withTurn : found;
    text = pool.length ? pool[pool.length - 1] : textOf(last).trim();
  }
  if (!text.includes('{')) {
    // Some chats render the answer where our selectors do not look (or not
    // yet). The JSON Teachflow asked for is still on the page: take the last
    // code block with a brace, or the text from the last "turn" key onward.
    const scope = document.querySelector('main') || document.body;
    const pres = Array.from(scope.querySelectorAll('pre, code-block')).filter(visible)
      .map((b) => String(b.textContent || '').trim())
      .filter((t) => t.includes('{') && !t.includes(MARK));
    if (pres.length) {
      text = pres[pres.length - 1];
    } else {
      const raw = String(scope.innerText || '');
      const at = raw.lastIndexOf('"turn"');
      if (at >= 0) {
        const start = raw.lastIndexOf('{', at);
        if (start >= 0) text = raw.slice(start);
      }
    }
  }
  const box = composer();
  const notices = all('[role="alert"],[role="status"],[aria-live="assertive"],[data-testid*="toast" i],[class*="toast" i],[class*="error" i],[class*="limit" i]')
    .filter(visible)
    .filter((e) => !inAnswer(e) && !(box && e.contains(box)))
    .map((e) => String(e.innerText || '').replace(/\s+/g, ' ').trim())
    .filter((t) => t && t.length < 400);
  return {
    count: answers.length,
    text: text,
    last_text: last ? textOf(last).trim() : '',
    busy: pick('busy').length > 0,
    activity: pick('activity').reduce((n, e) => n + size(textOf(e)), 0),
    pending: box ? size(textOf(box)) : 0,
    notices: Array.from(new Set(notices)).slice(0, 6)
  };
"#;

const FOCUS_BODY: &str = r#"
  const el = composer();
  if (!el) return false;
  el.focus();
  if ('value' in el && typeof el.select === 'function') {
    try { el.select(); } catch (x) {}
  } else {
    try {
      const r = document.createRange();
      r.selectNodeContents(el);
      const s = window.getSelection();
      s.removeAllRanges();
      s.addRange(r);
    } catch (x) {}
  }
  return true;
"#;

const SEND_BODY: &str = r#"
  for (const s of SEL.send) {
    const b = all(s).filter(visible).find((x) => !x.disabled && x.getAttribute('aria-disabled') !== 'true');
    if (b) { b.click(); return true; }
  }
  return false;
"#;

fn page_script(selectors: &ChatSelectors, body: &str) -> String {
    let selectors = serde_json::to_string(selectors).unwrap_or_else(|_| "{}".into());
    let mark = serde_json::to_string(MESSAGE_MARK).unwrap_or_else(|_| "\"\"".into());
    let helpers = PAGE_HELPERS
        .replace("__SELECTORS__", &selectors)
        .replace("__MARK__", &mark);
    format!("(() => {{{helpers}{body}}})()")
}

// ---------------------------------------------------------------------------
// What the page reports
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
struct Probe {
    composer: bool,
    sign_in: bool,
    challenge: bool,
    loading: bool,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
struct ChatState {
    count: usize,
    text: String,
    /// The last answer element's own text, unfiltered. Plain-text turns
    /// read this: `text` is JSON extraction, and its page-wide fallback
    /// can resurrect an earlier turn's code block.
    last_text: String,
    busy: bool,
    /// Non-blank characters still waiting in the message box.
    pending: usize,
    /// Non-blank characters in the parts that grow while the chat is still
    /// answering (DeepSeek's thinking text). Zero on most sites.
    #[serde(default)]
    activity: usize,
    notices: Vec<String>,
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

/// Recognise the chat's own messages about limits and failures.
fn chat_problem(text: &str) -> Option<BrainError> {
    let lower = text.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| lower.contains(n));
    if has(&[
        "too many messages",
        "too many requests",
        "too frequent",
        "rate limit",
        "rate-limit",
        "usage limit",
        "message limit",
        "plan limit",
        "limit reached",
        "reached your limit",
        "reached the limit",
        "you've reached",
        "you’ve reached",
        "out of free messages",
        "try again later",
        "طلبات كثيرة",
        "رسائل كثيرة",
        "الحد الأقصى",
        "limite atteinte",
        "trop de messages",
        "请求过于频繁",
    ]) {
        return Some(BrainError::NeedsUser(BrainHandoff {
            kind: BrainHandoffKind::UsageLimit,
            message: format!(
                "The chat is not answering for now. It says: \"{}\". Wait until it accepts messages again, then continue here.",
                clip(text.trim(), 200)
            ),
            optional: false,
        }));
    }
    if has(&[
        "stream error",
        "network error",
        "something went wrong",
        "error generating",
        "حدث خطأ",
        "خطأ في البث",
        "une erreur",
    ]) {
        return Some(BrainError::Request(format!(
            "the chat page reported a problem: {}",
            clip(text.trim(), 200)
        )));
    }
    None
}

impl ChatState {
    fn problem(&self) -> Option<BrainError> {
        self.notices.iter().find_map(|n| chat_problem(n))
    }
}

// ---------------------------------------------------------------------------
// Conversation
// ---------------------------------------------------------------------------

const MAX_CONVERSATION_TURNS: u32 = 12;
const MAX_CONVERSATION_CHARS: usize = 160_000;
const CHAT_WINDOW: (u32, u32) = (520, 860);

#[derive(Debug, Default)]
struct Conversation {
    turns: u32,
    chars: usize,
    /// The chat has seen the rules and answered them correctly once.
    knows_rules: bool,
}

impl Conversation {
    fn is_full(&self) -> bool {
        self.turns >= MAX_CONVERSATION_TURNS || self.chars >= MAX_CONVERSATION_CHARS
    }

    /// The text to send. The rules are long, so a conversation gets them once.
    fn compose(&self, prompt: &str, turn: &str, json_reply: bool) -> String {
        let text = match prompt.strip_prefix(DECISION_HEADER) {
            Some(state) if self.knows_rules => format!(
                "Next turn. The rules, the tools and the JSON schema from the start of this conversation still apply, including rule 11 about <untrusted> text.\n{state}"
            ),
            _ => prompt.to_string(),
        };
        if json_reply {
            format!(
                "{MESSAGE_MARK} {turn}]\n{text}\n\nREPLY FORMAT: a single ```json code block that contains exactly one JSON object, and nothing before or after it. This replaces the \"no markdown\" rule. Begin the object with \"turn\": \"{turn}\"."
            )
        } else {
            // Plain-text turn: same marked conversation format, but no
            // JSON instruction — the chat answers in prose.
            format!("{MESSAGE_MARK} {turn}]\n{text}")
        }
    }
}

/// Reject an answer that names a different message than the one just sent.
fn check_turn(reply: &str, turn: &str) -> Result<(), String> {
    let named = protocol::extract_json_object(reply)
        .ok()
        .and_then(|v| v.get("turn").and_then(|t| t.as_str()).map(str::to_string));
    match named {
        Some(other) if other.starts_with("t-") && other != turn => Err(format!(
            "it answers message {other}, but the current message is {turn}"
        )),
        _ => Ok(()),
    }
}

// ---------------------------------------------------------------------------
// ChatBrain
// ---------------------------------------------------------------------------

/// How far a chat is, for showing it next to its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatStatus {
    Opening,
    /// There is no message box yet, so the user has to sign in.
    SignIn,
    /// It works without an account, usually for a few messages only.
    Guest,
    /// The site wants to check that a person is there.
    Challenge,
    Ready,
    Closed,
}

impl ChatStatus {
    /// Can it answer now?
    pub fn is_usable(self) -> bool {
        matches!(self, ChatStatus::Ready | ChatStatus::Guest)
    }
}

/// Where the user finds the chat page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    OwnWindow,
    MiniBrowser,
}

pub struct ChatBrain {
    browser: Arc<BrowserAdapter>,
    tab_id: String,
    url: String,
    selectors: ChatSelectors,
    timeout: Duration,
    name: String,
    user_can_see: bool,
    place: Place,
    opened_at: Instant,
    /// Keeps the page behaving as if its window was in front. The setting
    /// lasts as long as this connection.
    _awake: std::sync::Mutex<Option<CdpClient>>,
    settled: AtomicBool,
    shown: AtomicBool,
    signed_out_is_fine: AtomicBool,
    conversation: Mutex<Conversation>,
}

impl ChatBrain {
    /// Open the chat in its own window and make it the brain.
    pub async fn open(
        browser: Arc<BrowserAdapter>,
        url: &str,
        timeout: Duration,
    ) -> Result<Self, BrainError> {
        let origin = origin_of(url);
        if !origin.starts_with("http") {
            return Err(BrainError::NotConfigured(format!(
                "the chat address must start with http:// or https:// (got '{url}')"
            )));
        }
        let tab = browser
            .open_window_early(url, CHAT_WINDOW.0, CHAT_WINDOW.1)
            .await
            .map_err(|e| BrainError::Request(format!("cannot open the chat page {url}: {e}")))?;
        browser.add_brain_tab(&tab.id);
        let mut awake = browser.connect(&tab.id).await.ok();
        if let Some(client) = &mut awake {
            let _ = client
                .call("Emulation.setFocusEmulationEnabled", json!({ "enabled": true }))
                .await;
        }
        let host = url::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_default();
        Ok(Self {
            user_can_see: browser.is_visible(),
            place: Place::OwnWindow,
            opened_at: Instant::now(),
            _awake: std::sync::Mutex::new(awake),
            browser,
            tab_id: tab.id,
            url: url.to_string(),
            selectors: chat_selectors_for_url(url),
            timeout,
            name: format!("chat:{host}"),
            settled: AtomicBool::new(false),
            shown: AtomicBool::new(false),
            signed_out_is_fine: AtomicBool::new(false),
            conversation: Mutex::new(Conversation::default()),
        })
    }

    pub fn tab_id(&self) -> &str {
        &self.tab_id
    }

    /// Override whether somebody can act in the chat window. Tests play the
    /// user in a headless browser.
    pub fn with_user_present(mut self, present: bool) -> Self {
        self.user_can_see = present;
        self
    }

    /// The chat is shown inside the Teachflow window, where the user can always
    /// act in it.
    pub fn in_mini_browser(mut self) -> Self {
        self.place = Place::MiniBrowser;
        self.user_can_see = true;
        self
    }

    fn place_name(&self) -> &'static str {
        match self.place {
            Place::OwnWindow => "in the chat window that just opened",
            Place::MiniBrowser => "in the browser panel",
        }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// Look at the page without changing anything.
    pub async fn status(&self) -> ChatStatus {
        let Ok(probe) = self.probe().await else {
            return ChatStatus::Closed;
        };
        if probe.composer {
            return if probe.sign_in { ChatStatus::Guest } else { ChatStatus::Ready };
        }
        if probe.challenge {
            return ChatStatus::Challenge;
        }
        // An empty page is still on its way, but not forever.
        let young = self.opened_at.elapsed() < Duration::from_secs(12);
        if probe.loading || (young && !probe.sign_in) {
            ChatStatus::Opening
        } else {
            ChatStatus::SignIn
        }
    }

    /// The next task is about something else, so it starts a conversation of
    /// its own. Nothing happens while the current one is still empty.
    pub async fn start_over(&self) -> Result<(), BrainError> {
        let mut conversation = self.conversation.lock().await;
        if conversation.turns == 0 {
            return Ok(());
        }
        self.new_conversation(&mut conversation).await
    }

    async fn run_script(&self, body: &str) -> Result<Value, BrainError> {
        self.browser
            .evaluate(&self.tab_id, &page_script(&self.selectors, body))
            .await
            .map_err(|e| match e {
                ComputerError::TabNotFound(_) => BrainError::NotConfigured(
                    "the chat was closed, so the task has no brain. Open it again and continue.".into(),
                ),
                other => BrainError::Request(format!("cannot reach the chat page: {other}")),
            })
    }

    /// A page that is navigating cannot be read for a moment; that is not an
    /// error, just a page that is not ready.
    async fn probe(&self) -> Result<Probe, BrainError> {
        match self.run_script(PROBE_BODY).await {
            Ok(value) => Ok(serde_json::from_value(value).unwrap_or_default()),
            Err(BrainError::Request(_)) => Ok(Probe {
                loading: true,
                ..Probe::default()
            }),
            Err(err) => Err(err),
        }
    }

    async fn read_state(&self) -> Result<ChatState, BrainError> {
        let value = self.run_script(READ_BODY).await?;
        serde_json::from_value(value)
            .map_err(|e| BrainError::Request(format!("unexpected answer from the chat page: {e}")))
    }

    fn handoff_for(&self, probe: &Probe) -> Option<BrainHandoff> {
        if probe.composer {
            let ask = probe.sign_in
                && self.user_can_see
                && !self.signed_out_is_fine.load(Ordering::SeqCst);
            return ask.then(|| BrainHandoff {
                kind: BrainHandoffKind::SignIn,
                message: format!(
                    "Sign in to {} {}. I continue by myself as soon as you are in. You can also continue without signing in, but the chat may then stop after a few messages.",
                    self.site_name(),
                    self.place_name()
                ),
                optional: true,
            });
        }
        if probe.challenge {
            return Some(BrainHandoff {
                kind: BrainHandoffKind::Challenge,
                message: format!(
                    "{} wants to check that you are human. Please complete the check {}; I continue by myself afterwards.",
                    self.site_name(),
                    self.place_name()
                ),
                optional: false,
            });
        }
        Some(BrainHandoff {
            kind: BrainHandoffKind::SignIn,
            message: format!(
                "Sign in to {} {}. I continue by myself as soon as its message box appears. Teachflow does not store what you type there, and the sign-in is kept for next time.",
                self.site_name(),
                self.place_name()
            ),
            optional: false,
        })
    }

    pub fn site_name(&self) -> String {
        known_site(&self.url)
            .map(|s| s.name.to_string())
            .unwrap_or_else(|| self.name.trim_start_matches("chat:").to_string())
    }

    async fn judge(&self, probe: &Probe) -> Result<BrainReadiness, BrainError> {
        let Some(handoff) = self.handoff_for(probe) else {
            self.shown.store(false, Ordering::SeqCst);
            return Ok(BrainReadiness::Ready);
        };
        if !self.user_can_see {
            return Err(BrainError::NotConfigured(format!(
                "{} needs you to sign in, but Chrome runs without a window. Turn off \"headless\" and sign in once; after that it also works without a window.",
                self.site_name()
            )));
        }
        // Once only: doing it on every check would take the focus away from the
        // sign-in window the user is typing in.
        if self.place == Place::OwnWindow && !self.shown.swap(true, Ordering::SeqCst) {
            self.browser.bring_to_front(&self.tab_id).await;
        }
        Ok(BrainReadiness::NeedsUser(handoff))
    }

    async fn wait_for_composer(&self, limit: Duration) -> Result<Probe, BrainError> {
        let deadline = Instant::now() + limit;
        loop {
            let probe = self.probe().await?;
            let decided = probe.composer || probe.challenge || (probe.sign_in && !probe.loading);
            if decided || Instant::now() >= deadline {
                return Ok(probe);
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
    }

    async fn new_conversation(&self, conversation: &mut Conversation) -> Result<(), BrainError> {
        let target = known_site(&self.url).map(|s| s.url).unwrap_or(&self.url);
        self.browser
            .call_cdp(&self.tab_id, "Page.navigate", json!({ "url": target }))
            .await
            .map_err(|e| BrainError::Request(format!("cannot start a new conversation: {e}")))?;
        *conversation = Conversation::default();
        // Do not read the old page while the new one is on its way.
        tokio::time::sleep(Duration::from_millis(700)).await;
        let probe = self.wait_for_composer(Duration::from_secs(20)).await?;
        if probe.composer {
            return Ok(());
        }
        match self.judge(&probe).await? {
            BrainReadiness::Ready => Ok(()),
            BrainReadiness::NeedsUser(handoff) => Err(BrainError::NeedsUser(handoff)),
        }
    }

    async fn press_enter(&self) {
        for kind in ["keyDown", "keyUp"] {
            let mut event = json!({
                "type": kind, "key": "Enter", "code": "Enter",
                "windowsVirtualKeyCode": 13, "nativeVirtualKeyCode": 13
            });
            if kind == "keyDown" {
                event["text"] = json!("\r");
            }
            let _ = self
                .browser
                .call_cdp(&self.tab_id, "Input.dispatchKeyEvent", event)
                .await;
        }
    }

    async fn type_and_send(&self, message: &str) -> Result<(), BrainError> {
        if self.run_script(FOCUS_BODY).await?.as_bool() != Some(true) {
            let probe = self.wait_for_composer(Duration::from_secs(5)).await?;
            if !probe.composer {
                return Err(match self.judge(&probe).await? {
                    BrainReadiness::NeedsUser(handoff) => BrainError::NeedsUser(handoff),
                    BrainReadiness::Ready => {
                        BrainError::Request("the chat's message box disappeared".into())
                    }
                });
            }
            self.run_script(FOCUS_BODY).await?;
        }
        self.browser
            .call_cdp(&self.tab_id, "Input.insertText", json!({ "text": message }))
            .await
            .map_err(|e| BrainError::Request(format!("cannot type into the chat: {e}")))?;
        tokio::time::sleep(Duration::from_millis(350)).await;

        let wanted = message.chars().filter(|c| !c.is_whitespace()).count();
        let typed = self.read_state().await?.pending;
        if typed * 10 < wanted * 7 {
            return Err(BrainError::Request(format!(
                "the chat box took only {typed} of {wanted} characters. Lower --context-budget or choose another chat."
            )));
        }

        let before_send = self.read_state().await.ok();

        if self.run_script(SEND_BODY).await?.as_bool() != Some(true) {
            self.press_enter().await;
            return Ok(());
        }
        // Some editors ignore a scripted click. If the text is still in the box
        // and nothing started, press Enter as well.
        tokio::time::sleep(Duration::from_millis(900)).await;
        if let Ok(state) = self.read_state().await {
            let started = state.busy
                || before_send.as_ref().is_some_and(|before| {
                    state.activity != before.activity || state.text.len() > before.text.len()
                });
            if !started && state.pending * 10 >= wanted * 7 {
                self.run_script(FOCUS_END_BODY).await?;
                self.press_enter().await;
            }
        }
        Ok(())
    }

    async fn send_and_read(
        &self,
        message: &str,
        expect_json: bool,
    ) -> Result<String, BrainError> {
        let mut before = self.read_state().await?;
        let idle_by = Instant::now() + Duration::from_secs(60);
        // Still answering means: the busy sign is there, or the answer (or,
        // on DeepSeek, the thinking text) is still growing. That chat's
        // send button is its stop button, so this wait matters more than
        // the busy sign alone.
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let now = self.read_state().await?;
            let still_writing = now.busy || now.activity != before.activity;
            before = now;
            if !still_writing {
                break;
            }
            if Instant::now() >= idle_by {
                return Err(BrainError::Request(
                    "the chat is still writing an earlier answer".into(),
                ));
            }
        }

        // JSON turns read the extracted `text`; plain turns read the
        // last answer's own text. The baseline is captured in the same
        // terms, right before sending.
        let before_text = if expect_json {
            before.text.clone()
        } else {
            before.last_text.clone()
        };
        let started = Instant::now();
        self.type_and_send(message).await?;

        let mut last_text = String::new();
        let mut last_activity = 0usize;
        let mut stable_polls = 0u32;
        let mut problem_polls = 0u32;
        loop {
            tokio::time::sleep(Duration::from_millis(600)).await;
            if started.elapsed() >= self.timeout {
                return Err(BrainError::Request(format!(
                    "the chat did not finish an answer within {} seconds",
                    self.timeout.as_secs()
                )));
            }
            let state = match self.read_state().await {
                Ok(state) => state,
                Err(err @ BrainError::NotConfigured(_)) => return Err(err),
                Err(_) => continue,
            };
            let cur_text: &str = if expect_json { &state.text } else { &state.last_text };
            let answered =
                state.count > before.count || (!cur_text.is_empty() && cur_text != before_text.as_str());
            if !answered {
                // A limit banner can sit on a page that still answers, so it
                // only counts when nothing else happens for a while.
                if !state.busy {
                    if let Some(problem) = state.problem() {
                        problem_polls += 1;
                        if problem_polls >= 8 {
                            return Err(problem);
                        }
                    }
                }
                continue;
            }
            if state.busy
                || cur_text.is_empty()
                || cur_text != last_text.as_str()
                || state.activity != last_activity
            {
                stable_polls = 0;
                last_text = cur_text.to_string();
                last_activity = state.activity;
                continue;
            }
            stable_polls += 1;
            // Complete JSON is done. Anything else may still be on its way.
            // Plain-text turns are done as soon as the text is stable.
            let complete = !expect_json || protocol::extract_json_object(&last_text).is_ok();
            if stable_polls >= if complete { 2 } else { 10 } {
                if !complete && last_text.chars().count() < 600 {
                    if let Some(problem) = chat_problem(&last_text) {
                        return Err(problem);
                    }
                }
                return Ok(last_text);
            }
        }
    }

    async fn exchange<T>(
        &self,
        conversation: &mut Conversation,
        prompt: &str,
        parse: &(impl Fn(&str) -> Result<T, String> + Sync),
    ) -> Result<Result<T, String>, BrainError> {
        let turn = format!("t-{}", short_id());
        let message = conversation.compose(prompt, &turn, true);
        let reply = self.send_and_read(&message, true).await?;
        conversation.turns += 1;
        conversation.chars += message.len() + reply.len();
        let parsed = check_turn(&reply, &turn).and_then(|_| parse(&reply));
        if parsed.is_ok() && prompt.starts_with(DECISION_HEADER) {
            conversation.knows_rules = true;
        }
        Ok(parsed)
    }

    async fn ask_json<T>(
        &self,
        prompt: &str,
        parse: impl Fn(&str) -> Result<T, String> + Sync,
    ) -> Result<T, BrainError> {
        let mut conversation = self.conversation.lock().await;
        if conversation.is_full() {
            self.new_conversation(&mut conversation).await?;
        }
        let first_error = match self.exchange(&mut conversation, prompt, &parse).await? {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        tracing::warn!(error = %first_error, "the chat's answer was not usable; asking it to correct it");
        let repair = format!(
            "Your last answer could not be used: {first_error}. Send it again as one valid JSON object that follows the schema."
        );
        if let Ok(value) = self.exchange(&mut conversation, &repair, &parse).await? {
            return Ok(value);
        }
        // This conversation went off track. A new one gets the rules again.
        tracing::warn!("still not usable; starting a new conversation");
        self.new_conversation(&mut conversation).await?;
        self.exchange(&mut conversation, prompt, &parse)
            .await?
            .map_err(|error| {
                BrainError::InvalidResponse(format!(
                    "the chat did not produce usable JSON, even in a new conversation: {error}"
                ))
            })
    }
}

/// Put the cursor at the end, so that Enter does not replace the selection.
const FOCUS_END_BODY: &str = r#"
  const el = composer();
  if (!el) return false;
  el.focus();
  try {
    if ('value' in el && typeof el.setSelectionRange === 'function') el.setSelectionRange(el.value.length, el.value.length);
    else { const s = window.getSelection(); s.selectAllChildren(el); s.collapseToEnd(); }
  } catch (x) {}
  return true;
"#;

#[async_trait]
impl BrainProvider for ChatBrain {
    fn name(&self) -> &str {
        &self.name
    }

    async fn ask_text(&self, prompt: &str) -> Result<String, BrainError> {
        // Plain-text turn through the same marked conversation: no JSON
        // format instruction (that is ask_json's contract via compose)
        // and completion is stability-based, not JSON-parse-based — a
        // chat answer is prose, not a schema. The caller strips
        // fences if the chat wrapped the reply anyway.
        let mut conversation = self.conversation.lock().await;
        if conversation.is_full() {
            self.new_conversation(&mut conversation).await?;
        }
        let turn = format!("t-{}", short_id());
        let message = conversation.compose(prompt, &turn, false);
        let reply = self.send_and_read(&message, false).await?;
        conversation.turns += 1;
        conversation.chars += message.len() + reply.len();
        Ok(reply)
    }

    async fn analyze(
        &self,
        _raw_goal: &str,
        _baseline: &TaskSpec,
        prompt: &str,
    ) -> Result<GoalAnalysis, BrainError> {
        self.ask_json(prompt, protocol::parse_goal_analysis).await
    }

    async fn decide(&self, prompt: &str, world: &WorldState) -> Result<BrainDecision, BrainError> {
        self.ask_json(prompt, |text| protocol::parse_decision(text, world))
            .await
    }

    async fn readiness(&self) -> Result<BrainReadiness, BrainError> {
        let probe = if self.settled.load(Ordering::SeqCst) {
            self.probe().await?
        } else {
            self.wait_for_composer(Duration::from_secs(12)).await?;
            // The sign-in button can appear a moment after the message box.
            tokio::time::sleep(Duration::from_millis(900)).await;
            self.settled.store(true, Ordering::SeqCst);
            self.probe().await?
        };
        self.judge(&probe).await
    }

    fn accept_as_is(&self) {
        self.signed_out_is_fine.store(true, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_sites_have_their_own_selectors_and_a_general_fallback() {
        for (url, input) in [
            ("https://chatgpt.com/c/1", "prompt-textarea"),
            ("https://gemini.google.com/app", "rich-textarea"),
            ("https://claude.ai/chat/1", "contenteditable"),
            ("https://chat.deepseek.com/", "textarea"),
        ] {
            let selectors = chat_selectors_for_url(url);
            assert!(selectors.input[0].contains(input), "{url}");
            assert_eq!(selectors.input.len(), 2, "{url}");
            assert_eq!(selectors.response.len(), 2, "{url}");
        }
        assert_eq!(chat_selectors_for_url("https://chat.example.org/").input, vec![GENERAL_INPUT]);
    }

    #[test]
    fn markers_cover_the_chat_and_nothing_else() {
        let markers = brain_markers_for_url("https://chatgpt.com/");
        let hit = |url: &str| markers.iter().any(|m| url_matches_marker(url, m));
        assert!(hit("https://chatgpt.com/c/123"));
        assert!(hit("https://chat.openai.com/"));
        assert!(!hit("https://www.google.com/search?q=chatgpt.com"));
        assert!(!hit("https://notchatgpt.com/"));
        // A chat on this computer reserves its own port only.
        let local = brain_markers_for_url("http://127.0.0.1:3000/chat");
        assert_eq!(local, vec!["http://127.0.0.1:3000".to_string()]);
        assert!(!url_matches_marker("http://127.0.0.1:4000/", &local[0]));
    }

    #[test]
    fn rules_are_sent_once_per_conversation() {
        let prompt = format!("{DECISION_HEADER}\n\n## CURRENT OBJECTIVE\nfind a monitor");
        let mut conversation = Conversation::default();
        let first = conversation.compose(&prompt, "t-1", true);
        assert!(first.starts_with("[Teachflow message t-1]"));
        assert!(first.contains(DECISION_HEADER));
        assert!(first.contains("\"turn\": \"t-1\""));
        conversation.knows_rules = true;
        let second = conversation.compose(&prompt, "t-2", true);
        assert!(!second.contains("DECISION SCHEMA"));
        assert!(second.contains("find a monitor"));
        assert!(second.len() + 3_000 < first.len());
        // Prompts without the rules (the analysis) always go out complete.
        assert!(conversation.compose("Analyse this", "t-3", true).contains("Analyse this"));
    }

    #[test]
    fn an_answer_to_another_message_is_rejected() {
        assert!(check_turn(r#"{"turn":"t-2","note":"x"}"#, "t-2").is_ok());
        assert!(check_turn(r#"{"note":"x"}"#, "t-2").is_ok());
        assert!(check_turn(r#"{"turn":"3"}"#, "t-2").is_ok());
        assert!(check_turn(r#"{"turn":"t-1","note":"x"}"#, "t-2").is_err());
    }

    #[test]
    fn limits_wait_for_the_user_and_errors_are_retried() {
        for text in [
            "Too many requests, try again later",
            "You've reached the Free plan limit",
            "لقد وصلت إلى الحد الأقصى للرسائل",
        ] {
            assert!(
                matches!(chat_problem(text), Some(BrainError::NeedsUser(h)) if h.kind == BrainHandoffKind::UsageLimit),
                "{text}"
            );
        }
        assert!(matches!(chat_problem("حدث خطأ أثناء التوليد"), Some(BrainError::Request(_))));
        assert!(chat_problem("Here is the JSON you asked for").is_none());
    }

    #[test]
    fn page_scripts_have_no_placeholders_left() {
        let selectors = chat_selectors_for_url("https://chatgpt.com/");
        for body in [PROBE_BODY, READ_BODY, FOCUS_BODY, FOCUS_END_BODY, SEND_BODY] {
            let script = page_script(&selectors, body);
            assert!(!script.contains("__SELECTORS__") && !script.contains("__MARK__"));
            assert!(script.starts_with("(() => {") && script.ends_with("})()"));
        }
    }
}

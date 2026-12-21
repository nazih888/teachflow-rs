//! Brain providers that talk to real models.
//!
//!  - [`HttpBrain`] — any OpenAI-compatible `/chat/completions` endpoint.
//!  - [`ChatBrain`] — experimental: drives a web chat UI (ChatGPT, Gemini,
//!    Claude, DeepSeek or a generic chat page) in an authorized Chrome tab
//!    through raw CDP, without any API key.
//!  - [`DemoBrain`] — deterministic world-aware brain used by the offline demo
//!    and mock mode; it inspects the world state on every turn so it works with
//!    any goal and with the in-memory `MockComputer`.

use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use teachflow_computer::BrowserAdapter;
use teachflow_core::intent::baseline_plan;
use teachflow_core::protocol;
use teachflow_core::provider::{BrainError, BrainProvider};
use teachflow_core::types::*;

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Resolve the chat-completions URL for an OpenAI-compatible base URL.
///
/// Rules:
///  - if it already ends with `/chat/completions`, keep it;
///  - if any path segment is a version segment (`v1`, `v1beta`, `v2`, ...),
///    append `/chat/completions`;
///  - otherwise append `/v1/chat/completions`.
pub fn resolve_chat_endpoint(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_lowercase();
    if lower.ends_with("/chat/completions") {
        return trimmed.to_string();
    }
    let path = url::Url::parse(trimmed)
        .map(|u| u.path().to_string())
        .unwrap_or_else(|_| {
            // Not a full URL: inspect the raw text after the authority.
            trimmed
                .split_once("://")
                .map(|(_, rest)| rest.split_once('/').map(|(_, p)| format!("/{p}")).unwrap_or_default())
                .unwrap_or_else(|| trimmed.to_string())
        });
    let has_version_segment = path.split('/').any(|seg| {
        let mut chars = seg.chars();
        matches!(chars.next(), Some('v') | Some('V'))
            && chars.next().map(|c| c.is_ascii_digit()).unwrap_or(false)
    });
    if has_version_segment {
        format!("{trimmed}/chat/completions")
    } else {
        format!("{trimmed}/v1/chat/completions")
    }
}

/// Extract the assistant text from an OpenAI-compatible chat response.
pub fn extract_chat_content(value: &Value) -> Result<String, String> {
    let choice = value
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
        .ok_or_else(|| "response did not contain a 'choices' array".to_string())?;

    if let Some(message) = choice.get("message") {
        if let Some(content) = message.get("content") {
            if let Some(text) = content.as_str() {
                if !text.trim().is_empty() {
                    return Ok(text.to_string());
                }
            }
            if let Some(parts) = content.as_array() {
                let mut out = String::new();
                for part in parts {
                    if let Some(text) = part.as_str() {
                        out.push_str(text);
                    } else if let Some(text) = part
                        .get("text")
                        .and_then(|t| t.as_str())
                        .or_else(|| part.get("content").and_then(|t| t.as_str()))
                    {
                        out.push_str(text);
                    }
                }
                if !out.trim().is_empty() {
                    return Ok(out);
                }
            }
        }
        // Some reasoning models return the answer in a separate field.
        if let Some(text) = message.get("reasoning_content").and_then(|v| v.as_str()) {
            if !text.trim().is_empty() {
                return Ok(text.to_string());
            }
        }
    }
    if let Some(text) = choice.get("text").and_then(|t| t.as_str()) {
        if !text.trim().is_empty() {
            return Ok(text.to_string());
        }
    }
    Err("response had no assistant message content".to_string())
}

// ---------------------------------------------------------------------------
// HttpBrain — OpenAI-compatible endpoint
// ---------------------------------------------------------------------------

pub struct HttpBrain {
    client: reqwest::Client,
    endpoint: String,
    api_key: Option<String>,
    model: String,
    temperature: f32,
    max_tokens: u32,
    name: String,
}

impl HttpBrain {
    pub fn new(
        base_url: &str,
        api_key: Option<String>,
        model: impl Into<String>,
        temperature: f32,
        max_tokens: u32,
    ) -> Result<Self, BrainError> {
        let endpoint = resolve_chat_endpoint(base_url);
        if endpoint.is_empty() {
            return Err(BrainError::NotConfigured(
                "HTTP brain needs a base URL (for example https://api.openai.com/v1)".into(),
            ));
        }
        let model = model.into();
        if model.trim().is_empty() {
            return Err(BrainError::NotConfigured(
                "HTTP brain needs a model name (for example gpt-4o-mini)".into(),
            ));
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(180))
            .build()
            .map_err(|e| BrainError::Request(format!("cannot build HTTP client: {e}")))?;
        Ok(Self {
            client,
            endpoint,
            api_key: api_key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty()),
            name: format!("http:{model}"),
            model,
            temperature,
            max_tokens,
        })
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    async fn complete(&self, prompt: &str) -> Result<String, BrainError> {
        let body = json!({
            "model": self.model,
            "temperature": self.temperature,
            "max_tokens": self.max_tokens,
            "messages": [
                {
                    "role": "system",
                    "content": "You are Teachflow's reasoning core. Follow the response format in the user message exactly and reply with only one valid JSON object."
                },
                { "role": "user", "content": prompt }
            ]
        });
        let mut request = self.client.post(&self.endpoint).json(&body);
        if let Some(key) = &self.api_key {
            request = request.bearer_auth(key);
        }
        let response = request
            .send()
            .await
            .map_err(|e| BrainError::Request(format!("POST {} failed: {e}", self.endpoint)))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|e| BrainError::Request(format!("cannot read response body: {e}")))?;
        if !status.is_success() {
            return Err(BrainError::Request(format!(
                "model endpoint returned HTTP {}: {}",
                status.as_u16(),
                clip(text.trim(), 400)
            )));
        }
        let value: Value = serde_json::from_str(&text)
            .map_err(|e| BrainError::InvalidResponse(format!("response was not JSON: {e}")))?;
        extract_chat_content(&value).map_err(BrainError::InvalidResponse)
    }

    async fn ask_json<T>(
        &self,
        prompt: &str,
        parse: impl Fn(&str) -> Result<T, String>,
    ) -> Result<T, BrainError> {
        let reply = self.complete(prompt).await?;
        match parse(&reply) {
            Ok(value) => Ok(value),
            Err(first_error) => {
                tracing::warn!(error = %first_error, "model reply failed to parse; retrying once with a repair instruction");
                let repair = format!(
                    "{prompt}\n\n---\nYour previous reply could not be used: {first_error}\nReply again with ONLY the single valid JSON object required above. No markdown fences, no prose."
                );
                let second = self.complete(&repair).await?;
                parse(&second).map_err(|err| {
                    BrainError::InvalidResponse(format!(
                        "model reply was still invalid after one repair attempt: {err}"
                    ))
                })
            }
        }
    }
}

#[async_trait]
impl BrainProvider for HttpBrain {
    fn name(&self) -> &str {
        &self.name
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
}

// ---------------------------------------------------------------------------
// ChatBrain — experimental, drives a web chat UI through CDP
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatSelectors {
    pub input: String,
    pub response: String,
    pub send: String,
    pub busy: String,
}

/// Selectors mirror the legacy desktop app's `chat-bridge.ts`.
pub fn chat_selectors_for_url(url: &str) -> ChatSelectors {
    let host = url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_lowercase()))
        .unwrap_or_default();
    match host.as_str() {
        "chatgpt.com" | "chat.openai.com" => ChatSelectors {
            input: r#"[data-composer-markdown][contenteditable="true"],#prompt-textarea"#.into(),
            response: r#"[data-content-search-unit-key$=":assistant"],[data-message-author-role="assistant"]"#.into(),
            send: r#"form button[type="submit"][aria-label="Send"],[data-testid="send-button"],button[aria-label*="Send" i],button[aria-label*="Submit" i]"#.into(),
            busy: r#"[data-testid="stop-button"],button[aria-label*="Stop"]"#.into(),
        },
        "gemini.google.com" => ChatSelectors {
            input: r#"rich-textarea [contenteditable="true"]"#.into(),
            response: "model-response .model-response-text".into(),
            send: "button.send-button".into(),
            busy: r#"button[aria-label="Stop response"]"#.into(),
        },
        "claude.ai" => ChatSelectors {
            input: r#"[contenteditable="true"]"#.into(),
            response: ".font-claude-message".into(),
            send: r#"button[aria-label*="Send Message"]"#.into(),
            busy: r#"button[aria-label*="Stop"]"#.into(),
        },
        "chat.deepseek.com" => ChatSelectors {
            input: "textarea".into(),
            response: ".ds-markdown:not(.ds-think-content .ds-markdown)".into(),
            send: r#"button[type="submit"], [role="button"][aria-label*="Send" i]"#.into(),
            busy: r#"[aria-label*="Stop" i], [aria-label*="停止"], [aria-label*="إيقاف"]"#.into(),
        },
        _ => ChatSelectors {
            input: r#"textarea, [contenteditable]:not([contenteditable="false"])"#.into(),
            response: r#"[data-message-author-role="assistant"],[data-role="assistant"],[data-author="assistant"],.assistant-message,.ds-markdown,.markdown,.prose"#.into(),
            send: r#"button[aria-label*="Send" i], button[aria-label*="Submit" i], button[title*="Send" i]"#.into(),
            busy: r#"button[aria-label*="Stop" i], button[title*="Stop" i]"#.into(),
        },
    }
}

fn looks_like_chat_problem(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "too frequent",
        "too many messages",
        "too many requests",
        "rate limit",
        "rate-limit",
        "try again later",
        "stream error",
        "network error",
        "something went wrong",
        "طلبات كثيرة",
        "رسائل كثيرة",
        "请求过于频繁",
        "حدث خطأ",
        "خطأ في البث",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn visible_helper() -> &'static str {
    "const __v = (e) => !!(e.getClientRects().length && getComputedStyle(e).visibility !== 'hidden' && !e.closest('[aria-hidden=\"true\"]'));"
}

fn read_state_js(selectors: &ChatSelectors) -> String {
    let response = serde_json::to_string(&selectors.response).unwrap_or_else(|_| "\"\"".into());
    let busy = serde_json::to_string(&selectors.busy).unwrap_or_else(|_| "\"\"".into());
    let mut js = String::new();
    js.push_str("(() => { ");
    js.push_str(visible_helper());
    js.push_str(" const q = (s) => { try { return Array.from(document.querySelectorAll(s)).filter(__v); } catch (e) { return []; } };");
    js.push_str(&format!(" const responses = q({response});"));
    js.push_str(" const last = responses.length ? responses[responses.length - 1] : null;");
    js.push_str(" const text = last ? String(last.innerText || last.textContent || '').trim() : '';");
    js.push_str(&format!(" const busy = q({busy}).length > 0;"));
    js.push_str(" const body = String(document.body ? (document.body.innerText || '') : '');");
    js.push_str(" const m = body.match(/messages? too frequent|too many (?:messages|requests)|rate.?limit|try again later|stream error|network error|something went wrong|طلبات كثيرة|رسائل كثيرة|请求过于频繁|حدث خطأ|خطأ في البث/i);");
    js.push_str(" return { count: responses.length, text: text, busy: busy, notice: m ? m[0] : '' }; })()");
    js
}

fn focus_input_js(input_selector: &str) -> String {
    let input = serde_json::to_string(input_selector).unwrap_or_else(|_| "\"\"".into());
    let mut js = String::new();
    js.push_str("(() => { ");
    js.push_str(visible_helper());
    js.push_str(&format!(" let el = null; try {{ el = Array.from(document.querySelectorAll({input})).find(__v); }} catch (e) {{}}"));
    js.push_str(" if (!el) return false;");
    js.push_str(" el.focus();");
    js.push_str(" if ('value' in el && typeof el.select === 'function') { try { el.select(); } catch (e) {} }");
    js.push_str(" else { try { const r = document.createRange(); r.selectNodeContents(el); const s = window.getSelection(); s.removeAllRanges(); s.addRange(r); } catch (e) {} }");
    js.push_str(" return true; })()");
    js
}

fn click_send_js(send_selector: &str) -> String {
    let send = serde_json::to_string(send_selector).unwrap_or_else(|_| "\"\"".into());
    let mut js = String::new();
    js.push_str("(() => { ");
    js.push_str(visible_helper());
    js.push_str(&format!(" let buttons = []; try {{ buttons = Array.from(document.querySelectorAll({send})).filter(__v); }} catch (e) {{}}"));
    js.push_str(" const b = buttons.find((x) => !x.disabled && x.getAttribute('aria-disabled') !== 'true');");
    js.push_str(" if (!b) return false; b.click(); return true; })()");
    js
}

#[derive(Debug, Clone, Default)]
struct ChatReadState {
    count: usize,
    text: String,
    busy: bool,
    notice: String,
}

impl ChatReadState {
    fn from_value(value: &Value) -> Result<Self, String> {
        if !value.is_object() {
            return Err(format!("unexpected chat state value: {}", clip(&value.to_string(), 120)));
        }
        Ok(Self {
            count: value.get("count").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
            text: value.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            busy: value.get("busy").and_then(|v| v.as_bool()).unwrap_or(false),
            notice: value.get("notice").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        })
    }
}

pub struct ChatBrain {
    browser: Arc<BrowserAdapter>,
    tab_id: String,
    selectors: ChatSelectors,
    timeout: Duration,
    name: String,
}

impl ChatBrain {
    pub fn new(
        browser: Arc<BrowserAdapter>,
        tab_id: impl Into<String>,
        page_url: &str,
        timeout: Duration,
    ) -> Self {
        Self {
            browser,
            tab_id: tab_id.into(),
            selectors: chat_selectors_for_url(page_url),
            timeout,
            name: "chat:web-ui".to_string(),
        }
    }

    async fn read_state(&self) -> Result<ChatReadState, BrainError> {
        let value = self
            .browser
            .evaluate(&self.tab_id, &read_state_js(&self.selectors))
            .await
            .map_err(|e| BrainError::Request(format!("cannot read chat state: {e}")))?;
        ChatReadState::from_value(&value).map_err(BrainError::InvalidResponse)
    }

    async fn wait_until_idle(&self, mut state: ChatReadState) -> Result<ChatReadState, BrainError> {
        let deadline = Instant::now() + Duration::from_secs(45);
        while state.busy && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(500)).await;
            state = self.read_state().await?;
        }
        if state.busy {
            return Err(BrainError::Request(
                "the chat page is still generating a previous response; wait for it to finish".into(),
            ));
        }
        Ok(state)
    }

    async fn send_and_read(&self, prompt: &str) -> Result<String, BrainError> {
        let baseline = self.wait_until_idle(self.read_state().await?).await?;

        // Focus and select the composer, then insert the prompt as real text input.
        let focused = self
            .browser
            .evaluate(&self.tab_id, &focus_input_js(&self.selectors.input))
            .await
            .map_err(|e| BrainError::Request(format!("cannot focus the chat input: {e}")))?;
        if focused.as_bool() != Some(true) {
            return Err(BrainError::Request(
                "could not find a visible chat input box in the brain tab (sign in or open a conversation first)".into(),
            ));
        }
        self.browser
            .call_cdp(
                &self.tab_id,
                "Input.insertText",
                json!({ "text": prompt }),
            )
            .await
            .map_err(|e| BrainError::Request(format!("cannot type into the chat input: {e}")))?;
        tokio::time::sleep(Duration::from_millis(300)).await;

        let clicked = self
            .browser
            .evaluate(&self.tab_id, &click_send_js(&self.selectors.send))
            .await
            .map_err(|e| BrainError::Request(format!("cannot press the chat send button: {e}")))?;
        if clicked.as_bool() != Some(true) {
            // Fallback for editors that send on Enter (e.g. DeepSeek).
            let _ = self
                .browser
                .call_cdp(
                    &self.tab_id,
                    "Input.dispatchKeyEvent",
                    json!({
                        "type": "keyDown", "key": "Enter", "code": "Enter",
                        "windowsVirtualKeyCode": 13, "nativeVirtualKeyCode": 13, "text": "\r"
                    }),
                )
                .await;
            let _ = self
                .browser
                .call_cdp(
                    &self.tab_id,
                    "Input.dispatchKeyEvent",
                    json!({ "type": "keyUp", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13 }),
                )
                .await;
        }

        let started = Instant::now();
        let mut last_text = String::new();
        let mut stable_polls = 0u32;
        let mut problem_polls = 0u32;
        loop {
            tokio::time::sleep(Duration::from_millis(600)).await;
            let state = match self.read_state().await {
                Ok(state) => state,
                Err(_) if started.elapsed() < self.timeout => continue,
                Err(err) => return Err(err),
            };
            let changed = state.count > baseline.count
                || (!state.text.is_empty() && state.text != baseline.text);
            if !changed {
                if looks_like_chat_problem(&state.notice) {
                    problem_polls += 1;
                    if problem_polls >= 3 {
                        return Err(BrainError::Request(format!(
                            "chat UI reported a problem: {}",
                            clip(&state.notice, 160)
                        )));
                    }
                }
                if started.elapsed() >= self.timeout {
                    let suffix = if state.notice.is_empty() {
                        String::new()
                    } else {
                        format!(" (page notice: {})", clip(&state.notice, 160))
                    };
                    return Err(BrainError::Request(format!(
                        "no reply appeared in the chat page within {}s{suffix}",
                        self.timeout.as_secs()
                    )));
                }
                continue;
            }
            if state.busy || state.text.is_empty() {
                stable_polls = 0;
                last_text = state.text;
                if started.elapsed() >= self.timeout {
                    return Err(BrainError::Request(format!(
                        "the chat reply did not finish within {}s",
                        self.timeout.as_secs()
                    )));
                }
                continue;
            }
            if state.text == last_text {
                stable_polls += 1;
            } else {
                last_text = state.text.clone();
                stable_polls = 0;
            }
            if stable_polls >= 2 {
                return Ok(last_text);
            }
            if started.elapsed() >= self.timeout {
                return Err(BrainError::Request(format!(
                    "the chat reply did not stabilize within {}s",
                    self.timeout.as_secs()
                )));
            }
        }
    }

    async fn ask_json<T>(
        &self,
        prompt: &str,
        parse: impl Fn(&str) -> Result<T, String>,
    ) -> Result<T, BrainError> {
        let reply = self.send_and_read(prompt).await?;
        match parse(&reply) {
            Ok(value) => Ok(value),
            Err(first_error) => {
                tracing::warn!(error = %first_error, "chat reply failed to parse; retrying once with a repair instruction");
                let repair = format!(
                    "Your previous reply could not be used: {first_error}. Reply again with ONLY the single valid JSON object required by the instructions above — no markdown fences and no commentary."
                );
                let second = self.send_and_read(&repair).await?;
                parse(&second).map_err(|err| {
                    BrainError::InvalidResponse(format!(
                        "chat reply was still invalid after one repair attempt: {err}"
                    ))
                })
            }
        }
    }
}

#[async_trait]
impl BrainProvider for ChatBrain {
    fn name(&self) -> &str {
        &self.name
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
}

// ---------------------------------------------------------------------------
// DemoBrain — deterministic, world-aware, offline
// ---------------------------------------------------------------------------

/// Deterministic brain for the offline demo and `--mock` mode.
///
/// It inspects the world on every turn: open a page, type a query into the
/// first text box, press the search button, record findings that satisfy every
/// active requirement and deliverable with evidence, then finish.
pub struct DemoBrain {
    name: String,
    turns: AtomicU32,
}

impl DemoBrain {
    pub fn new() -> Self {
        Self {
            name: "demo".to_string(),
            turns: AtomicU32::new(0),
        }
    }

    fn search_element(obs: &Observation) -> Option<UIElement> {
        let visible = |e: &&UIElement| e.visible && e.enabled && !e.secret;
        obs.elements
            .iter()
            .filter(visible)
            .find(|e| {
                matches!(e.role.as_str(), "textbox" | "searchbox")
                    && !e.readonly
            })
            .cloned()
    }

    fn button_element(obs: &Observation) -> Option<UIElement> {
        let visible = |e: &&UIElement| e.visible && e.enabled && !e.secret;
        obs.elements
            .iter()
            .filter(visible)
            .find(|e| {
                e.role == "button"
                    && format!("{} {}", e.label, e.text).to_lowercase().contains("search")
            })
            .or_else(|| obs.elements.iter().filter(visible).find(|e| e.role == "button"))
            .cloned()
    }
}

impl Default for DemoBrain {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl BrainProvider for DemoBrain {
    fn name(&self) -> &str {
        &self.name
    }

    async fn analyze(
        &self,
        raw_goal: &str,
        baseline: &TaskSpec,
        _prompt: &str,
    ) -> Result<GoalAnalysis, BrainError> {
        let spec = baseline.clone();
        let mut analysis = GoalAnalysis {
            task_spec: spec.clone(),
            initial_plan: baseline_plan(&spec),
            needs_clarification: false,
            clarification_questions: Vec::new(),
        };
        if analysis.task_spec.objective.trim().is_empty() {
            analysis.task_spec.objective = raw_goal.trim().to_string();
        }
        Ok(analysis)
    }

    async fn decide(&self, _prompt: &str, world: &WorldState) -> Result<BrainDecision, BrainError> {
        self.turns.fetch_add(1, Ordering::SeqCst);

        // 1. Make sure an authorized page is open.
        let Some(tab_id) = world.active_or_first_tab() else {
            return Ok(BrainDecision {
                state_assessment: "No authorized tab is open yet.".into(),
                action: Some(ComputerAction::OpenTab {
                    url: "https://shop.example/monitors".into(),
                    name: Some("Shop".into()),
                }),
                purpose: "Open the shop page to start comparing monitors".into(),
                expected_outcome: Some(ExpectedOutcome {
                    kind: OutcomeKind::StateChanged,
                    description: "The shop page is open and observable".into(),
                    target: None,
                    evidence_keywords: vec![],
                }),
                confidence: 0.9,
                ..Default::default()
            });
        };

        // 2. Search for monitors in the first visible text box.
        let obs = world.last_observation.clone();
        if let Some(obs) = obs.as_ref().filter(|o| o.tab_id == tab_id) {
            if let Some(input) = Self::search_element(obs) {
                let current = input.value.clone().unwrap_or_default();
                if current != "monitors" {
                    return Ok(BrainDecision {
                        state_assessment: format!("The page '{}' has a search field.", obs.title),
                        action: Some(ComputerAction::TypeText {
                            tab_id: tab_id.clone(),
                            ref_id: input.id.clone(),
                            text: "monitors".into(),
                        }),
                        purpose: "Enter 'monitors' into the search field".into(),
                        expected_outcome: Some(ExpectedOutcome {
                            kind: OutcomeKind::StateChanged,
                            description: "The search field accepts the query".into(),
                            target: Some(input.id.clone()),
                            evidence_keywords: vec![],
                        }),
                        confidence: 0.85,
                        ..Default::default()
                    });
                }
            }

            // 3. Click the search button once (the last action is not a click yet).
            let last_was_click = matches!(
                world.execution.last_action.as_ref().map(|r| &r.action),
                Some(ComputerAction::Click { .. })
            );
            if let Some(button) = Self::button_element(obs) {
                if !last_was_click {
                    return Ok(BrainDecision {
                        state_assessment: "The search query is entered; submit it.".into(),
                        action: Some(ComputerAction::Click {
                            tab_id: tab_id.clone(),
                            ref_id: button.id.clone(),
                        }),
                        purpose: format!("Click [{}] to run the search", button.id),
                        expected_outcome: Some(ExpectedOutcome {
                            kind: OutcomeKind::StateChanged,
                            description: "Search results replace the page state".into(),
                            target: Some(button.id.clone()),
                            evidence_keywords: vec![],
                        }),
                        confidence: 0.85,
                        ..Default::default()
                    });
                }
            }
        } else if obs.is_none() {
            return Ok(BrainDecision {
                state_assessment: "The active tab has not been observed yet.".into(),
                action: Some(ComputerAction::Observe {
                    tab_id: Some(tab_id.clone()),
                    mode: Some(ObserveMode::Compact),
                }),
                purpose: "Observe the active tab".into(),
                confidence: 0.8,
                ..Default::default()
            });
        }

        // 4. Record findings, satisfy every active requirement and deliverable.
        if world.knowledge.facts.is_empty() {
            let evidence = "Observed the shop results page: Monitor A ($249, 27\", USB-C), Monitor B ($279, 27\", USB-C + HDMI), Monitor C ($299, 32\", 4K).";
            let requirement_updates: Vec<RequirementUpdate> = world
                .spec
                .all_requirements()
                .map(|r| RequirementUpdate {
                    id: r.id.clone(),
                    satisfied: Some(true),
                    removed: None,
                    evidence: Some(format!("Verified from the observed page — {}", r.description)),
                })
                .collect();
            let deliverable_updates: Vec<DeliverableUpdate> = world
                .spec
                .deliverables
                .iter()
                .map(|d| DeliverableUpdate {
                    id: d.id.clone(),
                    completed: Some(true),
                    evidence: Some(format!("Produced and checked — {}", d.description)),
                })
                .collect();
            let complete: Vec<String> = world
                .plan
                .pending_steps()
                .iter()
                .map(|s| s.id.clone())
                .collect();
            return Ok(BrainDecision {
                turn: "record_findings".into(),
                state_assessment: "The search results are visible; record the verified findings and mark the requirements satisfied.".into(),
                plan_update: Some(PlanUpdate {
                    complete,
                    note: Some("Search and comparison finished".into()),
                    ..Default::default()
                }),
                facts: vec![
                    FactDraft {
                        statement: "Monitor A costs $249 and has a 27-inch panel with USB-C.".into(),
                        status: Some(FactStatus::Confirmed),
                        source: Some("shop.example/monitors".into()),
                        evidence: Some(evidence.into()),
                    },
                    FactDraft {
                        statement: "Monitor B costs $279 and adds HDMI to a 27-inch USB-C panel.".into(),
                        status: Some(FactStatus::Confirmed),
                        source: Some("shop.example/monitors".into()),
                        evidence: Some(evidence.into()),
                    },
                    FactDraft {
                        statement: "Monitor C costs $299 and offers a 32-inch 4K panel.".into(),
                        status: Some(FactStatus::Confirmed),
                        source: Some("shop.example/monitors".into()),
                        evidence: Some(evidence.into()),
                    },
                ],
                requirement_updates,
                deliverable_updates,
                note: Some("Recorded verified findings and linked evidence to every requirement and deliverable.".into()),
                confidence: 0.9,
                ..Default::default()
            });
        }

        // 5. Finish with the verified result.
        let message = format!(
            "Completed: {}. I opened the shop page, searched for monitors, and compared three candidates: \
             Monitor A ($249, 27-inch, USB-C), Monitor B ($279, 27-inch, USB-C + HDMI) and Monitor C ($299, 32-inch 4K). \
             All three are within budget. Recommendation: Monitor A is the best value for a single-cable desk setup; \
             choose Monitor C if a larger 4K panel matters more than price. Every requirement was checked against the observed page.",
            world.spec.objective.trim()
        );
        Ok(BrainDecision {
            turn: "finish".into(),
            state_assessment: "Every requirement and deliverable is satisfied with evidence; the task is complete.".into(),
            action: Some(ComputerAction::Finish { message }),
            purpose: "Deliver the verified comparison and recommendation".into(),
            confidence: 0.95,
            ..Default::default()
        })
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use axum::routing::post;
    use axum::{Json, Router};
    use std::sync::atomic::AtomicUsize;
    use std::sync::Mutex;
    use teachflow_core::intent::baseline_spec;
    use teachflow_core::world;

    #[test]
    fn endpoint_resolution_handles_common_base_urls() {
        assert_eq!(
            resolve_chat_endpoint("https://api.openai.com/v1"),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            resolve_chat_endpoint("https://api.openai.com/v1/"),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            resolve_chat_endpoint("https://api.deepseek.com"),
            "https://api.deepseek.com/v1/chat/completions"
        );
        assert_eq!(
            resolve_chat_endpoint("https://generativelanguage.googleapis.com/v1beta/openai"),
            "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"
        );
        assert_eq!(
            resolve_chat_endpoint("http://127.0.0.1:8080/v1/chat/completions"),
            "http://127.0.0.1:8080/v1/chat/completions"
        );
        assert_eq!(
            resolve_chat_endpoint("http://localhost:11434/v1"),
            "http://localhost:11434/v1/chat/completions"
        );
    }

    #[test]
    fn content_extraction_handles_string_parts_and_text() {
        let string_body = json!({"choices": [{"message": {"role": "assistant", "content": "{\"a\":1}"}}]});
        assert_eq!(extract_chat_content(&string_body).unwrap(), "{\"a\":1}");
        let parts_body = json!({"choices": [{"message": {"content": [{"type": "text", "text": "hello "}, {"type": "text", "text": "world"}]}}]});
        assert_eq!(extract_chat_content(&parts_body).unwrap(), "hello world");
        let legacy = json!({"choices": [{"text": "legacy"}]});
        assert_eq!(extract_chat_content(&legacy).unwrap(), "legacy");
        assert!(extract_chat_content(&json!({"choices": []})).is_err());
    }

    #[test]
    fn chat_selectors_cover_known_hosts_and_fallback() {
        assert!(chat_selectors_for_url("https://chatgpt.com/c/1").input.contains("prompt-textarea"));
        assert!(chat_selectors_for_url("https://gemini.google.com/app").input.contains("rich-textarea"));
        assert!(chat_selectors_for_url("https://claude.ai/chat/1").response.contains("font-claude-message"));
        assert!(chat_selectors_for_url("https://chat.deepseek.com/").response.contains("ds-markdown"));
        assert!(chat_selectors_for_url("https://chat.example.org/").input.contains("textarea"));
    }

    #[test]
    fn rate_limit_and_problem_markers_are_detected() {
        assert!(looks_like_chat_problem("Too many requests, try again later"));
        assert!(looks_like_chat_problem("Rate limit exceeded"));
        assert!(looks_like_chat_problem("حدث خطأ أثناء التوليد"));
        assert!(!looks_like_chat_problem("Here is the JSON you asked for"));
    }

    const ANALYSIS_JSON: &str = r#"{
      "task_spec": {
        "objective": "Find three monitors under $300",
        "intent_summary": "Find monitors and compare them",
        "explicit_requirements": [{"description": "Find three monitors under $300"}],
        "implicit_requirements": [],
        "preferences": [],
        "constraints": [{"description": "Budget: 300 USD", "hard": true}],
        "deliverables": [{"description": "A comparison", "kind": "comparison"}],
        "prohibited_actions": [],
        "unknowns": [],
        "assumptions": [],
        "completion_criteria": []
      },
      "initial_plan": [{"title": "Search the shop", "description": "Open the shop and search", "depends_on": [], "goal_refs": [], "verification": false}],
      "needs_clarification": false,
      "clarification_questions": []
    }"#;

    const DECISION_JSON: &str = r#"{
      "state_assessment": "The shop page is open",
      "action": {"tool": "type_text", "tab_id": "tab1", "ref": "e1", "text": "monitors"},
      "purpose": "Search for monitors",
      "expected_outcome": {"kind": "state_changed", "description": "The query is entered"},
      "confidence": 0.9
    }"#;

    #[derive(Clone)]
    struct MockState {
        calls: Arc<AtomicUsize>,
        replies: Arc<Mutex<Vec<String>>>,
        last_auth: Arc<Mutex<Option<String>>>,
    }

    async fn chat_handler(State(state): State<MockState>, headers: axum::http::HeaderMap, Json(_body): Json<Value>) -> Json<Value> {
        state.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(auth) = headers.get("authorization").and_then(|v| v.to_str().ok()) {
            *state.last_auth.lock().unwrap() = Some(auth.to_string());
        }
        let reply = {
            let mut replies = state.replies.lock().unwrap();
            if replies.is_empty() {
                "{}".to_string()
            } else {
                replies.remove(0)
            }
        };
        Json(json!({"choices": [{"message": {"role": "assistant", "content": reply}}]}))
    }

    async fn spawn_mock(replies: Vec<&str>) -> (String, MockState) {
        let state = MockState {
            calls: Arc::new(AtomicUsize::new(0)),
            replies: Arc::new(Mutex::new(replies.into_iter().map(str::to_string).collect())),
            last_auth: Arc::new(Mutex::new(None)),
        };
        let app = Router::new()
            .route("/v1/chat/completions", post(chat_handler))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), state)
    }

    #[tokio::test]
    async fn http_brain_parses_analysis_and_decision() {
        let (base, state) = spawn_mock(vec![ANALYSIS_JSON, DECISION_JSON]).await;
        let brain = HttpBrain::new(&base, Some("sk-test-key".into()), "test-model", 0.1, 800).unwrap();
        assert_eq!(brain.endpoint(), format!("{base}/v1/chat/completions"));
        let baseline = baseline_spec("Find three monitors under $300");
        let analysis = brain.analyze("Find three monitors under $300", &baseline, "analyze").await.unwrap();
        assert!(analysis.task_spec.objective.contains("monitors"));
        assert_eq!(analysis.initial_plan.len(), 1);

        let mut world = WorldState::new("t", "g", baseline, GoalGraph::default(), PermissionState::default());
        world.environment.active_tab_id = Some("tab1".into());
        let decision = brain.decide("decide", &world).await.unwrap();
        assert_eq!(decision.purpose, "Search for monitors");
        assert!(matches!(decision.action, Some(ComputerAction::TypeText { .. })));
        assert_eq!(state.calls.load(Ordering::SeqCst), 2);
        assert_eq!(state.last_auth.lock().unwrap().as_deref(), Some("Bearer sk-test-key"));
    }

    #[tokio::test]
    async fn http_brain_retries_once_on_parse_failure() {
        let (base, state) = spawn_mock(vec![
            "I think we should search for monitors.",
            DECISION_JSON,
            "still not json",
            "still not json at all",
        ])
        .await;
        let brain = HttpBrain::new(&base, None, "test-model", 0.0, 400).unwrap();
        let world = WorldState::new(
            "t",
            "g",
            baseline_spec("Find monitors"),
            GoalGraph::default(),
            PermissionState::default(),
        );
        let decision = brain.decide("decide", &world).await.unwrap();
        assert!(decision.action.is_some());
        assert_eq!(state.calls.load(Ordering::SeqCst), 2);

        // Two invalid replies in a row surface an InvalidResponse error.
        let err = brain.decide("decide", &world).await.unwrap_err();
        assert!(matches!(err, BrainError::InvalidResponse(_)), "unexpected error: {err}");
        assert_eq!(state.calls.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn http_brain_reports_http_errors_and_missing_configuration() {
        assert!(matches!(
            HttpBrain::new("", None, "m", 0.0, 100),
            Err(BrainError::NotConfigured(_))
        ));
        assert!(matches!(
            HttpBrain::new("http://localhost:1", None, "  ", 0.0, 100),
            Err(BrainError::NotConfigured(_))
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async { (axum::http::StatusCode::UNAUTHORIZED, "{\"error\":\"bad key\"}") }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let brain = HttpBrain::new(&format!("http://{addr}"), Some("bad".into()), "m", 0.0, 100).unwrap();
        let err = brain.complete("hi").await.unwrap_err();
        match err {
            BrainError::Request(msg) => assert!(msg.contains("401"), "missing status: {msg}"),
            other => panic!("unexpected error: {other}"),
        }
    }

    #[tokio::test]
    async fn demo_brain_opens_types_clicks_records_and_finishes() {
        let brain = DemoBrain::new();
        let spec = baseline_spec("Compare monitors under $300 and recommend the best one");
        let plan = GoalGraph::from_drafts("g", baseline_plan(&spec));
        let mut world = WorldState::new("t", "g", spec, plan, PermissionState::default());

        let d0 = brain.decide("", &world).await.unwrap();
        assert!(matches!(d0.action, Some(ComputerAction::OpenTab { .. })));

        // Simulate the engine's post-open state.
        let tab = TabInfo {
            id: "mock-tab-1".into(),
            title: "shop.example".into(),
            url: "https://shop.example/monitors".into(),
            is_brain_tab: false,
            authorized: true,
        };
        world::note_tab_created(&mut world, &tab, Some("Shop"));
        fn el(id: &str, role: &str, tag: &str) -> UIElement {
            UIElement {
                id: id.into(),
                role: role.into(),
                label: "Search".into(),
                text: "Search".into(),
                value: None,
                placeholder: Some("Search".into()),
                href: None,
                src: None,
                tag: tag.into(),
                input_type: if role == "textbox" { Some("text".into()) } else { None },
                bounds: Bounds { x: 10.0, y: 10.0, width: 100.0, height: 30.0 },
                visible: true,
                enabled: true,
                checked: None,
                selected: None,
                expanded: None,
                readonly: false,
                secret: false,
                region: None,
                context: None,
                sources: vec!["test".into()],
                confidence: 0.9,
                spatial: SpatialRelations::default(),
            }
        }
        let elements = vec![el("e1", "textbox", "input"), el("e2", "button", "button")];
        let mut obs = teachflow_computer::simple_observation("mock-tab-1", &tab.url, &tab.title, elements);
        obs.tab_id = "mock-tab-1".into();
        world.record_observation(&obs);

        let d1 = brain.decide("", &world).await.unwrap();
        match d1.action {
            Some(ComputerAction::TypeText { ref_id, text, .. }) => {
                assert_eq!(ref_id, "e1");
                assert_eq!(text, "monitors");
            }
            other => panic!("expected type_text, got {other:?}"),
        }

        // After typing, the mock updates the value and the hash.
        obs.elements[0].value = Some("monitors".into());
        obs.content_hash = "hash-after-type".into();
        world.record_observation(&obs);
        let d2 = brain.decide("", &world).await.unwrap();
        assert!(matches!(d2.action, Some(ComputerAction::Click { .. })));

        // After clicking, the engine records the click as the last action.
        let click = ComputerAction::Click { tab_id: "mock-tab-1".into(), ref_id: "e2".into() };
        world::record_action(&mut world, &click, "Clicked [e2]", 3);
        obs.content_hash = "hash-after-click".into();
        world.record_observation(&obs);
        let d3 = brain.decide("", &world).await.unwrap();
        assert!(d3.action.is_none());
        assert!(!d3.requirement_updates.is_empty());
        assert!(!d3.deliverable_updates.is_empty());
        assert!(!d3.facts.is_empty());

        // Engine applies the metadata; now the demo finishes.
        world::apply_decision_updates(&mut world, &d3);
        let d4 = brain.decide("", &world).await.unwrap();
        assert!(matches!(d4.action, Some(ComputerAction::Finish { .. })));
        let message = match d4.action.unwrap() {
            ComputerAction::Finish { message } => message,
            _ => unreachable!(),
        };
        let report = teachflow_core::completion::evaluate_completion(&world, true, Some(&message), None);
        assert!(report.can_finish, "demo should satisfy completion: {:?}", report.limitations);
    }
}

//! Brain providers without a browser.
//!
//!  - [`HttpBrain`] — any OpenAI-compatible `/chat/completions` endpoint.
//!  - The web chat brain lives in [`crate::chat_brain`].
//!  - [`DemoBrain`] — deterministic world-aware brain used by the offline demo
//!    and mock mode; it inspects the world state on every turn so it works with
//!    any goal and with the in-memory `MockComputer`.

use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use teachflow_core::intent::baseline_plan;
use teachflow_core::protocol;
use teachflow_core::provider::{BrainError, BrainProvider, BrainReadiness};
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
/// A model server on this machine or on the home network (Ollama,
/// LM Studio, llama.cpp, an Exo/Mesh LLM cluster, a Petals-style swarm
/// gateway): answers may take minutes on weak hardware, and strict JSON
/// mode is safe to ask for. Private LAN ranges and Tailscale's CGNAT range
/// count as local, so a brain spread across several old PCs gets the same
/// long timeouts and short answers as one on this PC.
pub fn is_local_url(base_url: &str) -> bool {
    let Ok(url) = url::Url::parse(base_url.trim()) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    if matches!(
        host,
        "localhost" | "127.0.0.1" | "::1" | "0.0.0.0" | "host.docker.internal"
    ) {
        return true;
    }
    if host.ends_with(".local") {
        return true;
    }
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        let [a, b, _, _] = ip.octets();
        return matches!(a, 10 | 100) && (a == 10 || (b >= 64 && b <= 127))
            || a == 127
            || (a == 172 && (16..=31).contains(&b))
            || (a == 192 && b == 168);
    }
    // A bare hostname with no dot is a name on the local network
    // (e.g. http://brainbox:8080), never a public site.
    !host.contains('.') && !host.contains(':')
}

/// Which local model fits this much RAM? Advice text, shared by the doctor
/// and tests. Sizes are the usual Q4 downloads; the rule behind every tier:
/// the whole model plus its context must fit in RAM, because token speed is
/// bounded by RAM bandwidth divided by model size, and spilling to a disk
/// (swap) is a cliff, not a slowdown.
pub fn local_model_advice(ram_gb: f64) -> String {
    if ram_gb <= 0.0 {
        return "RAM unknown: start with qwen2.5:1.5b-instruct (Q4, ~1 GB) or BitNet-b1.58-2B-4T (~1.1 GB file, ~1.2 GB RAM, English-strong). The whole model plus context must fit in RAM; swapping to disk is a cliff, not a slowdown.".into();
    }
    if ram_gb < 2.0 {
        format!("About {ram_gb:.0} GB RAM — feather tier (watch-class hardware): run a 1.58-bit ternary model such as BitNet-b1.58-2B-4T via bitnet.cpp/llama.cpp (~1.2 GB RAM total), or a 700M-class GGUF at Q4 (~0.5 GB). Teachflow itself stays light: keep the context at 2048, one step at a time, close every other app. Expect minutes per step — simple goals only, but it genuinely runs.")
    } else if ram_gb < 4.0 {
        format!("About {ram_gb:.0} GB RAM: use a ~1 GB model — qwen2.5:1.5b-instruct (Q4) or BitNet-b1.58-2B-4T (1.58-bit ternary, ~1.2 GB RAM, fast per token, small 4k context, weak non-English). Expect simple steps only, minutes each.")
    } else if ram_gb < 8.0 {
        format!("About {ram_gb:.0} GB RAM: qwen2.5:3b-instruct (Q4, ~2 GB of weights) is the sweet spot; qwen2.5-coder:1.5b for coding-only work. Keep at least 2 GB free so the model never swaps to disk. Speed ceiling is roughly RAM bandwidth divided by model size per token, so smaller really is faster here.")
    } else if ram_gb < 16.0 {
        format!("About {ram_gb:.0} GB RAM: a 7B-class Q4_K_M model (~5 GB, e.g. qwen2.5:7b-instruct or qwen2.5-coder:7b) fits and runs slowly; the 3B is still much faster per step.")
    } else {
        format!("About {ram_gb:.0} GB RAM: 14B-class Q4, or a MoE model that activates only ~3B of its weights per token (fast, but the whole file must still fit in RAM).")
    }
}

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
    /// Ask the server for strict JSON output (local servers only).
    json_mode: bool,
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
        let local = is_local_url(base_url);
        // On a weak CPU every generated token costs real time, and a small
        // model that wanders off at high temperature breaks JSON anyway:
        // keep local answers deterministic and not overlong (each token is
        // seconds on old hardware). Cloud brains keep what was configured.
        // Feather profile: tiny/ternary models (BitNet 1.58-bit, sub-1B)
        // on watch-class hardware. Every token is precious — cap replies
        // hard so a step finishes in seconds-to-a-minute, not forever.
        let tiny = {
            let m = model.to_lowercase();
            m.contains("bitnet") || m.contains("700m") || m.contains("0.5b") || m.contains("350m")
        };
        let (temperature, max_tokens) = if local && tiny {
            (
                temperature.min(0.2),
                if max_tokens == 0 { 700 } else { max_tokens.min(700) },
            )
        } else if local {
            (
                temperature.min(0.3),
                if max_tokens == 0 { 1200 } else { max_tokens.min(1600) },
            )
        } else {
            (temperature, max_tokens)
        };
        let client = reqwest::Client::builder()
            // A small model on a weak CPU can think for minutes over one
            // long prompt; a cloud-length timeout would kill every answer.
            .timeout(Duration::from_secs(if local { 1800 } else { 180 }))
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
            json_mode: local,
        })
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    async fn complete(&self, prompt: &str) -> Result<String, BrainError> {
        self.complete_inner(prompt, false).await
    }

    async fn complete_inner(&self, prompt: &str, plain: bool) -> Result<String, BrainError> {
        let system = if plain {
            "Answer the user's message directly and helpfully in plain text. No JSON and no code fences unless the user asks for them.".to_string()
        } else {
            format!("You are Teachflow's reasoning core. Follow the response format in the user message exactly and reply with only one valid JSON object. {}", crate::canvas::drive_block())
        };
        let mut body = json!({
            "model": self.model,
            "temperature": if plain { self.temperature.min(0.7) } else { self.temperature },
            "max_tokens": self.max_tokens,
            "messages": [
                {
                    "role": "system",
                    "content": system
                },
                { "role": "user", "content": prompt }
            ]
        });
        if self.json_mode && !plain {
            // Local servers (Ollama, LM Studio, llama.cpp) understand this
            // and then every reply is parseable JSON — a small model's
            // biggest weakness, removed. Cloud APIs are left alone.
            body["response_format"] = json!({ "type": "json_object" });
        }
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

    async fn ask_text(&self, prompt: &str) -> Result<String, BrainError> {
        self.complete_inner(prompt, true).await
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


/// Advisor + executor pair (advisor mode).
///
/// The advisor — typically a web chat — is asked **one** plain-text
/// question: the user's goal in normal words, "what is the best way to do
/// this?", answered with step-by-step advice. That advice is then fed to
/// the executor (a local/API model, or the same chat) which analyses and
/// decides every step, following the plan. The chat therefore sees a
/// single consultation instead of the whole task dump and the step-by-step
/// JSON protocol, and when the executor is a local model the task details
/// stay on this machine. If the advisor cannot answer in plain text,
/// execution simply proceeds without advice.
pub struct CompositeBrain {
    advisor: Arc<dyn BrainProvider>,
    executor: Arc<dyn BrainProvider>,
    advice: Mutex<Option<String>>,
    name: String,
}

impl CompositeBrain {
    pub fn new(advisor: Arc<dyn BrainProvider>, executor: Arc<dyn BrainProvider>) -> Self {
        let name = format!("advisor:{}+run:{}", advisor.name(), executor.name());
        Self {
            advisor,
            executor,
            advice: Mutex::new(None),
            name,
        }
    }

    /// The advisor's plan, once asked.
    pub fn advice(&self) -> Option<String> {
        self.advice.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

#[async_trait]
impl BrainProvider for CompositeBrain {
    fn name(&self) -> &str {
        &self.name
    }

    async fn analyze(
        &self,
        raw_goal: &str,
        baseline: &TaskSpec,
        prompt: &str,
    ) -> Result<GoalAnalysis, BrainError> {
        let question = format!(
            "I need to get something done using a web browser and computer tools. The goal is:\n\n{raw_goal}\n\nWhat is the best way to do it? Give me a practical step-by-step plan: each step in order, which websites or tools to use, what to look for or check at each step, and any pitfalls to avoid. Be thirsty for quality and speed: reach the goal in the fewest reliable steps, verify each step with evidence, and reuse what already works instead of repeating blindly. Plain text, concise — no JSON."
        );
        let advice = self
            .advisor
            .ask_text(&question)
            .await
            .ok()
            .filter(|s| !s.trim().is_empty());
        let prompt = match &advice {
            Some(text) => format!(
                "{prompt}\n\n---\nAn advisor was asked for the best approach to this goal and suggested the plan below. Adapt these steps into your structured plan wherever they fit; keep every required field and the JSON format exactly as specified above.\n\nAdvisor plan:\n{text}"
            ),
            None => prompt.to_string(),
        };
        *self.advice.lock().unwrap_or_else(|p| p.into_inner()) = advice;
        self.executor.analyze(raw_goal, baseline, &prompt).await
    }

    async fn decide(
        &self,
        prompt: &str,
        world: &WorldState,
    ) -> Result<BrainDecision, BrainError> {
        match self.advice() {
            Some(text) if !text.trim().is_empty() => {
                let guided = format!(
                    "Follow the advisor plan below where it fits what the page/screen actually shows; if reality differs, adapt rather than forcing a step.\n\nAdvisor plan:\n{text}\n\n---\n{prompt}"
                );
                self.executor.decide(&guided, world).await
            }
            _ => self.executor.decide(prompt, world).await,
        }
    }

    async fn readiness(&self) -> Result<BrainReadiness, BrainError> {
        self.executor.readiness().await
    }

    fn accept_as_is(&self) {
        self.advisor.accept_as_is();
        self.executor.accept_as_is();
    }
}

// ---------------------------------------------------------------------------
// EmbeddedBrain — the model inside Teachflow itself
// ---------------------------------------------------------------------------

/// Teachflow's own brain: a GGUF model running in-process through
/// llama.cpp on this computer's CPU and RAM. No server to install or
/// start and no sign-in — the weights are downloaded once into
/// Teachflow's data folder (see `crate::embedded`) and every reply is
/// generated locally. Generation is serialized (one reply at a time) on
/// a blocking thread, so a slow CPU never freezes the UI.
pub struct EmbeddedBrain {
    name: String,
    model_path: std::path::PathBuf,
    ctx_size: u32,
    temperature: f32,
    max_tokens: u32,
    loaded: Arc<std::sync::Mutex<Option<LoadedEmbedded>>>,
}

struct LoadedEmbedded {
    backend: llama_cpp_2::llama_backend::LlamaBackend,
    model: llama_cpp_2::model::LlamaModel,
}

impl EmbeddedBrain {
    pub fn from_settings(settings: &crate::setup::BrainSettings) -> Result<Self, BrainError> {
        let model_path = std::path::PathBuf::from(settings.model_path.trim());
        if model_path.as_os_str().is_empty() {
            return Err(BrainError::NotConfigured(
                "the built-in model has no file yet (it downloads on first use)".into(),
            ));
        }
        Ok(Self {
            name: "embedded".to_string(),
            model_path,
            ctx_size: crate::embedded::context_size_for_ram(crate::embedded::pc_ram_gb()),
            temperature: settings.temperature,
            max_tokens: if settings.max_tokens == 0 { 1200 } else { settings.max_tokens.min(1200) },
            loaded: Arc::new(std::sync::Mutex::new(None)),
        })
    }

    async fn complete(
        &self,
        system: &str,
        prompt: &str,
        temperature: f32,
        max_tokens: u32,
    ) -> Result<String, BrainError> {
        let text = chatml_prompt(system, prompt);
        let loaded = self.loaded.clone();
        let path = self.model_path.clone();
        let ctx_size = self.ctx_size;
        tokio::task::spawn_blocking(move || {
            generate_embedded(loaded, &path, ctx_size, &text, temperature, max_tokens)
        })
        .await
        .map_err(|e| BrainError::Request(format!("embedded model task failed: {e}")))?
    }

    fn json_system() -> String {
        format!("You are Teachflow's reasoning core. Follow the response format in the user message exactly and reply with only one valid JSON object. {}", crate::canvas::drive_block())
    }

    async fn ask_json<T>(
        &self,
        prompt: &str,
        parse: impl Fn(&str) -> Result<T, String>,
    ) -> Result<T, BrainError> {
        let temperature = self.temperature.min(0.3);
        let reply = self
            .complete(&Self::json_system(), prompt, temperature, self.max_tokens)
            .await?;
        match parse(&reply) {
            Ok(value) => Ok(value),
            Err(first_error) => {
                tracing::warn!(error = %first_error, "embedded model reply failed to parse; retrying once with a repair instruction");
                let repair = format!(
                    "{prompt}\n\n---\nYour previous reply could not be used: {first_error}\nReply again with ONLY the single valid JSON object required above. No markdown fences, no prose."
                );
                let second = self
                    .complete(&Self::json_system(), &repair, temperature, self.max_tokens)
                    .await?;
                parse(&second).map_err(|err| {
                    BrainError::InvalidResponse(format!(
                        "model reply was still invalid after one repair attempt: {err}"
                    ))
                })
            }
        }
    }
}

/// ChatML wrapping for the Qwen2.5 instruct models Teachflow downloads.
fn chatml_prompt(system: &str, prompt: &str) -> String {
    format!("<|im_start|>system\n{system}<|im_end|>\n<|im_start|>user\n{prompt}<|im_end|>\n<|im_start|>assistant\n")
}

fn generate_embedded(
    loaded: Arc<std::sync::Mutex<Option<LoadedEmbedded>>>,
    model_path: &std::path::Path,
    ctx_size: u32,
    prompt: &str,
    temperature: f32,
    max_tokens: u32,
) -> Result<String, BrainError> {
    use llama_cpp_2::context::params::LlamaContextParams;
    use llama_cpp_2::llama_batch::LlamaBatch;
    use llama_cpp_2::model::params::LlamaModelParams;
    use llama_cpp_2::sampling::LlamaSampler;
    use std::num::NonZeroU32;

    let mut guard = loaded
        .lock()
        .map_err(|_| BrainError::Request("embedded model lock poisoned".into()))?;
    if guard.is_none() {
        let backend = llama_cpp_2::llama_backend::LlamaBackend::init()
            .map_err(|e| BrainError::Request(format!("llama backend init failed: {e:?}")))?;
        let model_params = LlamaModelParams::default();
        let model =
            llama_cpp_2::model::LlamaModel::load_from_file(&backend, model_path, &model_params)
                .map_err(|e| {
                    BrainError::Request(format!(
                        "cannot load model {}: {e:?}",
                        model_path.display()
                    ))
                })?;
        *guard = Some(LoadedEmbedded { backend, model });
    }
    let loaded = guard.as_ref().expect("just loaded");
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .clamp(1, 8) as i32;
    let ctx_params = LlamaContextParams::default()
        .with_n_ctx(Some(NonZeroU32::new(ctx_size.max(512)).expect("non-zero")))
        .with_n_threads(threads)
        .with_n_threads_batch(threads);
    let mut ctx = loaded
        .model
        .new_context(&loaded.backend, ctx_params)
        .map_err(|e| BrainError::Request(format!("cannot create llama context: {e:?}")))?;
    let n_ctx = ctx.n_ctx() as usize;
    let budget = n_ctx
        .saturating_sub(max_tokens as usize)
        .saturating_sub(16)
        .max(64);
    let vocab = loaded.model.vocab();
    let mut tokens = vocab.tokenize(prompt.as_bytes(), true, true);
    if tokens.len() > budget {
        // Keep the instructions at the start and the latest state at the
        // end; drop the middle of an over-long prompt.
        let head = budget / 4;
        let tail = tokens.split_off(tokens.len() - (budget - head));
        tokens.truncate(head);
        tokens.extend(tail);
    }
    let mut batch = LlamaBatch::new(ctx_size as usize, 1);
    let last = tokens.len().saturating_sub(1) as i32;
    for (i, token) in tokens.iter().enumerate() {
        batch
            .add(*token, i as i32, &[0], i as i32 == last)
            .map_err(|e| BrainError::Request(format!("llama batch failed: {e:?}")))?;
    }
    ctx.decode(&mut batch)
        .map_err(|e| BrainError::Request(format!("llama decode failed: {e:?}")))?;
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u32)
        .unwrap_or(1234)
        | 1;
    let mut sampler = if temperature <= 0.05 {
        LlamaSampler::chain_simple([LlamaSampler::dist(seed), LlamaSampler::greedy()])
    } else {
        LlamaSampler::chain_simple([
            LlamaSampler::top_k(40),
            LlamaSampler::top_p(0.95, 1),
            LlamaSampler::temp(temperature),
            LlamaSampler::dist(seed),
        ])
    };
    let mut bytes: Vec<u8> = Vec::new();
    let mut n_cur = batch.n_tokens();
    let n_ctx_i = n_ctx as i32;
    let mut generated: u32 = 0;
    while generated < max_tokens && n_cur < n_ctx_i {
        let token = sampler.sample(&ctx, batch.n_tokens() - 1);
        sampler.accept(token);
        if vocab.is_eog(token) {
            break;
        }
        bytes.extend_from_slice(&vocab.token_to_piece(token, true, None));
        generated += 1;
        batch.clear();
        batch
            .add(token, n_cur, &[0], true)
            .map_err(|e| BrainError::Request(format!("llama batch failed: {e:?}")))?;
        n_cur += 1;
        if generated < max_tokens {
            ctx.decode(&mut batch)
                .map_err(|e| BrainError::Request(format!("llama decode failed: {e:?}")))?;
        }
    }
    Ok(String::from_utf8_lossy(&bytes).trim().to_string())
}

#[async_trait]
impl BrainProvider for EmbeddedBrain {
    fn name(&self) -> &str {
        &self.name
    }

    async fn ask_text(&self, prompt: &str) -> Result<String, BrainError> {
        let temperature = if self.temperature <= 0.3 { 0.7 } else { self.temperature.min(0.7) };
        self.complete(
            "Answer the user's message directly and helpfully in plain text. No JSON and no code fences unless the user asks for them.",
            prompt,
            temperature,
            700,
        )
        .await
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
        self.ask_json(prompt, |text| protocol::parse_decision(text, world)).await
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
    pub const SHOP_ORIGIN: &'static str = "https://shop.example";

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

    async fn ask_text(&self, _prompt: &str) -> Result<String, BrainError> {
        // The demo brain has no model behind it. Answer honestly in
        // plain text instead of letting the caller fall through to the
        // canned shop script for a simple question.
        Ok("This is Teachflow's offline demo: no AI model is connected, so there is no real answer to give. The demo command plays a scripted shop walkthrough; to get actual answers, choose a real AI chat or an API/local model.".to_string())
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
            reply: None,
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
    use std::sync::{Arc, Mutex};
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

    #[test]
    fn feather_models_are_capped_harder() {
        let tiny = HttpBrain::new(
            "http://localhost:8080/v1",
            None,
            "BitNet-b1.58-2B-4T",
            0.7,
            4000,
        )
        .unwrap();
        assert!(tiny.temperature <= 0.2);
        assert_eq!(tiny.max_tokens, 700);
    }

    #[test]
    fn local_brain_caps_tokens_and_temperature_cloud_unchanged() {
        let local = HttpBrain::new("http://localhost:11434/v1", None, "m", 0.9, 4000).unwrap();
        assert!(local.json_mode);
        assert!(local.temperature <= 0.3);
        assert_eq!(local.max_tokens, 1600);
        let cloud = HttpBrain::new("https://api.openai.com/v1", None, "m", 0.9, 4000).unwrap();
        assert!(!cloud.json_mode);
        assert_eq!(cloud.temperature, 0.9);
        assert_eq!(cloud.max_tokens, 4000);
    }

    #[test]
    fn local_hosts_include_lan_and_tailscale_ranges() {
        for url in [
            "http://localhost:11434/v1",
            "http://127.0.0.1:8080/v1",
            "http://192.168.1.50:8080/v1",
            "http://10.0.0.5:11434/v1",
            "http://172.16.0.9/v1",
            "http://172.31.255.1/v1",
            "http://100.101.2.3:52415/v1",
            "http://brainbox.local:8080/v1",
            "http://brainbox:8080/v1",
        ] {
            assert!(is_local_url(url), "{url} should be local");
        }
        for url in [
            "https://api.openai.com/v1",
            "https://api.deepseek.com/v1",
            "https://8.8.8.8/v1",
            "http://172.32.0.1/v1",
            "http://192.169.1.1/v1",
            "http://100.128.0.1/v1",
            "https://example.com/v1",
        ] {
            assert!(!is_local_url(url), "{url} should be cloud");
        }
    }

    #[test]
    fn local_model_advice_scales_with_ram() {
        assert!(local_model_advice(2.0).contains("1.5b-instruct"));
        assert!(local_model_advice(6.0).contains("3b-instruct"));
        assert!(local_model_advice(12.0).contains("7B"));
        assert!(local_model_advice(32.0).contains("MoE"));
        assert!(local_model_advice(1.5).contains("feather"));
        assert!(local_model_advice(0.0).contains("RAM unknown"));
    }

    struct StubAdvisor {
        advice: String,
    }

    #[async_trait::async_trait]
    impl BrainProvider for StubAdvisor {
        fn name(&self) -> &str {
            "stub-advisor"
        }
        async fn analyze(
            &self,
            _goal: &str,
            _baseline: &TaskSpec,
            _prompt: &str,
        ) -> Result<GoalAnalysis, BrainError> {
            Err(BrainError::NotConfigured("advisor analyze unused".into()))
        }
        async fn decide(
            &self,
            _prompt: &str,
            _world: &WorldState,
        ) -> Result<BrainDecision, BrainError> {
            Err(BrainError::NotConfigured("advisor decide unused".into()))
        }
        async fn ask_text(&self, _prompt: &str) -> Result<String, BrainError> {
            Ok(self.advice.clone())
        }
    }

    struct CapturingExecutor {
        seen: Arc<Mutex<Vec<String>>>,
    }

    #[async_trait::async_trait]
    impl BrainProvider for CapturingExecutor {
        fn name(&self) -> &str {
            "stub-executor"
        }
        async fn analyze(
            &self,
            _goal: &str,
            _baseline: &TaskSpec,
            prompt: &str,
        ) -> Result<GoalAnalysis, BrainError> {
            self.seen
                .lock()
                .unwrap()
                .push(format!("analyze:{prompt}"));
            Err(BrainError::NotConfigured("stop".into()))
        }
        async fn decide(
            &self,
            prompt: &str,
            _world: &WorldState,
        ) -> Result<BrainDecision, BrainError> {
            self.seen
                .lock()
                .unwrap()
                .push(format!("decide:{prompt}"));
            Err(BrainError::NotConfigured("stop".into()))
        }
    }

    #[tokio::test]
    async fn composite_asks_advisor_once_and_feeds_the_plan_to_the_executor() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let brain = CompositeBrain::new(
            Arc::new(StubAdvisor {
                advice: "1. Open the shop site\n2. Search by price".into(),
            }),
            Arc::new(CapturingExecutor { seen: seen.clone() }),
        );
        let baseline = baseline_spec("Find a monitor");
        let _ = brain
            .analyze("Find a monitor under $300", &baseline, "ANALYZE PROMPT")
            .await;
        assert_eq!(
            brain.advice().as_deref(),
            Some("1. Open the shop site\n2. Search by price")
        );
        let world = WorldState::new(
            "t",
            "g",
            baseline,
            GoalGraph::default(),
            PermissionState::default(),
        );
        let _ = brain.decide("DECIDE PROMPT", &world).await;
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        assert!(
            seen[0].starts_with("analyze:")
                && seen[0].contains("ANALYZE PROMPT")
                && seen[0].contains("Open the shop site"),
            "{}",
            seen[0]
        );
        assert!(
            seen[1].starts_with("decide:")
                && seen[1].contains("DECIDE PROMPT")
                && seen[1].contains("Search by price"),
            "{}",
            seen[1]
        );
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
                identifier: None,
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
        world::apply_decision_updates(&mut world, &d3, &world::ObservedLog::default());
        let d4 = brain.decide("", &world).await.unwrap();
        assert!(matches!(d4.action, Some(ComputerAction::Finish { .. })));
        let message = match d4.action.unwrap() {
            ComputerAction::Finish { message } => message,
            _ => unreachable!(),
        };
        let report = teachflow_core::completion::evaluate_completion(&world, true, Some(&message), None);
        // The demo invents its shop data. It fills in every requirement, but none
        // of it was observed, so it must not pass as verified.
        assert!(report.unsatisfied_requirements.is_empty() && report.missing_deliverables.is_empty());
        assert_eq!(report.status, teachflow_core::completion::CompletionStatus::Unverified);
    }

    #[tokio::test]
    async fn demo_brain_answers_plain_questions_honestly() {
        let brain = DemoBrain::new();
        let text = brain.ask_text("what is your name").await.unwrap();
        assert!(text.contains("offline demo"), "{text}");
        assert!(text.contains("no AI model is connected"), "{text}");
    }

    #[test]
    fn chatml_prompt_wraps_system_and_user() {
        let text = chatml_prompt("SYS", "hello");
        assert!(text.starts_with("<|im_start|>system\nSYS<|im_end|>"), "{text}");
        assert!(text.contains("<|im_start|>user\nhello<|im_end|>"), "{text}");
        assert!(text.trim_end().ends_with("<|im_start|>assistant"), "{text}");
    }
}

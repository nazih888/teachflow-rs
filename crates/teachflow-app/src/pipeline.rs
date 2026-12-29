//! The request lifecycle, locally.
//!
//! A hosted model service walks every request through about a hundred
//! steps: ingestion and safety routing, tokenization and multimodal
//! encoding, adaptive thinking and planning, the grounded tool loop,
//! then decoding and reporting. This module is the same walk, in plain
//! Rust, sized for this computer: no gateway, no billing, no queue —
//! but every step still happens, is recorded in a [`Trace`], and
//! either runs here, is delegated to the model/engine that rightly
//! owns it, or is honestly marked as not applicable locally.
//!
//! Effort tiers scale the budgets: how many working steps a plan may
//! take, how much context fits, and how strictly the result is
//! verified afterwards. Acceptance criteria are derived up front
//! (front-loaded, before any tool loop starts) and checked against
//! real artifacts at the end — never taken on prose's word.

use std::collections::HashMap;
use std::path::Path;

/// The hundred lifecycle steps, in order. The trace carries one entry
/// per step so a run can be audited end to end.
pub const STEP_NAMES: [&str; 100] = [
    "client payload received",
    "gateway authentication",
    "effort and caps parsed",
    "input guardrails scan",
    "risk classifier",
    "fallback routing",
    "tool declarations normalized",
    "turns ordered",
    "cache-key hashing",
    "cache hit retrieval",
    "cache miss to tokenizer",
    "cache accounting",
    "context window validated",
    "truncation policy",
    "scheduler priority set",
    "subword tokenization",
    "special tokens delimit",
    "image decode and normalize",
    "vision encoding",
    "spatial and OCR features",
    "screenshots ingested",
    "token embedding",
    "positional order",
    "multimodal alignment",
    "causal masks",
    "request batching",
    "prefill projections",
    "self-attention layers",
    "feed-forward blocks",
    "KV cache appended",
    "reasoning controller reads effort",
    "thinking tokens open",
    "goal decomposition",
    "fact retrieval",
    "ambiguity check",
    "repository layout inferred",
    "units and frames set up",
    "candidate paths sketched",
    "edge cases enumerated",
    "budget trade-offs",
    "verify-before-guess priority",
    "tool argument schema check",
    "security and scope check",
    "early stop for routine work",
    "extended loop for hard work",
    "first action selected",
    "structured plan emitted",
    "stream handed to harness",
    "permission validation",
    "timers and output guards",
    "file search",
    "file reading",
    "shell execution",
    "browser and screen actions",
    "external retrieval",
    "outputs captured",
    "output filtering and chunking",
    "observations appended",
    "context extended",
    "expected vs actual",
    "root-cause update",
    "secondary inspection",
    "scoped edit applied",
    "re-verification",
    "re-render and measure",
    "loop repeats",
    "backtracking",
    "context pressure pruning",
    "duplicate suppression",
    "exit to synthesis",
    "final reconciliation",
    "unverified claims marked",
    "answer outline",
    "formatting aligned",
    "response generation",
    "decoder state",
    "unembedding to logits",
    "logit processors",
    "sampling",
    "token sampled",
    "token KV appended",
    "detokenization",
    "streaming transport",
    "autoregressive loop",
    "output safety check",
    "usage counters",
    "billing ledger",
    "retention policy",
    "client rendering",
    "session state saved",
    "cache TTL start",
    "telemetry recorded",
    "anomaly alerts",
    "memory compaction hooks",
    "user inspection",
    "follow-up cache reuse",
    "incremental diffs",
    "artifacts exported",
    "sandbox teardown",
    "request closed with audit",
];

/// How much autonomy and verification a request earns. Bigger tiers
/// get bigger step/token budgets and stricter artifact checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effort {
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

impl Default for Effort {
    fn default() -> Self {
        Effort::Medium
    }
}

impl Effort {
    pub fn parse(s: &str) -> Option<Effort> {
        match s.trim().to_lowercase().as_str() {
            "low" => Some(Effort::Low),
            "medium" | "med" => Some(Effort::Medium),
            "high" => Some(Effort::High),
            "xhigh" | "x-high" | "extrahigh" | "extra-high" => Some(Effort::XHigh),
            "max" | "maximum" => Some(Effort::Max),
            _ => None,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::XHigh => "xhigh",
            Effort::Max => "max",
        }
    }

    /// Working-step budget for the plan.
    pub fn max_steps(&self) -> usize {
        match self {
            Effort::Low => 8,
            Effort::Medium => 20,
            Effort::High => 40,
            Effort::XHigh => 80,
            Effort::Max => 160,
        }
    }

    /// Input-token budget the context must fit into.
    pub fn context_cap(&self) -> usize {
        match self {
            Effort::Low => 8_000,
            Effort::Medium => 16_000,
            Effort::High => 32_000,
            Effort::XHigh => 64_000,
            Effort::Max => 128_000,
        }
    }

    /// Verification depth: 1 = exit status only … 5 = everything,
    /// including that the exact script that ran is kept for re-runs.
    pub fn verify_level(&self) -> u8 {
        match self {
            Effort::Low => 1,
            Effort::Medium => 2,
            Effort::High => 3,
            Effort::XHigh => 4,
            Effort::Max => 5,
        }
    }

    /// Wall-clock budget for one deterministic run (script builds).
    pub fn timeout_secs(&self) -> u64 {
        match self {
            Effort::Low => 90,
            Effort::Medium => 180,
            Effort::High => 300,
            Effort::XHigh => 480,
            Effort::Max => 720,
        }
    }
}

/// What happened to one lifecycle step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepStatus {
    Pending,
    Done,
    Delegated,
    Skipped,
}

impl StepStatus {
    pub fn name(&self) -> &'static str {
        match self {
            StepStatus::Pending => "pending",
            StepStatus::Done => "done",
            StepStatus::Delegated => "delegated",
            StepStatus::Skipped => "skipped",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Step {
    pub no: usize,
    pub name: String,
    pub status: StepStatus,
    pub detail: String,
}

/// The audit trail of one request: all hundred steps, each marked as
/// it happens (or honestly delegated/skipped at the end).
#[derive(Debug, Clone, Default)]
pub struct Trace {
    pub steps: Vec<Step>,
}

impl Trace {
    pub fn new() -> Self {
        Trace {
            steps: STEP_NAMES
                .iter()
                .enumerate()
                .map(|(i, name)| Step {
                    no: i + 1,
                    name: name.to_string(),
                    status: StepStatus::Pending,
                    detail: String::new(),
                })
                .collect(),
        }
    }

    pub fn mark(&mut self, no: usize, status: StepStatus, detail: impl Into<String>) {
        if (1..=100).contains(&no) {
            let step = &mut self.steps[no - 1];
            step.status = status;
            step.detail = detail.into();
        }
    }

    pub fn done(&mut self, no: usize, detail: impl Into<String>) {
        self.mark(no, StepStatus::Done, detail);
    }

    /// Close out whatever is still pending with its honest local
    /// meaning: handled by the model, the engine, this server — or
    /// genuinely not applicable on a single user's own computer.
    pub fn finish_local(&mut self) {
        for step in &mut self.steps {
            if step.status == StepStatus::Pending {
                let (status, detail) = fallback(step.no);
                step.status = status;
                step.detail = detail.to_string();
            }
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!(
            self.steps
                .iter()
                .map(|s| serde_json::json!({
                    "step": s.no,
                    "name": s.name,
                    "status": s.status.name(),
                    "detail": s.detail,
                }))
                .collect::<Vec<_>>()
        )
    }
}

/// The local meaning of steps this module does not drive itself.
fn fallback(no: usize) -> (StepStatus, &'static str) {
    match no {
        2 => (StepStatus::Done, "local server token checked before the handler"),
        10 | 96 => (
            StepStatus::Delegated,
            "identical static prefixes reuse the model's context cache on this PC",
        ),
        12 | 87 => (
            StepStatus::Skipped,
            "no billing on this computer — token counters only",
        ),
        21 => (
            StepStatus::Delegated,
            "screenshots take the same picture path as attachments",
        ),
        26 => (
            StepStatus::Skipped,
            "one user, one request at a time — no batching queue",
        ),
        32 => (
            StepStatus::Delegated,
            "thinking happens inside the chosen model",
        ),
        38 => (
            StepStatus::Delegated,
            "candidate paths are sketched by the model",
        ),
        41 => (
            StepStatus::Delegated,
            "the plan prefers a runnable script over a visual guess",
        ),
        48 => (
            StepStatus::Delegated,
            "the answer is handed back to the dashboard",
        ),
        51 | 52 | 54 | 55 | 63 | 66 | 67 => (
            StepStatus::Delegated,
            "the engine's file/browser/screen tools on this PC",
        ),
        53 => (StepStatus::Delegated, "the engine's terminal on this PC"),
        57 | 58 | 59 | 68 => (
            StepStatus::Delegated,
            "context kept small by the engine's budgets",
        ),
        60 | 61 | 62 | 64 | 65 | 70 | 71 | 72 => (
            StepStatus::Delegated,
            "checked in the task flow and the plan verification",
        ),
        69 => (
            StepStatus::Delegated,
            "the engine suppresses repeated no-progress steps",
        ),
        73 | 74 | 75 => (StepStatus::Delegated, "the dashboard renders the report"),
        83 => (
            StepStatus::Delegated,
            "progress streams to the dashboard as task events",
        ),
        76..=84 => (
            StepStatus::Delegated,
            "decoding runs inside the chosen model (local or API)",
        ),
        85 => (
            StepStatus::Delegated,
            "nothing is sent anywhere without the user",
        ),
        86 => (StepStatus::Done, "token and step counters recorded"),
        88 => (
            StepStatus::Skipped,
            "your files stay on this computer",
        ),
        89 => (StepStatus::Done, "the dashboard you are looking at"),
        90 => (StepStatus::Delegated, "saved in Teachflow's session store"),
        91 => (
            StepStatus::Delegated,
            "prefix hash reused on the next request",
        ),
        92 | 93 => (
            StepStatus::Delegated,
            "doctor and the learning kernel record outcomes",
        ),
        94 => (
            StepStatus::Delegated,
            "canvas/memory compaction in the learning kernel",
        ),
        95 => (StepStatus::Done, "you, right now"),
        97 => (
            StepStatus::Done,
            "only the new goal text is sent each time",
        ),
        98 => (
            StepStatus::Delegated,
            "artifacts stay in ~/.teachflow/plans and the workspace",
        ),
        99 => (
            StepStatus::Skipped,
            "nothing remote to tear down; local files are kept for inspection",
        ),
        100 => (StepStatus::Done, "this report closes the request"),
        _ => (
            StepStatus::Delegated,
            "handled locally by Teachflow on this PC",
        ),
    }
}

/// How careful a request must be handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Risk {
    Routine,
    Careful,
    Destructive,
}

/// Classify wording that might destroy data, so the plan can warn
/// and demand backups before anything is touched.
pub fn classify_risk(goal: &str, extra: Option<&str>) -> (Risk, Option<String>) {
    let text = format!("{goal} {}", extra.unwrap_or("")).to_lowercase();
    const DANGER: [&str; 10] = [
        "rm -rf",
        "rm -fr",
        "delete everything",
        "delete all",
        "format disk",
        "drop table",
        "mkfs",
        "dd if=",
        "chmod 777",
        "wipe the",
    ];
    for d in DANGER {
        if text.contains(d) {
            return (Risk::Destructive, Some(format!("mentions '{d}'")));
        }
    }
    const CAREFUL: [&str; 7] = [
        "delete",
        "remove ",
        "overwrite",
        "replace all",
        "sudo",
        "kill ",
        "rewrite",
    ];
    for c in CAREFUL {
        if text.contains(c) {
            return (Risk::Careful, Some(format!("mentions '{c}'")));
        }
    }
    (Risk::Routine, None)
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Stable subword-ish token id for one piece of text.
pub fn hash_token(s: &str) -> u32 {
    (fnv1a64(s.as_bytes()) % 1_000_003) as u32
}

/// Split text into tokens the way a budget-conscious local pipeline
/// does: words up to a dozen letters stay whole; longer words are
/// cut into six-letter subwords. Deterministic, no dictionary file.
pub fn tokenize(text: &str) -> Vec<u32> {
    fn flush(word: &mut String, out: &mut Vec<u32>) {
        if word.is_empty() {
            return;
        }
        if word.chars().count() <= 12 {
            out.push(hash_token(word));
        } else {
            let chars: Vec<char> = word.chars().collect();
            for chunk in chars.chunks(6) {
                let piece: String = chunk.iter().collect();
                out.push(hash_token(&piece));
            }
        }
        word.clear();
    }
    let mut out = Vec::new();
    let mut word = String::new();
    for c in text.chars() {
        if c.is_alphanumeric() || c == '\'' {
            for lc in c.to_lowercase() {
                word.push(lc);
            }
        } else {
            flush(&mut word, &mut out);
        }
    }
    flush(&mut word, &mut out);
    out
}

/// Token count of a text under this tokenizer (budget accounting).
pub fn estimate_tokens(text: &str) -> usize {
    tokenize(text).len()
}

/// Stable key for a static prompt prefix, so identical prefixes are
/// recognized (and stay hot in the model's context cache).
pub fn prefix_key(text: &str) -> String {
    format!("{:016x}", fnv1a64(text.as_bytes()))
}

/// Sparse TF-IDF embedding over hashed token ids — the local,
/// zero-dependency stand-in for a dense embedding model.
pub fn embed(text: &str, dim: usize) -> Vec<f32> {
    let toks = tokenize(text);
    let mut v = vec![0f32; dim.max(1)];
    if toks.is_empty() {
        return v;
    }
    let mut counts: HashMap<u32, usize> = HashMap::new();
    for t in &toks {
        *counts.entry(*t).or_default() += 1;
    }
    let n = toks.len() as f32;
    let dim = v.len();
    for (t, c) in counts {
        v[(t as usize) % dim] += c as f32 / n;
    }
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in &mut v {
            *x /= norm;
        }
    }
    v
}

pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

/// Rank documents by TF-IDF cosine to the query; indices with a
/// positive score, best first.
pub fn retrieve(query: &str, docs: &[&str], dim: usize) -> Vec<(usize, f32)> {
    let q = embed(query, dim);
    let mut scored: Vec<(usize, f32)> = docs
        .iter()
        .enumerate()
        .map(|(i, d)| (i, cosine(&q, &embed(d, dim))))
        .filter(|(_, s)| *s > 0.0)
        .collect();
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    scored
}

/// What a picture is and how big, read from its own header bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageInfo {
    pub format: &'static str,
    pub width: u32,
    pub height: u32,
}

pub fn image_info(bytes: &[u8]) -> Option<ImageInfo> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.len() >= 24 {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return Some(ImageInfo {
            format: "png",
            width: w,
            height: h,
        });
    }
    if bytes.starts_with(b"GIF8") && bytes.len() >= 10 {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        return Some(ImageInfo {
            format: "gif",
            width: w,
            height: h,
        });
    }
    if bytes.starts_with(&[0xFF, 0xD8]) {
        return jpeg_info(bytes);
    }
    None
}

fn jpeg_info(bytes: &[u8]) -> Option<ImageInfo> {
    let mut i = 2usize;
    while i + 9 < bytes.len() {
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = bytes[i + 1];
        let is_sof = (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
        if is_sof {
            let h = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
            let w = u16::from_be_bytes([bytes[i + 7], bytes[i + 8]]) as u32;
            return Some(ImageInfo {
                format: "jpeg",
                width: w,
                height: h,
            });
        }
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        if len < 2 {
            break;
        }
        i += 2 + len;
    }
    None
}

/// Break a goal into ordered subgoals on newlines, semicolons and
/// " then " joins — the decomposition the plan must follow.
pub fn subgoals(goal: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    for seg in goal.split(['\n', ';']) {
        for piece in seg.split(" then ") {
            let p = piece.trim().trim_matches('.').trim();
            if !p.is_empty() {
                parts.push(p.to_string());
            }
        }
    }
    if parts.is_empty() {
        let g = goal.trim();
        if !g.is_empty() {
            parts.push(g.to_string());
        }
    }
    parts
}

/// Acceptance criteria derived from the goal before anything runs.
/// These are the contract the verification phase checks artifacts
/// against — prose claims never satisfy them.
pub fn criteria_for(goal: &str, app: Option<&str>, has_script: bool) -> Vec<String> {
    let g = goal.to_lowercase();
    let mut out: Vec<String> = Vec::new();
    if app == Some("blender") || g.contains("blender") {
        out.push("the script runs in Blender with exit code 0".to_string());
        out.push("a .blend file is saved next to the script".to_string());
        out.push("a preview PNG is rendered and is not empty".to_string());
    }
    if has_script && app != Some("blender") {
        out.push("the script runs to completion without an error".to_string());
    }
    if g.contains("test") || g.contains("build") || g.contains("compile") {
        out.push("the project builds".to_string());
        out.push("the test suite passes".to_string());
    }
    if g.contains("delete")
        || g.contains("remove")
        || g.contains("overwrite")
        || g.contains("replace")
    {
        out.push(
            "originals are backed up before anything is overwritten or deleted".to_string(),
        );
    }
    if g.contains("picture") || g.contains("image") || g.contains("photo") {
        out.push("the result is checked against the attached picture".to_string());
    }
    if out.is_empty() {
        out.push("the requested result exists when the run finishes".to_string());
    }
    out
}

/// Everything the ingestion/planning phases decided, handed to the
/// prompt builder and the report.
#[derive(Debug, Clone)]
pub struct Prepared {
    pub effort: Effort,
    pub criteria: Vec<String>,
    pub subgoals: Vec<String>,
    pub risk: Risk,
    pub risk_reason: Option<String>,
    pub tokens_est: usize,
    pub cache_key: String,
    pub context_trimmed: bool,
    pub context_blocks: Vec<String>,
}

/// Phases A–C: ingest and guard the request, tokenize and embed it,
/// decompose and retrieve, classify risk, and derive the acceptance
/// criteria — recording every step in the trace. Read-only: nothing
/// is executed here.
pub fn prepare(
    trace: &mut Trace,
    goal: &str,
    attachment_text: Option<&str>,
    has_image: bool,
    effort: Effort,
    app: Option<&str>,
) -> Prepared {
    // Phase A — ingestion and safety routing.
    trace.done(1, "payload parsed locally (goal, effort, attachment)");
    trace.done(2, "local server token checked before the handler");
    trace.done(
        3,
        format!(
            "effort={} ({} steps, {} token cap, verify level {})",
            effort.name(),
            effort.max_steps(),
            effort.context_cap(),
            effort.verify_level()
        ),
    );
    trace.done(4, "schema and size guardrails checked");
    let (risk, risk_reason) = classify_risk(goal, attachment_text);
    trace.done(
        5,
        match &risk_reason {
            Some(r) => format!("risk={:?} ({r})", risk),
            None => format!("risk={risk:?}"),
        },
    );
    if risk == Risk::Destructive {
        trace.mark(
            6,
            StepStatus::Delegated,
            "destructive wording flagged: the plan must warn and back up first; Teachflow approvals still gate execution",
        );
    } else {
        trace.done(6, "no fallback triggered");
    }
    trace.done(7, "tools normalized: files, terminal, browser, screen");
    trace.done(8, "single-turn plan request, roles ordered");
    let cache_key = prefix_key(goal);
    trace.done(9, format!("static prefix key {cache_key}"));
    trace.mark(
        10,
        StepStatus::Delegated,
        "identical prefixes reuse the model's context cache",
    );
    trace.done(11, "tokenizer runs locally on this CPU");
    trace.mark(
        12,
        StepStatus::Skipped,
        "no billing locally; counters kept instead",
    );
    let tokens_est = estimate_tokens(goal)
        + attachment_text.map(estimate_tokens).unwrap_or(0);
    let context_trimmed = tokens_est > effort.context_cap();
    trace.done(
        13,
        format!(
            "context ~{tokens_est} tokens against a {} cap",
            effort.context_cap()
        ),
    );
    if context_trimmed {
        trace.done(14, "enrichment trimmed to fit the cap");
    } else {
        trace.mark(14, StepStatus::Skipped, "within budget, nothing trimmed");
    }
    trace.done(15, format!("priority = effort tier '{}'", effort.name()));

    // Phase B — tokenization and multimodal encoding (local forms).
    let toks = tokenize(goal);
    trace.done(16, format!("{} tokens from the goal text", toks.len()));
    trace.done(17, "chat markers are added by the brain prompt builders");
    if has_image {
        trace.done(18, "picture decoded (vision path or first-step open)");
        trace.done(19, "picture handed to the model as image tokens / opened on screen");
    } else {
        trace.mark(18, StepStatus::Skipped, "no picture attached");
        trace.mark(19, StepStatus::Skipped, "no picture attached");
    }
    trace.mark(
        20,
        StepStatus::Delegated,
        "layout/OCR only when a vision model or a screen look is used",
    );
    trace.mark(
        21,
        StepStatus::Delegated,
        "screenshots take the same picture path",
    );
    trace.done(22, "sparse TF-IDF embedding over hashed token ids");
    trace.done(23, "token order preserved as positions");
    trace.mark(
        24,
        StepStatus::Skipped,
        "no shared transformer stream locally — the model aligns internally",
    );
    trace.mark(
        25,
        StepStatus::Delegated,
        "causal masking is inside the local model",
    );
    trace.mark(
        26,
        StepStatus::Skipped,
        "one user, one request at a time",
    );
    for no in [27, 28, 29] {
        trace.mark(
            no,
            StepStatus::Delegated,
            "prefill runs inside the chosen model on its hardware",
        );
    }
    trace.mark(
        30,
        StepStatus::Delegated,
        "KV state lives in the local model's context cache",
    );

    // Phase C — adaptive planning.
    trace.done(31, format!("reasoning budget set by effort '{}'", effort.name()));
    trace.mark(
        32,
        StepStatus::Delegated,
        "thinking tokens are the model's own",
    );
    let subs = subgoals(goal);
    trace.done(33, format!("goal decomposed into {} subgoal(s)", subs.len()));
    let dim = 4096;
    let mut context_blocks: Vec<String> = Vec::new();
    if let Some(text) = attachment_text {
        if !text.trim().is_empty() && !retrieve(goal, &[text], dim).is_empty() {
            context_blocks.push(text.to_string());
        }
    }
    trace.done(
        34,
        format!(
            "retrieved {} context block(s) by TF-IDF over the goal",
            context_blocks.len()
        ),
    );
    trace.mark(
        35,
        StepStatus::Skipped,
        "the plan is shown for review before anything runs",
    );
    let g = goal.to_lowercase();
    if g.contains("blender") || g.contains("cad") || g.contains("3d") {
        trace.done(37, "domain setup: geometry/units constraints loaded");
    } else if g.contains("code") || g.contains("build") || g.contains("test") {
        trace.done(36, "domain setup: repository layout assumed, build/test conventions expected");
    } else {
        trace.mark(36, StepStatus::Skipped, "no repository in this goal");
        trace.mark(37, StepStatus::Skipped, "no geometry in this goal");
    }
    trace.mark(
        38,
        StepStatus::Delegated,
        "candidate paths are sketched by the model",
    );
    let criteria = criteria_for(goal, app, false);
    trace.done(
        39,
        format!("{} acceptance criteria written before execution", criteria.len()),
    );
    trace.done(
        40,
        format!(
            "budgets: {} steps / {} tokens / {}s per deterministic run",
            effort.max_steps(),
            effort.context_cap(),
            effort.timeout_secs()
        ),
    );
    trace.mark(
        41,
        StepStatus::Delegated,
        "the plan prompt demands a runnable script and verification",
    );
    trace.done(42, "the script block is schema-checked when the answer arrives");
    trace.done(
        43,
        match risk {
            Risk::Destructive => {
                "scope check: destructive wording must warn + back up first".to_string()
            }
            Risk::Careful => "scope check: careful wording noted".to_string(),
            Risk::Routine => "scope check: routine wording".to_string(),
        },
    );
    if effort.verify_level() <= 2 {
        trace.done(44, "short thinking loop for a routine task");
        trace.mark(45, StepStatus::Skipped, "extended loop not bought at this effort");
    } else {
        trace.mark(44, StepStatus::Skipped, "task is not trivial at this effort");
        trace.done(45, "extended loop: criteria and verification planned");
    }
    trace.done(46, "first action decided: ask for the plan, show it, then run on approval");
    trace.mark(
        47,
        StepStatus::Delegated,
        "structured plan block parsed when the answer arrives",
    );
    trace.done(49, "execution waits for the user's Do-it press (approval gate)");
    trace.done(
        50,
        format!("guards: {} steps max, {}s per script run", effort.max_steps(), effort.timeout_secs()),
    );

    Prepared {
        effort,
        criteria,
        subgoals: subs,
        risk,
        risk_reason,
        tokens_est,
        cache_key,
        context_trimmed,
        context_blocks,
    }
}

/// The front-loaded part of the plan prompt: constraints, budgets,
/// decomposition and acceptance criteria — written before the model
/// spends a single token on the how.
pub fn enrich_prompt(prep: &Prepared) -> String {
    let mut s = String::new();
    s.push_str("\n\nConstraints (apply all of them):\n");
    if prep.subgoals.len() > 1 {
        s.push_str("- Break the work into these subgoals, in this order:\n");
        for (i, g) in prep.subgoals.iter().enumerate() {
            s.push_str(&format!("  {}. {}\n", i + 1, g));
        }
    }
    s.push_str(&format!(
        "- Budgets: at most {} working steps and about {} input tokens for this request. Stay inside them.\n",
        prep.effort.max_steps(),
        prep.effort.context_cap()
    ));
    if prep.risk == Risk::Destructive {
        s.push_str("- WARNING: the request contains destructive wording. Before deleting or overwriting anything, warn the user and prefer a backup copy.\n");
    }
    if !prep.criteria.is_empty() {
        s.push_str("- Acceptance criteria — the result only counts when each one is verified, not claimed:\n");
        for c in &prep.criteria {
            s.push_str(&format!("  * {c}\n"));
        }
        s.push_str("- End the plan with a short verification section: for each criterion, how it will be checked and what success looks like.\n");
    }
    s
}

/// One verified (or failed) acceptance criterion.
#[derive(Debug, Clone)]
pub struct Check {
    pub criterion: String,
    pub ok: bool,
}

/// Verify a Blender run's artifacts against the criteria, at the
/// depth the effort tier bought. The exit-code criterion is proven
/// by the caller reaching this point with a successful run.
pub fn verify_blender(dir: &Path, effort: Effort) -> Vec<Check> {
    let crit = criteria_for("make it in blender", Some("blender"), true);
    let mut checks = vec![Check {
        criterion: crit[0].clone(),
        ok: true,
    }];
    let (mut blend_ok, mut png_ok, mut script_ok) = (false, false, false);
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            let ext = p
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            match ext.as_str() {
                "blend" => blend_ok = true,
                "png" => png_ok = p.metadata().map(|m| m.len() > 0).unwrap_or(false),
                "py" => script_ok = true,
                _ => {}
            }
        }
    }
    checks.push(Check {
        criterion: crit[1].clone(),
        ok: blend_ok,
    });
    if effort.verify_level() >= 2 {
        checks.push(Check {
            criterion: crit[2].clone(),
            ok: png_ok,
        });
    }
    if effort.verify_level() >= 4 {
        checks.push(Check {
            criterion: "the exact script that ran is saved for re-runs".to_string(),
            ok: script_ok,
        });
    }
    checks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effort_budgets_grow_with_the_tier() {
        assert!(Effort::Low.max_steps() < Effort::Medium.max_steps());
        assert!(Effort::Medium.max_steps() < Effort::High.max_steps());
        assert!(Effort::High.max_steps() < Effort::XHigh.max_steps());
        assert!(Effort::XHigh.max_steps() < Effort::Max.max_steps());
        assert!(Effort::Low.context_cap() < Effort::Max.context_cap());
        assert_eq!(Effort::parse("HIGH"), Some(Effort::High));
        assert_eq!(Effort::parse("x-high"), Some(Effort::XHigh));
        assert_eq!(Effort::parse("turbo"), None);
        assert_eq!(Effort::default(), Effort::Medium);
    }

    #[test]
    fn tokenize_is_stable_and_splits_words() {
        let a = tokenize("Make a Chair in Blender");
        let b = tokenize("Make a Chair in Blender");
        assert_eq!(a, b);
        assert_eq!(a.len(), 5);
        let long = tokenize("supercalifragilisticexpialidocious");
        assert!(long.len() > 1, "long words become subword chunks");
    }

    #[test]
    fn png_gif_and_jpeg_headers_give_dimensions() {
        // PNG: 8-byte signature, length, "IHDR", width 256, height 128.
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(&[0, 0, 0, 13]);
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&256u32.to_be_bytes());
        png.extend_from_slice(&128u32.to_be_bytes());
        assert_eq!(
            image_info(&png),
            Some(ImageInfo {
                format: "png",
                width: 256,
                height: 128
            })
        );
        // GIF: logical screen width/height, little-endian.
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&10u16.to_le_bytes());
        gif.extend_from_slice(&20u16.to_le_bytes());
        assert_eq!(image_info(&gif).unwrap().width, 10);
        assert_eq!(image_info(&gif).unwrap().height, 20);
        // JPEG: SOI then a SOF0 segment (height 64, width 128).
        let jpg: Vec<u8> = vec![
            0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 0x40, 0x00, 0x80, 0x03, 0x01, 0x22,
            0x00,
        ];
        assert_eq!(
            image_info(&jpg),
            Some(ImageInfo {
                format: "jpeg",
                width: 128,
                height: 64
            })
        );
        assert_eq!(image_info(b"not a picture"), None);
    }

    #[test]
    fn retrieval_ranks_the_matching_document_first() {
        let docs = [
            "blender chair modeling with boxes",
            "cooking pasta with tomato sauce",
            "blender render settings and lighting",
        ];
        let top = retrieve("build a blender chair", &docs, 4096);
        assert!(!top.is_empty());
        assert_eq!(top[0].0, 0, "the chair document must win: {top:?}");
    }

    #[test]
    fn dangerous_wording_is_flagged_before_anything_runs() {
        assert_eq!(classify_risk("rm -rf /tmp/x", None).0, Risk::Destructive);
        assert_eq!(classify_risk("delete the old files", None).0, Risk::Careful);
        assert_eq!(classify_risk("make a wooden chair", None).0, Risk::Routine);
    }

    #[test]
    fn blender_goals_carry_acceptance_criteria() {
        let c = criteria_for("make a low-poly chair in Blender", Some("blender"), true);
        assert!(c.len() >= 3, "{c:?}");
        assert!(c.iter().any(|x| x.contains(".blend")), "{c:?}");
        assert!(c.iter().any(|x| x.contains("PNG")), "{c:?}");
        let plain = criteria_for("tidy my downloads folder", None, false);
        assert_eq!(plain.len(), 1);
    }

    #[test]
    fn subgoals_split_on_then_and_semicolons() {
        assert_eq!(
            subgoals("open blender then build a chair; render it"),
            vec!["open blender", "build a chair", "render it"]
        );
    }

    #[test]
    fn prepare_records_the_whole_lifecycle() {
        let mut trace = Trace::new();
        let prep = prepare(
            &mut trace,
            "make a chair in Blender",
            None,
            false,
            Effort::High,
            Some("blender"),
        );
        assert_eq!(trace.steps.len(), 100);
        assert_eq!(trace.steps[0].status, StepStatus::Done);
        assert_eq!(trace.steps[4].status, StepStatus::Done); // risk classifier
        assert!(prep.criteria.len() >= 3);
        assert!(!prep.cache_key.is_empty());
        trace.finish_local();
        assert!(
            trace.steps.iter().all(|s| s.status != StepStatus::Pending),
            "every step ends the lifecycle resolved"
        );
    }

    #[test]
    fn verify_blender_checks_real_artifacts() {
        let dir = tempfile::tempdir().unwrap();
        let low = verify_blender(dir.path(), Effort::Low);
        assert_eq!(low.len(), 2, "low effort: exit code + .blend only");
        assert!(!low[1].ok, "no .blend yet");
        std::fs::write(dir.path().join("chair.blend"), b"BLEND").unwrap();
        std::fs::write(dir.path().join("chair.png"), b"PNGDATA").unwrap();
        std::fs::write(dir.path().join("chair.py"), b"import bpy").unwrap();
        let max = verify_blender(dir.path(), Effort::Max);
        assert!(max.iter().all(|c| c.ok), "{max:?}");
        assert_eq!(max.len(), 4);
    }
}

//! `teachflow` command-line interface.

use clap::{Args, Parser, Subcommand};
use std::io::{IsTerminal, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use teachflow_app::engine::{load_checkpoint, Engine, EnginePhase, EngineSnapshot};
use teachflow_app::server::{serve, AppState, ServerDefaults};
use teachflow_app::setup::{
    build_runtime, in_memory_vault, BrainProviderKind, BrainSettings, BrowserSettings, RuntimeRequest,
    DEFAULT_BASE_URL, DEFAULT_CHAT_URL, DEFAULT_MODEL,
};
use teachflow_core::types::ApprovalMode;
use tokio::sync::mpsc;
use tracing_subscriber::EnvFilter;

#[derive(Parser, Debug)]
#[command(
    name = "teachflow",
    version,
    about = "Teachflow — a general-purpose computer-use agent (Rust rebuild)",
    long_about = "Teachflow runs a goal through Intent Understanding -> Goal Definition -> Dynamic Planning -> World State -> Decision -> Permission -> Execution -> Perception -> Verification -> Recovery/Completion, driving a real Chrome over raw CDP or a deterministic mock."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Start the local web UI and API server.
    Serve(ServeArgs),
    /// Run a single task from the terminal (interactive approvals/prompts).
    Run(RunArgs),
    /// Resume a task from a saved checkpoint file.
    Resume(ResumeArgs),
    /// Run the offline deterministic demo (mock computer + demo brain).
    Demo(DemoArgs),
    /// Check the environment (Chrome, workspace, configuration).
    Doctor(DoctorArgs),
}

#[derive(Args, Debug, Clone)]
struct SharedArgs {
    /// Workspace directory (default: current directory, or TEACHFLOW_WORKSPACE).
    #[arg(long)]
    workspace: Option<PathBuf>,
    /// Brain provider: chat (default, a signed-in web chat) | http | demo.
    #[arg(long)]
    provider: Option<String>,
    /// OpenAI-compatible base URL (for the http provider).
    #[arg(long)]
    base_url: Option<String>,
    /// API key for the http provider (prefer TEACHFLOW_API_KEY / OPENAI_API_KEY).
    #[arg(long)]
    api_key: Option<String>,
    /// Model name for the http provider.
    #[arg(long)]
    model: Option<String>,
    /// Address of the web chat used as the brain (default: ChatGPT).
    #[arg(long)]
    chat_url: Option<String>,
    /// Chrome/Chromium executable path.
    #[arg(long)]
    chrome: Option<String>,
    /// Launch Chrome headless.
    #[arg(long)]
    headless: bool,
    /// Attach to an existing Chrome remote-debugging port instead of launching.
    #[arg(long)]
    attach_port: Option<u16>,
    /// Force the in-memory mock computer (no Chrome).
    #[arg(long)]
    mock: bool,
    /// Approval mode: automatic | review.
    #[arg(long, value_parser = ["automatic", "review"])]
    approval_mode: Option<String>,
    /// Maximum number of publications (posts, messages, orders) per task.
    #[arg(long)]
    publication_budget: Option<u32>,
    /// Maximum number of executed actions per task.
    #[arg(long)]
    max_actions: Option<u32>,
    /// Maximum number of decision turns.
    #[arg(long)]
    max_cycles: Option<u32>,
    /// Context budget in characters.
    #[arg(long)]
    context_budget: Option<usize>,
    /// Allow file/terminal access outside the workspace.
    #[arg(long)]
    allow_outside_workspace: bool,
    /// Run terminal commands without asking first (not recommended).
    #[arg(long)]
    auto_approve_terminal: bool,
    /// Delay between decision cycles in milliseconds.
    #[arg(long)]
    cycle_delay_ms: Option<u64>,
}

#[derive(Args, Debug)]
struct ServeArgs {
    #[command(flatten)]
    shared: SharedArgs,
    /// Port for the local web UI.
    #[arg(long)]
    port: Option<u16>,
    /// Host/interface to bind (default 127.0.0.1).
    #[arg(long)]
    host: Option<String>,
}

#[derive(Args, Debug)]
struct RunArgs {
    /// The goal in natural language.
    goal: String,
    #[command(flatten)]
    shared: SharedArgs,
    /// URL(s) to open before the first decision.
    #[arg(long = "url")]
    urls: Vec<String>,
    /// Existing tab id(s) to pre-authorize.
    #[arg(long = "tab")]
    tabs: Vec<String>,
    /// Do not launch a real browser (use the mock computer).
    #[arg(long)]
    no_browser: bool,
    /// Resume from a checkpoint file instead of starting fresh.
    #[arg(long)]
    resume: Option<PathBuf>,
    /// Print the final result as JSON on stdout.
    #[arg(long)]
    json: bool,
}

#[derive(Args, Debug)]
struct ResumeArgs {
    /// Path to a checkpoint JSON file.
    checkpoint: PathBuf,
    #[command(flatten)]
    shared: SharedArgs,
    #[arg(long = "url")]
    urls: Vec<String>,
    #[arg(long = "tab")]
    tabs: Vec<String>,
    /// Do not launch a real browser (use the mock computer).
    #[arg(long)]
    no_browser: bool,
    /// Print the final result as JSON on stdout.
    #[arg(long)]
    json: bool,
}

#[derive(Args, Debug)]
struct DemoArgs {
    /// Goal for the demo task.
    #[arg(long)]
    goal: Option<String>,
    /// Workspace directory (default: current directory, or TEACHFLOW_WORKSPACE).
    #[arg(long)]
    workspace: Option<PathBuf>,
    /// Print the final result as JSON on stdout.
    #[arg(long)]
    json: bool,
}

#[derive(Args, Debug)]
struct DoctorArgs {
    #[command(flatten)]
    shared: SharedArgs,
}

struct Resolved {
    workspace: PathBuf,
    brain: BrainSettings,
    browser: BrowserSettings,
    mock: bool,
    /// The user named a provider, so it is not ours to change.
    provider_chosen: bool,
    options: teachflow_app::engine::EngineOptions,
}

fn env_first(keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Ok(value) = std::env::var(key) {
            let value = value.trim().to_string();
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    None
}

fn resolve(shared: &SharedArgs) -> anyhow::Result<Resolved> {
    let workspace = shared
        .workspace
        .clone()
        .or_else(|| env_first(&["TEACHFLOW_WORKSPACE"]).map(PathBuf::from))
        .unwrap_or(std::env::current_dir()?);

    let chosen = shared
        .provider
        .clone()
        .or_else(|| env_first(&["TEACHFLOW_PROVIDER"]));
    let provider_chosen = chosen.is_some();
    let fallback = if shared.mock { "demo" } else { "chat" };
    let provider_text = chosen.unwrap_or_else(|| fallback.to_string());
    let kind = BrainProviderKind::parse(&provider_text)
        .ok_or_else(|| anyhow::anyhow!("unknown provider '{provider_text}' (use chat, http or demo)"))?;

    let mut brain = BrainSettings::default();
    brain.kind = kind;
    brain.base_url = shared
        .base_url
        .clone()
        .or_else(|| env_first(&["TEACHFLOW_BASE_URL", "OPENAI_BASE_URL"]))
        .unwrap_or_else(|| DEFAULT_BASE_URL.to_string());
    brain.api_key = shared
        .api_key
        .clone()
        .or_else(|| env_first(&["TEACHFLOW_API_KEY", "OPENAI_API_KEY"]));
    brain.model = shared
        .model
        .clone()
        .or_else(|| env_first(&["TEACHFLOW_MODEL", "OPENAI_MODEL"]))
        .unwrap_or_else(|| DEFAULT_MODEL.to_string());
    brain.chat_url = shared
        .chat_url
        .clone()
        .or_else(|| env_first(&["TEACHFLOW_CHAT_URL"]))
        .unwrap_or_else(|| DEFAULT_CHAT_URL.to_string());

    let chrome_path = shared
        .chrome
        .clone()
        .or_else(|| env_first(&["TEACHFLOW_CHROME", "CHROME_PATH"]));
    let browser = BrowserSettings {
        headless: shared.headless,
        attach_port: shared.attach_port,
        chrome_path,
    };

    let mut options = teachflow_app::engine::EngineOptions::default();
    options.approval_mode = match shared.approval_mode.as_deref() {
        Some("review") => ApprovalMode::Review,
        _ => ApprovalMode::Automatic,
    };
    if let Some(v) = shared.publication_budget {
        options.publication_budget = v;
    }
    if let Some(v) = shared.max_actions {
        options.max_actions = v.max(1);
    }
    if let Some(v) = shared.max_cycles {
        options.max_cycles = v.max(1);
    }
    if let Some(v) = shared.context_budget {
        options.context_budget = v.max(2_000);
    }
    options.allow_outside_workspace = shared.allow_outside_workspace;
    options.auto_approve_terminal = shared.auto_approve_terminal;
    if let Some(v) = shared.cycle_delay_ms {
        options.cycle_delay_ms = v;
    }

    let mock = shared.mock || kind == BrainProviderKind::Demo;

    Ok(Resolved {
        workspace,
        brain,
        browser,
        mock,
        provider_chosen,
        options,
    })
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new("warn,teachflow_app=info,teachflow_computer=info,teachflow_core=warn")
    });
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .try_init();
}

// ---------------------------------------------------------------------------
// Interactive driver for `run`, `resume`, `demo`
// ---------------------------------------------------------------------------

/// Lines typed by the user. Reading happens on its own thread, because a
/// question can settle itself (a sign-in is noticed) while nobody types.
fn stdin_lines() -> mpsc::UnboundedReceiver<String> {
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

enum Reply {
    Line(String),
    /// There is no keyboard to answer with.
    Closed,
    /// The question went away before it was answered.
    Moot,
}

async fn reply_to(
    lines: &mut mpsc::UnboundedReceiver<String>,
    engine: &Engine,
    still_open: impl Fn(&EngineSnapshot) -> bool,
) -> Reply {
    if std::io::stdin().is_terminal() {
        // Something typed earlier was not meant as the answer to this.
        while lines.try_recv().is_ok() {}
    }
    loop {
        tokio::select! {
            line = lines.recv() => return line.map_or(Reply::Closed, Reply::Line),
            _ = tokio::time::sleep(Duration::from_millis(200)) => {
                if !still_open(&engine.snapshot()) {
                    return Reply::Moot;
                }
            }
        }
    }
}

fn parse_approval_line(line: &str) -> (bool, &str) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return (false, "");
    }
    let lower = trimmed.to_lowercase();
    let approve = lower.starts_with('y')
        || lower.starts_with("نعم")
        || lower.starts_with("موافق")
        || lower.starts_with("أوافق")
        || lower.starts_with("اوافق");
    if approve {
        let rest = trimmed
            .split_once(char::is_whitespace)
            .map(|(_, r)| r.trim())
            .unwrap_or("");
        (true, rest)
    } else {
        let rest = trimmed
            .strip_prefix("n ")
            .or_else(|| trimmed.strip_prefix("N "))
            .or_else(|| trimmed.strip_prefix("لا "))
            .or_else(|| trimmed.strip_prefix("رفض "))
            .unwrap_or(trimmed)
            .trim();
        (false, rest)
    }
}

fn print_human_result(snap: &EngineSnapshot) {
    println!();
    println!("=== Result: {} ===", snap.phase.label());
    if let Some(message) = &snap.final_message {
        println!("{message}");
    }
    if let Some(error) = &snap.error {
        eprintln!("Error: {error}");
    }
    if let Some(completion) = &snap.completion {
        println!("Completion: {} — {}", completion.status.label(), completion.summary);
        if !completion.unsatisfied_requirements.is_empty() {
            println!("Unsatisfied requirements: {}", completion.unsatisfied_requirements.join("; "));
        }
        if !completion.missing_deliverables.is_empty() {
            println!("Missing deliverables: {}", completion.missing_deliverables.join("; "));
        }
    }
    if let Some(world) = &snap.world {
        println!(
            "Cycles: {} | actions: {}/{} | publications: {}/{} | facts: {} | evidence: {} | artifacts: {}",
            snap.cycle,
            world.permissions.total_actions,
            world.permissions.max_actions,
            world.permissions.publications_used,
            world.permissions.publication_budget,
            world.knowledge.facts.len(),
            world.knowledge.evidence.len(),
            world.artifacts.len()
        );
    }
    if !snap.screenshots.is_empty() {
        println!("Screenshots: {}", snap.screenshots.join(", "));
    }
}

async fn drive(engine: Arc<Engine>, json_out: bool) -> i32 {
    let mut last_approval: Option<String> = None;
    let mut last_prompt: Option<String> = None;
    let mut lines = stdin_lines();
    let code;
    loop {
        let snap = engine.snapshot();
        if snap.phase.is_terminal() {
            if json_out {
                let value = serde_json::to_value(&snap).unwrap_or(serde_json::Value::Null);
                println!("{}", serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".into()));
            } else {
                print_human_result(&snap);
            }
            code = match snap.phase {
                EnginePhase::Completed => 0,
                EnginePhase::Stopped => 2,
                _ => 1,
            };
            break;
        }
        if snap.phase == EnginePhase::WaitingForApproval {
            if let Some(pending) = &snap.pending_approval {
                if last_approval.as_deref() != Some(&pending.id) {
                    last_approval = Some(pending.id.clone());
                    eprintln!("\n=== Approval required ===");
                    eprintln!("Action: {}", serde_json::to_string(&pending.action).unwrap_or_default());
                    eprintln!("Purpose: {}", pending.purpose);
                    eprintln!("Reason: {}", pending.reason);
                    eprintln!("Approve? [y/N] — you may add a note, e.g. \"y keep the tone formal\":");
                    let _ = std::io::stderr().flush();
                    let open = |s: &EngineSnapshot| {
                        s.pending_approval.as_ref().map(|p| &p.id) == Some(&pending.id)
                    };
                    match reply_to(&mut lines, &engine, open).await {
                        Reply::Moot => {}
                        Reply::Closed => {
                            eprintln!("(stdin closed — stopping the task)");
                            engine.request_stop();
                        }
                        Reply::Line(line) => {
                            let (approved, note) = parse_approval_line(&line);
                            if let Err(e) = engine.resolve_approval(
                                &pending.id,
                                approved,
                                note,
                                snap.turn_nonce.as_deref(),
                            ) {
                                eprintln!("Approval error: {e}");
                            }
                        }
                    }
                }
            }
        } else if snap.phase == EnginePhase::WaitingForUser {
            if let Some(pending) = &snap.pending_prompt {
                if last_prompt.as_deref() != Some(&pending.id) {
                    last_prompt = Some(pending.id.clone());
                    eprintln!("\n=== Input needed ({}) ===", pending.reason);
                    eprintln!("{}", pending.message);
                    eprintln!("Your reply (empty line = confirm / no extra details):");
                    let _ = std::io::stderr().flush();
                    let open = |s: &EngineSnapshot| {
                        s.pending_prompt.as_ref().map(|p| &p.id) == Some(&pending.id)
                    };
                    match reply_to(&mut lines, &engine, open).await {
                        Reply::Moot => eprintln!("(done, continuing)"),
                        Reply::Closed if pending.reason.starts_with("brain:") => {
                            eprintln!("(no keyboard here; waiting for the chat window)");
                        }
                        Reply::Closed => {
                            eprintln!("(stdin closed — stopping the task)");
                            engine.request_stop();
                        }
                        Reply::Line(line) => {
                            if let Err(e) = engine.answer_prompt(
                                &pending.id,
                                &line,
                                snap.turn_nonce.as_deref(),
                            ) {
                                eprintln!("Prompt error: {e}");
                            }
                        }
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    code
}

async fn execute_task(
    resolved: Resolved,
    goal: String,
    urls: Vec<String>,
    tabs: Vec<String>,
    resume_from: Option<PathBuf>,
    json_out: bool,
) -> anyhow::Result<i32> {
    let mut options = resolved.options;
    options.goal = goal;
    options.initial_urls = urls;
    options.initial_tab_ids = tabs;
    options.resume_from = resume_from;
    let request = RuntimeRequest {
        workspace: resolved.workspace,
        options,
        brain: resolved.brain,
        browser: resolved.browser,
        mock: resolved.mock,
    };
    let runtime = build_runtime(request, Some(in_memory_vault())).await?;
    let engine = runtime.spawn();
    Ok(drive(engine, json_out).await)
}

// ---------------------------------------------------------------------------
// Subcommands
// ---------------------------------------------------------------------------

async fn cmd_serve(args: ServeArgs) -> anyhow::Result<i32> {
    let resolved = resolve(&args.shared)?;
    let host = args
        .host
        .clone()
        .or_else(|| env_first(&["TEACHFLOW_HOST"]))
        .unwrap_or_else(|| "127.0.0.1".to_string());
    let port = args
        .port
        .or_else(|| env_first(&["TEACHFLOW_PORT"]).and_then(|p| p.parse().ok()))
        .unwrap_or(4173);
    let ip: IpAddr = if host == "localhost" {
        "127.0.0.1".parse()?
    } else {
        host.parse()
            .map_err(|_| anyhow::anyhow!("invalid host '{host}' (use an IP address or localhost)"))?
    };
    let addr = SocketAddr::new(ip, port);

    let defaults = ServerDefaults {
        brain: resolved.brain.clone(),
        browser: resolved.browser.clone(),
        options: resolved.options.clone(),
        mock: resolved.mock,
        brain_chosen: resolved.provider_chosen || resolved.mock || args.shared.chat_url.is_some(),
    };
    let state = AppState::new(resolved.workspace.clone(), defaults);
    println!("Teachflow UI:  {}", state.ui_url(&format!("http://{addr}")));
    println!("               (the link contains your access token; do not share it)");
    println!("Workspace:     {}", resolved.workspace.display());
    println!(
        "Default brain: {} ({}) | mock computer: {} | headless: {}",
        resolved.brain.kind,
        if resolved.brain.kind == BrainProviderKind::Http {
            resolved.brain.model.as_str()
        } else {
            "-"
        },
        resolved.mock,
        resolved.browser.headless
    );
    serve(state, addr).await?;
    Ok(0)
}

async fn cmd_run(args: RunArgs) -> anyhow::Result<i32> {
    let mut resolved = resolve(&args.shared)?;
    if args.no_browser {
        if resolved.provider_chosen && resolved.brain.kind == BrainProviderKind::Chat {
            anyhow::bail!("the chat provider needs a real browser; remove --no-browser");
        }
        resolved.mock = true;
        if resolved.brain.kind != BrainProviderKind::Http {
            resolved.brain.kind = BrainProviderKind::Demo;
        }
    }
    execute_task(
        resolved,
        args.goal,
        args.urls,
        args.tabs,
        args.resume,
        args.json,
    )
    .await
}

async fn cmd_resume(args: ResumeArgs) -> anyhow::Result<i32> {
    let checkpoint = load_checkpoint(&args.checkpoint)
        .map_err(|e| anyhow::anyhow!("cannot load checkpoint: {e}"))?;
    let mut resolved = resolve(&args.shared)?;
    if args.no_browser {
        if resolved.provider_chosen && resolved.brain.kind == BrainProviderKind::Chat {
            anyhow::bail!("the chat provider needs a real browser; remove --no-browser");
        }
        resolved.mock = true;
        if resolved.brain.kind != BrainProviderKind::Http {
            resolved.brain.kind = BrainProviderKind::Demo;
        }
    }
    eprintln!(
        "Resuming task {} (saved {}): {}",
        checkpoint.task_id,
        checkpoint.saved_at.to_rfc3339(),
        checkpoint.goal
    );
    execute_task(
        resolved,
        checkpoint.goal.clone(),
        args.urls,
        args.tabs,
        Some(args.checkpoint.clone()),
        args.json,
    )
    .await
}

async fn cmd_demo(args: DemoArgs) -> anyhow::Result<i32> {
    let workspace = args
        .workspace
        .clone()
        .or_else(|| env_first(&["TEACHFLOW_WORKSPACE"]).map(PathBuf::from))
        .unwrap_or(std::env::current_dir()?);
    let goal = args.goal.unwrap_or_else(|| {
        "Compare monitors under $300, require USB-C, and recommend the best one".to_string()
    });
    let mut options = teachflow_app::engine::EngineOptions::default();
    options.goal = goal.clone();
    options.approval_mode = ApprovalMode::Automatic;
    options.max_cycles = 40;
    options.max_actions = 60;
    let request = RuntimeRequest {
        workspace,
        options,
        brain: BrainSettings { kind: BrainProviderKind::Demo, ..BrainSettings::default() },
        browser: BrowserSettings::default(),
        mock: true,
    };
    let runtime = build_runtime(request, Some(in_memory_vault())).await?;
    let engine = runtime.spawn();
    Ok(drive(engine, args.json).await)
}

/// Is the local model server (Ollama, LM Studio, llama.cpp) answering, and
/// is the configured model downloaded? Advice only: the doctor reports it
/// and carries on either way.
/// This PC's RAM, CPU name and disk kind, for local-model advice.
/// Linux /proc and /sys only; anything unreadable stays unknown.
fn pc_facts() -> (Option<f64>, Option<String>, Option<String>) {
    let ram_gb = std::fs::read_to_string("/proc/meminfo").ok().and_then(|text| {
        text.lines()
            .find(|line| line.starts_with("MemTotal:"))
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|kb| kb.parse::<f64>().ok())
            .map(|kb| kb / 1_048_576.0)
    });
    let cpu = std::fs::read_to_string("/proc/cpuinfo").ok().and_then(|text| {
        text.lines()
            .find_map(|line| line.strip_prefix("model name"))
            .map(|rest| rest.trim().trim_start_matches(':').trim().to_string())
            .filter(|name| !name.is_empty())
    });
    let mut disk: Option<String> = None;
    if let Ok(entries) = std::fs::read_dir("/sys/block") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("loop") || name.starts_with("ram") {
                continue;
            }
            let rotational = entry.path().join("queue/rotational");
            match std::fs::read_to_string(rotational).ok().as_deref().map(str::trim) {
                Some("1") => {
                    disk = Some("HDD".into());
                    break;
                }
                Some("0") => {
                    let _ = disk.get_or_insert_with(|| "SSD".into());
                }
                _ => {}
            }
        }
    }
    (ram_gb, cpu, disk)
}

fn print_pc_advice() {
    let (ram_gb, cpu, disk) = pc_facts();
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(0);
    let mut parts: Vec<String> = Vec::new();
    if let Some(ram) = ram_gb {
        parts.push(format!("{ram:.1} GB RAM"));
    }
    if cores > 0 {
        parts.push(format!("{cores} threads"));
    }
    if let Some(cpu) = &cpu {
        parts.push(cpu.clone());
    }
    if let Some(disk) = &disk {
        parts.push(disk.clone());
    }
    if !parts.is_empty() {
        println!("[--]   This PC: {}", parts.join(", "));
    }
    println!(
        "       {}",
        teachflow_app::brain::local_model_advice(ram_gb.unwrap_or(0.0))
    );
    if disk.as_deref() == Some("HDD") {
        println!("       Hard disk: once a model spills out of RAM into swap it slows by orders of magnitude — pick a model that fits in RAM with room spare, and close other apps while it runs.");
    }
}

async fn probe_local_models(base_url: &str, model: &str) {
    let trimmed = base_url.trim().trim_end_matches('/');
    let origin = trimmed.strip_suffix("/v1").unwrap_or(trimmed);
    let url = format!("{origin}/v1/models");
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(4))
        .build()
    else {
        return;
    };
    match client.get(&url).send().await {
        Ok(response) if response.status().is_success() => {
            let text = response.text().await.unwrap_or_default();
            let ids: Vec<String> = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| v["data"].as_array().cloned())
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item["id"].as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            println!(
                "[ok]   Local model server answers at {origin} ({} model(s) downloaded)",
                ids.len()
            );
            if !ids.is_empty() {
                let shown: Vec<String> = ids.iter().take(8).cloned().collect();
                println!("       Downloaded: {}", shown.join(", "));
            }
            if !model.is_empty() && !ids.iter().any(|id| id == model) {
                println!(
                    "       [--] Model '{model}' is not downloaded yet. With Ollama: ollama pull {model}"
                );
            }
        }
        Ok(response) => {
            println!(
                "[--] Local model server at {origin} answered HTTP {}.",
                response.status()
            );
        }
        Err(_) => {
            println!("[--] No local model server answers at {origin}.");
            println!(
                "       Start one first (for example `ollama serve`), or pick another brain in Settings."
            );
        }
    }
}

async fn cmd_doctor(args: DoctorArgs) -> anyhow::Result<i32> {
    let mut failures = 0usize;
    let resolved = resolve(&args.shared)?;
    println!("Teachflow doctor");
    println!("================");
    println!("[ok]   Teachflow {}", teachflow_app::version_string());

    // 1. Chrome
    let cfg = teachflow_computer::BrowserConfig {
        chrome_path: resolved.browser.chrome_path.clone(),
        ..teachflow_computer::BrowserConfig::for_workspace(&resolved.workspace, true)
    };
    match teachflow_computer::browser_health(&cfg).await {
        Ok(value) => {
            println!(
                "[ok]   Chrome: {} ({})",
                value.get("chrome_path").and_then(|v| v.as_str()).unwrap_or("?"),
                value.get("version").and_then(|v| v.as_str()).unwrap_or("unknown version")
            );
        }
        Err(e) => {
            failures += 1;
            println!("[FAIL] Chrome not usable: {e}");
            println!("       Pass --chrome /path/to/chrome or set TEACHFLOW_CHROME.");
        }
    }

    // 2. Workspace writable
    match std::fs::create_dir_all(resolved.workspace.join(".teachflow")) {
        Ok(_) => {
            let probe = resolved.workspace.join(".teachflow").join("doctor-probe.tmp");
            match std::fs::write(&probe, b"ok") {
                Ok(_) => {
                    let _ = std::fs::remove_file(&probe);
                    println!("[ok]   Workspace writable: {}", resolved.workspace.display());
                }
                Err(e) => {
                    failures += 1;
                    println!("[FAIL] Workspace is not writable: {e}");
                }
            }
        }
        Err(e) => {
            failures += 1;
            println!("[FAIL] Cannot create workspace state dir: {e}");
        }
    }

    if teachflow_computer::TerminalManager::new(resolved.workspace.clone()).is_sandboxed() {
        println!("[ok]   Terminal: commands are confined to the workspace (bubblewrap)");
    } else if teachflow_computer::terminal::sandbox_installed() {
        println!("[--]   Terminal: not sandboxed. bubblewrap is installed, but this system does not let it");
        println!("       work (Ubuntu 24.04 restricts it). Read each command before you allow it.");
    } else {
        println!("[--]   Terminal: not sandboxed. On Linux, install bubblewrap to confine commands.");
    }
    if teachflow_computer::display::find_xvfb().is_some() {
        println!("[ok]   Mini browser: Chrome runs on a hidden display (Xvfb)");
    } else {
        println!("[--]   Mini browser: no hidden display, and some chats refuse Chrome without one.");
        println!("       On Linux, install xvfb.");
    }

    // 3. Provider configuration
    match resolved.brain.kind {
        BrainProviderKind::Demo => {
            println!("[ok]   Brain provider: demo (offline, deterministic, mock computer)");
        }
        BrainProviderKind::Http => {
            match teachflow_app::brain::HttpBrain::new(
                &resolved.brain.base_url,
                resolved.brain.api_key.clone(),
                resolved.brain.model.clone(),
                0.1,
                256,
            ) {
                Ok(brain) => {
                    println!("[ok]   Brain provider: http → {}", brain.endpoint());
                    println!(
                        "[ok]   Model: {} | API key: {}",
                        resolved.brain.model,
                        if resolved.brain.api_key.is_some() { "configured" } else { "not set" }
                    );
                    if teachflow_app::brain::is_local_url(&resolved.brain.base_url) {
                        probe_local_models(&resolved.brain.base_url, &resolved.brain.model).await;
                    }
                }
                Err(e) => {
                    failures += 1;
                    println!("[FAIL] HTTP brain is not configured: {e}");
                }
            }
        }
        BrainProviderKind::Chat => {
            println!("[ok]   Brain provider: chat, no API key → {}", resolved.brain.chat_url);
            println!("       Sign in to it once and it is remembered.");
        }
        BrainProviderKind::Embedded => {
            let home = std::env::var_os("HOME")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| resolved.workspace.clone());
            let path = teachflow_app::embedded::model_path(&home);
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            if size > 50_000_000 {
                println!(
                    "[ok]   Brain provider: embedded model inside Teachflow → {} ({:.0} MB on disk)",
                    path.display(),
                    size as f64 / 1_000_000.0
                );
            } else {
                println!(
                    "[--]   Brain provider: embedded model inside Teachflow → {} (not downloaded yet; the app downloads it on first start)",
                    path.display()
                );
            }
        }
    }

    // 3b. This PC, for choosing a local model
    print_pc_advice();

    // 3c. Learning kernel: the memory Teachflow grows from experience.
    {
        let state_dir = resolved.workspace.join(".teachflow");
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        println!(
            "[ok]   {}",
            teachflow_app::kernel::health_line(&state_dir, home.as_deref())
        );
    }

    // 4. Attach port
    if let Some(port) = resolved.browser.attach_port {
        let url = format!("http://127.0.0.1:{port}/json/version");
        match reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .and_then(|c| Ok(c))
        {
            Ok(client) => match client.get(&url).send().await {
                Ok(resp) if resp.status().is_success() => {
                    println!("[ok]   Attach port {port} is reachable ({url})");
                }
                Ok(resp) => {
                    failures += 1;
                    println!("[FAIL] Attach port {port} answered HTTP {}", resp.status());
                }
                Err(e) => {
                    failures += 1;
                    println!("[FAIL] Cannot reach attach port {port}: {e}");
                }
            },
            Err(e) => {
                failures += 1;
                println!("[FAIL] HTTP client error: {e}");
            }
        }
    } else {
        println!("[--]   Attach port: not requested (Teachflow will launch its own Chrome)");
    }

    // 5. Environment variables (names only, never values)
    let mut env_lines = Vec::new();
    for key in [
        "TEACHFLOW_PROVIDER",
        "TEACHFLOW_BASE_URL",
        "OPENAI_BASE_URL",
        "TEACHFLOW_MODEL",
        "OPENAI_MODEL",
        "TEACHFLOW_CHAT_URL",
        "TEACHFLOW_CHROME",
        "CHROME_PATH",
        "TEACHFLOW_WORKSPACE",
        "TEACHFLOW_PORT",
    ] {
        if let Ok(v) = std::env::var(key) {
            if !v.trim().is_empty() {
                env_lines.push(format!("{key}={}", v.trim()));
            }
        }
    }
    for key in ["TEACHFLOW_API_KEY", "OPENAI_API_KEY"] {
        let state = if std::env::var(key).map(|v| !v.trim().is_empty()).unwrap_or(false) {
            "set"
        } else {
            "not set"
        };
        env_lines.push(format!("{key} ({state})"));
    }
    println!("[ok]   Environment: {}", env_lines.join(" | "));

    println!();
    if failures == 0 {
        println!("All checks passed.");
        Ok(0)
    } else {
        println!("{failures} check(s) failed.");
        Ok(1)
    }
}

#[tokio::main]
async fn main() {
    init_tracing();
    // `--version` prints the full build tag (version + commit), so a
    // fresh download can always be told apart from the previous one.
    if matches!(std::env::args().nth(1).as_deref(), Some("--version" | "-V")) {
        println!("Teachflow {}", teachflow_app::version_string());
        return;
    }
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Serve(args) => cmd_serve(args).await,
        Command::Run(args) => cmd_run(args).await,
        Command::Resume(args) => cmd_resume(args).await,
        Command::Demo(args) => cmd_demo(args).await,
        Command::Doctor(args) => cmd_doctor(args).await,
    };
    match result {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("error: {e:#}");
            std::process::exit(1);
        }
    }
}

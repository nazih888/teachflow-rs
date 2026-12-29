//! Teachflow native desktop shell.
//!
//! Starts the local Teachflow server (embedded UI + JSON/SSE API) in-process
//! and opens it inside a dedicated GTK/WebKit window (via `tao` + `wry`):
//! no browser tab, no address bar, its own taskbar/dock entry.
//!
//! Clicking the launcher icon in the desktop environment runs this binary;
//! closing the window shuts the whole app (including the local server) down.

use clap::Parser;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop};
use tao::platform::unix::WindowExtUnix;
use tao::window::{Icon, WindowBuilder};
use teachflow_app::engine::EngineOptions;
use teachflow_app::server::{asked_to_end, router, AppState, ServerDefaults};
use teachflow_app::setup::{
    BrainProviderKind, BrainSettings, BrowserSettings, DEFAULT_BASE_URL, DEFAULT_CHAT_URL,
    DEFAULT_MODEL,
};
use teachflow_core::types::ApprovalMode;
use tracing_subscriber::EnvFilter;
use wry::{NewWindowResponse, WebViewBuilder, WebViewBuilderExtUnix};

#[derive(Parser, Debug)]
#[command(
    name = "teachflow-desktop",
    version,
    about = "Teachflow desktop app — native window around the local Teachflow UI"
)]
struct Cli {
    /// Workspace directory (default: $TEACHFLOW_WORKSPACE or ~/Teachflow).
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
    /// Run Chrome without any display (default: on a hidden one, inside the app).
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
    /// Maximum number of publications (mutating public posts) per task.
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
    /// Preferred local port (default: random free port on 127.0.0.1).
    #[arg(long)]
    port: Option<u16>,
    /// Enable WebKit developer tools (right click -> Inspect Element).
    #[arg(long)]
    devtools: bool,
    /// Render the window, report the loaded UI state over IPC and exit (diagnostics).
    #[arg(long)]
    smoke_test: bool,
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

fn default_workspace() -> PathBuf {
    if let Some(ws) = env_first(&["TEACHFLOW_WORKSPACE", "TEACHFLOW_DESKTOP_WORKSPACE"]) {
        return PathBuf::from(ws);
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join("Teachflow");
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

struct Resolved {
    /// The user named the brain, so it goes before the one used last.
    brain_chosen: bool,
    workspace: PathBuf,
    brain: BrainSettings,
    browser: BrowserSettings,
    mock: bool,
    options: EngineOptions,
}

fn resolve(cli: &Cli) -> anyhow::Result<Resolved> {
    let workspace = cli.workspace.clone().unwrap_or_else(default_workspace);

    let provider = cli
        .provider
        .clone()
        .or_else(|| env_first(&["TEACHFLOW_PROVIDER"]));
    let brain_chosen = provider.is_some() || cli.chat_url.is_some() || cli.mock;
    let provider_text = provider.unwrap_or_else(|| "chat".to_string());
    let kind = BrainProviderKind::parse(&provider_text)
        .ok_or_else(|| anyhow::anyhow!("unknown provider '{provider_text}' (use chat, http or demo)"))?;

    let mut brain = BrainSettings::default();
    brain.kind = kind;
    brain.base_url = cli
        .base_url
        .clone()
        .or_else(|| env_first(&["TEACHFLOW_BASE_URL", "OPENAI_BASE_URL"]))
        .unwrap_or_else(|| DEFAULT_BASE_URL.to_string());
    brain.api_key = cli
        .api_key
        .clone()
        .or_else(|| env_first(&["TEACHFLOW_API_KEY", "OPENAI_API_KEY"]));
    brain.model = cli
        .model
        .clone()
        .or_else(|| env_first(&["TEACHFLOW_MODEL", "OPENAI_MODEL"]))
        .unwrap_or_else(|| DEFAULT_MODEL.to_string());
    brain.chat_url = cli
        .chat_url
        .clone()
        .or_else(|| env_first(&["TEACHFLOW_CHAT_URL"]))
        .unwrap_or_else(|| DEFAULT_CHAT_URL.to_string());

    let chrome_path = cli
        .chrome
        .clone()
        .or_else(|| env_first(&["TEACHFLOW_CHROME", "CHROME_PATH"]));
    let browser = BrowserSettings {
        headless: cli.headless,
        attach_port: cli.attach_port,
        chrome_path,
    };

    let mut options = EngineOptions::default();
    options.approval_mode = match cli.approval_mode.as_deref() {
        Some("review") => ApprovalMode::Review,
        _ => ApprovalMode::Automatic,
    };
    if let Some(v) = cli.publication_budget {
        options.publication_budget = v;
    }
    if let Some(v) = cli.max_actions {
        options.max_actions = v.max(1);
    }
    if let Some(v) = cli.max_cycles {
        options.max_cycles = v.max(1);
    }
    if let Some(v) = cli.context_budget {
        options.context_budget = v.max(2_000);
    }
    options.allow_outside_workspace = cli.allow_outside_workspace;
    options.auto_approve_terminal = cli.auto_approve_terminal;
    if let Some(v) = cli.cycle_delay_ms {
        options.cycle_delay_ms = v;
    }

    Ok(Resolved {
        brain_chosen,
        workspace,
        brain,
        browser,
        // The desktop app defaults to a real browser when the user selects the
        // http/chat provider; only `--mock` forces the mock computer.
        mock: cli.mock,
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

fn load_icon() -> Option<Icon> {
    const PNG: &[u8] = include_bytes!("../icons/icon-128.png");
    let decoder = png::Decoder::new(std::io::Cursor::new(PNG));
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let data = &buf[..info.buffer_size()];
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::Rgb => data
            .chunks_exact(3)
            .flat_map(|c| [c[0], c[1], c[2], 255])
            .collect(),
        _ => return None,
    };
    Icon::from_rgba(rgba, info.width, info.height).ok()
}

const SMOKE_TEST_JS: &str = r#"
(function () {
  var sent = false;
  function probe() {
    if (sent) return;
    var phase = document.getElementById('phasePill');
    var goal = document.getElementById('goalInput');
    // The words are put there by the script, so they prove that it runs.
    if (!phase || !goal || !phase.textContent) return;
    sent = true;
    var style = window.getComputedStyle(document.body);
    window.ipc.postMessage(JSON.stringify({
      marker: 'teachflow-desktop-selftest',
      title: document.title,
      phase: phase.textContent,
      direction: style.direction,
      hasStartButton: !!document.getElementById('startBtn'),
      hasGoalInput: true,
      bodyTextLength: document.body.innerText.length,
      innerWidth: window.innerWidth,
      innerHeight: window.innerHeight,
      devicePixelRatio: window.devicePixelRatio
    }));
  }
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', function () { setTimeout(probe, 700); });
  } else {
    setTimeout(probe, 700);
  }
  var tries = 0;
  var timer = setInterval(function () {
    tries += 1;
    probe();
    if (sent || tries > 60) clearInterval(timer);
  }, 250);
})();
"#;

fn main() {
    init_tracing();
    if let Err(err) = run() {
        eprintln!("teachflow-desktop: {err:#}");
        std::process::exit(1);
    }
}

fn run() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let resolved = resolve(&cli)?;

    std::fs::create_dir_all(&resolved.workspace).map_err(|e| {
        anyhow::anyhow!(
            "cannot create workspace {}: {e}",
            resolved.workspace.display()
        )
    })?;

    let defaults = ServerDefaults {
        brain: resolved.brain.clone(),
        browser: resolved.browser.clone(),
        options: resolved.options.clone(),
        mock: resolved.mock,
        brain_chosen: resolved.brain_chosen,
    };
    let state = AppState::new(resolved.workspace.clone(), defaults);

    // Start the local server (embedded UI + API) on a loopback port.
    let tokio_rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| anyhow::anyhow!("cannot start async runtime: {e}"))?;
    let preferred_port = cli
        .port
        .or_else(|| env_first(&["TEACHFLOW_DESKTOP_PORT"]).and_then(|p| p.parse().ok()))
        .unwrap_or(0);
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), preferred_port);
    let listener = tokio_rt
        .block_on(async move { tokio::net::TcpListener::bind(addr).await })
        .map_err(|e| anyhow::anyhow!("cannot bind {addr}: {e}"))?;
    let local_addr = listener
        .local_addr()
        .map_err(|e| anyhow::anyhow!("cannot read local address: {e}"))?;
    let base_url = format!("http://127.0.0.1:{}", local_addr.port());
    let ui_url = state.ui_url(&base_url);
    let app = router(state.clone());
    tokio_rt.spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            tracing::error!(error = %e, "local Teachflow server stopped");
        }
    });
    let desk = state.desk.clone();
    let ending = desk.clone();
    let warm_up = !cli.smoke_test;
    tokio_rt.spawn(async move {
        if warm_up {
            ending.warm_up();
        }
        asked_to_end().await;
        ending.shutdown().await;
        std::process::exit(0);
    });

    eprintln!(
        "Teachflow desktop: {ui_url}\nWorkspace: {}",
        resolved.workspace.display()
    );

    // Native window: own title bar, icon, taskbar entry — no browser chrome.
    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title("Teachflow")
        .with_inner_size(LogicalSize::new(1400.0, 940.0))
        .with_min_inner_size(LogicalSize::new(980.0, 640.0))
        .with_maximized(true)
        .with_window_icon(load_icon())
        .build(&event_loop)
        .map_err(|e| anyhow::anyhow!("cannot create application window: {e}"))?;

    // With the slash: "http://127.0.0.1:41" is also how "http://127.0.0.1:4173"
    // and "http://127.0.0.1:41@other.site" begin.
    let nav_base = format!("{base_url}/");
    let own_base = base_url.clone();
    let smoke_test = cli.smoke_test;
    let mut builder = WebViewBuilder::new()
        .with_url(&ui_url)
        .with_background_color((0x10, 0x11, 0x13, 0xff))
        .with_clipboard(true)
        .with_devtools(cli.devtools)
        // Only the local Teachflow UI may load in the app window.
        .with_navigation_handler(move |url| {
            url.starts_with(&nav_base) || url == "about:blank"
        })
        // target="_blank" links (screenshots, artifacts) open in the system browser.
        .with_new_window_req_handler(move |url, _features| {
            // The system browser does not share this window's access cookie.
            let link = match url.strip_prefix(&own_base).filter(|path| path.starts_with('/')) {
                Some(path) => state.link_to(&own_base, path),
                None if url.starts_with("http://") || url.starts_with("https://") => url,
                None => return NewWindowResponse::Deny,
            };
            let _ = std::process::Command::new("xdg-open").arg(&link).spawn();
            NewWindowResponse::Deny
        });
    if smoke_test {
        builder = builder
            .with_initialization_script(SMOKE_TEST_JS)
            .with_ipc_handler(|request| {
                let body = request.body();
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(body) {
                    if value.get("marker").and_then(|v| v.as_str())
                        == Some("teachflow-desktop-selftest")
                    {
                        println!(
                            "DESKTOP_SMOKE_OK {}",
                            serde_json::to_string(&value).unwrap_or_default()
                        );
                        std::process::exit(0);
                    }
                }
            });
    }

    let vbox = window
        .default_vbox()
        .ok_or_else(|| anyhow::anyhow!("window has no GTK container"))?;
    let _webview = builder
        .build_gtk(vbox)
        .map_err(|e| anyhow::anyhow!("cannot create web view: {e}"))?;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        if let Event::WindowEvent {
            event: WindowEvent::CloseRequested,
            ..
        } = event
        {
            // Chrome saves the sign-ins when it is closed properly, which takes
            // a moment that nobody needs to watch.
            window.set_visible(false);
            tokio_rt.block_on(desk.shutdown());
            *control_flow = ControlFlow::Exit;
        }
    });
}

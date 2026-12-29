//! Browser adapter — launches or attaches to a real Chrome/Chromium instance
//! and controls authorized tabs through raw CDP (no chromedriver, no stealth or
//! anti-detection flags).
//!
//! Browser-level operations (listing/creating/closing tabs) use Chrome's
//! DevTools HTTP endpoints. Page-level operations connect to the page target
//! WebSocket and send CDP commands directly.

use crate::cdp::CdpClient;
use crate::display::{end_with_parent, HiddenDisplay};
use crate::files::{make_artifact, sanitize_filename, sha256_hex, FileAdapter};
use crate::perception::{build_observation, parse_raw_snapshot, AxSummary, SNAPSHOT_JS};
use base64::Engine;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use teachflow_core::computer::{ComputerError, ComputerResult};
use teachflow_core::types::*;
use tokio::process::{Child, Command};
use tokio::time::sleep;

#[derive(Debug, Clone)]
pub struct BrowserConfig {
    pub chrome_path: Option<String>,
    /// When set, attach to an already-running Chrome on this remote debugging
    /// port instead of launching a new one.
    pub remote_debugging_port: Option<u16>,
    pub headless: bool,
    pub window_width: u32,
    pub window_height: u32,
    pub profile_dir: PathBuf,
    pub downloads_dir: PathBuf,
    /// Sites (origins or host names) reserved for the brain's chat.
    pub brain_url_markers: Vec<String>,
    /// Keep Chrome's windows off the user's screen, because its pages are shown
    /// inside Teachflow. Uses a hidden display, or headless mode without one.
    pub hidden: bool,
}

impl BrowserConfig {
    pub fn for_workspace(workspace: &Path, headless: bool) -> Self {
        let state = workspace.join(".teachflow");
        Self {
            chrome_path: None,
            remote_debugging_port: None,
            headless,
            window_width: 1280,
            window_height: 900,
            profile_dir: state.join("chrome-profile"),
            downloads_dir: workspace.join("downloads"),
            brain_url_markers: Vec::new(),
            hidden: false,
        }
    }
}

pub struct BrowserAdapter {
    cfg: BrowserConfig,
    port: u16,
    base_url: String,
    attached: bool,
    child: Mutex<Option<Child>>,
    http: reqwest::Client,
    files: Mutex<FileAdapter>,
    brain_tabs: Mutex<HashSet<String>>,
    /// Which tab opened which; learned once per tab.
    openers: Mutex<HashMap<String, Option<String>>>,
    display: Mutex<Option<HiddenDisplay>>,
    closed: AtomicBool,
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

impl BrowserAdapter {
    /// Launch Chrome (or attach to an existing debugging port) and return a
    /// ready adapter.
    pub async fn start(cfg: BrowserConfig, files: FileAdapter) -> ComputerResult<Self> {
        if let Some(parent) = cfg.profile_dir.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| ComputerError::Browser(format!("cannot create state dir: {e}")))?;
        }
        std::fs::create_dir_all(&cfg.downloads_dir)
            .map_err(|e| ComputerError::Browser(format!("cannot create downloads dir: {e}")))?;
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(4))
            .build()
            .map_err(|e| ComputerError::Browser(format!("HTTP client error: {e}")))?;

        if let Some(port) = cfg.remote_debugging_port {
            let base_url = format!("http://127.0.0.1:{port}");
            let adapter = Self {
                cfg,
                port,
                base_url,
                attached: true,
                child: Mutex::new(None),
                http,
                files: Mutex::new(files),
                brain_tabs: Mutex::default(),
                openers: Mutex::default(),
                display: Mutex::new(None),
                closed: AtomicBool::new(false),
            };
            adapter.wait_for_version(Duration::from_secs(3)).await?;
            return Ok(adapter);
        }

        let chrome = resolve_chrome(&cfg)?;
        let port = pick_free_port()?;
        std::fs::create_dir_all(&cfg.profile_dir)
            .map_err(|e| ComputerError::Browser(format!("cannot create Chrome profile dir: {e}")))?;

        let mut display = None;
        let mut headless = cfg.headless;
        if cfg.hidden && !headless {
            let state = cfg.profile_dir.parent().unwrap_or(&cfg.profile_dir);
            match HiddenDisplay::start(state).await {
                Ok(started) => display = Some(started),
                Err(reason) => {
                    tracing::warn!("no hidden display ({reason}); Chrome runs without a window, which some chats refuse");
                    headless = true;
                }
            }
        }

        let mut cmd = Command::new(&chrome);
        if let Some(display) = &display {
            display.apply_to(&mut cmd);
            cmd.arg("--ozone-platform=x11");
        }
        cmd.arg(format!("--remote-debugging-port={port}"))
            .arg(format!("--user-data-dir={}", cfg.profile_dir.display()))
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .arg("--disable-background-networking")
            .arg("--disable-component-update")
            .arg("--disable-sync")
            .arg("--disable-features=Translate,MediaRouter,OptimizationHints")
            // The chat and the work page are open side by side, and the one
            // behind must keep rendering or its content never arrives.
            .arg("--disable-background-timer-throttling")
            .arg("--disable-backgrounding-occluded-windows")
            .arg("--disable-renderer-backgrounding")
            .arg(format!("--window-size={},{}", cfg.window_width, cfg.window_height))
            .arg("--window-position=40,40");
        if headless {
            cmd.arg("--headless=new").arg("--disable-gpu");
        }
        if let Ok(extra) = std::env::var("TEACHFLOW_CHROME_ARGS") {
            for arg in extra.split_whitespace() {
                cmd.arg(arg);
            }
        }
        cmd.arg("about:blank");
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        end_with_parent(&mut cmd);

        let child = cmd.spawn().map_err(|e| {
            ComputerError::Browser(format!("failed to launch Chrome at '{chrome}': {e}"))
        })?;

        let base_url = format!("http://127.0.0.1:{port}");
        let adapter = Self {
            cfg,
            port,
            base_url,
            attached: false,
            child: Mutex::new(Some(child)),
            http,
            files: Mutex::new(files),
            brain_tabs: Mutex::default(),
            openers: Mutex::default(),
            display: Mutex::new(display),
            closed: AtomicBool::new(false),
        };
        if let Err(err) = adapter.wait_for_version(Duration::from_secs(25)).await {
            adapter.shutdown().await;
            return Err(ComputerError::Browser(format!(
                "{err}. Chrome binary: '{chrome}'. If there is no display, run with --headless."
            )));
        }
        Ok(adapter)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn is_attached(&self) -> bool {
        self.attached
    }

    pub fn files(&self) -> FileAdapter {
        locked(&self.files).clone()
    }

    /// Screenshots, uploads and downloads belong to the task that is running.
    pub fn use_files(&self, files: FileAdapter) {
        *locked(&self.files) = files;
    }

    /// Reserve a tab, and every window it opens, for a chat.
    pub fn add_brain_tab(&self, tab_id: &str) {
        locked(&self.brain_tabs).insert(tab_id.to_string());
    }

    /// `tab_id`, the tab that opened it, and so on.
    fn ancestry(&self, tab_id: &str) -> Vec<String> {
        let openers = locked(&self.openers);
        let mut line = vec![tab_id.to_string()];
        while let Some(Some(opener)) = line.last().and_then(|id| openers.get(id)) {
            if line.contains(opener) {
                break;
            }
            line.push(opener.clone());
        }
        line
    }

    fn is_brain_tab(&self, tab_id: &str, url: &str) -> bool {
        let line = self.ancestry(tab_id);
        let brains = locked(&self.brain_tabs);
        if line.iter().any(|id| brains.contains(id)) {
            return true;
        }
        self.cfg
            .brain_url_markers
            .iter()
            .any(|marker| url_matches_marker(url, marker))
    }

    /// Can the user see and use this browser? False only for a headless Chrome
    /// that Teachflow started itself.
    pub fn is_visible(&self) -> bool {
        self.attached || !(self.cfg.headless || self.cfg.hidden)
    }

    /// Does Chrome run on a hidden display? The alternative to that and to a
    /// visible window is headless mode.
    pub fn has_hidden_display(&self) -> bool {
        locked(&self.display).is_some()
    }

    /// The hidden display Chrome runs on, if it has one.
    pub fn display_number(&self) -> Option<u32> {
        locked(&self.display).as_ref().map(|d| d.number())
    }

    #[allow(unused_assignments)]
    async fn wait_for_version(&self, timeout: Duration) -> ComputerResult<()> {
        let deadline = Instant::now() + timeout;
        let mut last_error: Option<String> = None;
        loop {
            if let Ok(mut guard) = self.child.lock() {
                if let Some(child) = guard.as_mut() {
                    if let Ok(Some(status)) = child.try_wait() {
                        return Err(ComputerError::Browser(format!(
                            "Chrome exited early with status {status}"
                        )));
                    }
                }
            }
            match self
                .http
                .get(format!("{}/json/version", self.base_url))
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => return Ok(()),
                Ok(resp) => last_error = Some(format!("HTTP {}", resp.status())),
                Err(err) => last_error = Some(err.to_string()),
            }
            if Instant::now() >= deadline {
                return Err(ComputerError::Browser(format!(
                    "Chrome DevTools endpoint did not become ready on port {} ({})",
                    self.port,
                    last_error.unwrap_or_else(|| "no response".to_string())
                )));
            }
            sleep(Duration::from_millis(150)).await;
        }
    }

    pub async fn version(&self) -> ComputerResult<Value> {
        self.http
            .get(format!("{}/json/version", self.base_url))
            .send()
            .await
            .map_err(|e| ComputerError::Browser(format!("cannot reach DevTools endpoint: {e}")))?
            .json::<Value>()
            .await
            .map_err(|e| ComputerError::Browser(format!("invalid /json/version response: {e}")))
    }

    /// Find out who opened the tabs that are new. A chat's sign-in window has
    /// to stay out of the agent's reach like the chat itself.
    async fn learn_openers(&self, targets: &[Value]) {
        let ids = |list: &[Value], key: &str| -> Vec<String> {
            list.iter().filter_map(|t| t[key].as_str().map(str::to_string)).collect()
        };
        let known = |id: &String| locked(&self.openers).contains_key(id);
        let new = ids(targets, "id");
        if new.iter().all(known) {
            return;
        }
        let Ok(all) = self.call_browser("Target.getTargets", json!({})).await else {
            return;
        };
        let mut openers = locked(&self.openers);
        for target in all["targetInfos"].as_array().into_iter().flatten() {
            if let Some(id) = target["targetId"].as_str() {
                openers.insert(id.to_string(), target["openerId"].as_str().map(str::to_string));
            }
        }
        for id in new {
            openers.entry(id).or_insert(None);
        }
    }

    /// A tab and the windows that it opened, directly or indirectly.
    pub async fn windows_of(&self, tab_id: &str) -> ComputerResult<Vec<TabInfo>> {
        let tabs = self.list_tabs().await?;
        Ok(tabs
            .into_iter()
            .filter(|t| self.ancestry(&t.id).iter().any(|id| id == tab_id))
            .collect())
    }

    async fn targets(&self) -> ComputerResult<Vec<Value>> {
        let value = self
            .http
            .get(format!("{}/json/list", self.base_url))
            .send()
            .await
            .map_err(|e| ComputerError::Browser(format!("cannot list tabs: {e}")))?
            .json::<Value>()
            .await
            .map_err(|e| ComputerError::Browser(format!("invalid /json/list response: {e}")))?;
        Ok(value
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|t| t.get("type").and_then(|v| v.as_str()) == Some("page"))
            .filter(|t| {
                !t.get("url")
                    .and_then(|v| v.as_str())
                    .map(|u| u.starts_with("devtools://"))
                    .unwrap_or(false)
            })
            .collect())
    }

    fn target_to_tab(&self, target: &Value) -> Option<TabInfo> {
        let id = target.get("id").and_then(|v| v.as_str())?.to_string();
        let url = target
            .get("url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let title = target
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let is_brain_tab = self.is_brain_tab(&id, &url);
        Some(TabInfo {
            id,
            title,
            url,
            is_brain_tab,
            authorized: false,
        })
    }

    pub async fn list_tabs(&self) -> ComputerResult<Vec<TabInfo>> {
        let targets = self.targets().await?;
        self.learn_openers(&targets).await;
        Ok(targets.iter().filter_map(|t| self.target_to_tab(t)).collect())
    }

    async fn ws_url(&self, tab_id: &str) -> ComputerResult<String> {
        let targets = self.targets().await?;
        for target in targets {
            if target.get("id").and_then(|v| v.as_str()) == Some(tab_id) {
                return target
                    .get("webSocketDebuggerUrl")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .ok_or_else(|| {
                        ComputerError::Browser(format!(
                            "tab {tab_id} has no WebSocket debugger URL (is another client attached?)"
                        ))
                    });
            }
        }
        Err(ComputerError::TabNotFound(tab_id.to_string()))
    }

    pub async fn connect(&self, tab_id: &str) -> ComputerResult<CdpClient> {
        let ws = self.ws_url(tab_id).await?;
        CdpClient::connect(&ws)
            .await
            .map_err(ComputerError::Cdp)
    }

    pub async fn call_cdp(&self, tab_id: &str, method: &str, params: Value) -> ComputerResult<Value> {
        let mut client = self.connect(tab_id).await?;
        let result = client.call(method, params).await;
        client.close().await;
        result.map_err(ComputerError::Cdp)
    }

    pub async fn evaluate(&self, tab_id: &str, expression: &str) -> ComputerResult<Value> {
        let mut client = self.connect(tab_id).await?;
        let result = client.evaluate(expression).await;
        client.close().await;
        result.map_err(ComputerError::Cdp)
    }

    pub async fn open_tab(&self, url: &str, _name: Option<&str>) -> ComputerResult<TabInfo> {
        if self.cfg.hidden && !self.attached {
            // A tab in the window of a chat would put the chat in the
            // background, where it stops drawing.
            return self.open_window(url, self.cfg.window_width, self.cfg.window_height).await;
        }
        self.open_in_tab(url).await
    }

    async fn open_in_tab(&self, url: &str) -> ComputerResult<TabInfo> {
        let target_url = if url.trim().is_empty() { "about:blank" } else { url };
        let encoded: String = url::form_urlencoded::byte_serialize(target_url.as_bytes()).collect();
        let resp = self
            .http
            .put(format!("{}/json/new?{encoded}", self.base_url))
            .send()
            .await
            .map_err(|e| ComputerError::Browser(format!("cannot open tab: {e}")))?;
        if !resp.status().is_success() {
            return Err(ComputerError::Browser(format!(
                "cannot open tab: DevTools returned HTTP {}",
                resp.status()
            )));
        }
        let target: Value = resp
            .json()
            .await
            .map_err(|e| ComputerError::Browser(format!("invalid /json/new response: {e}")))?;
        let id = target
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ComputerError::Browser("new tab response had no id".into()))?
            .to_string();
        if target_url != "about:blank" {
            let _ = self.wait_ready(&id, Duration::from_secs(12)).await;
        }
        sleep(Duration::from_millis(120)).await;
        // Refresh from the target list to pick up the final title/url.
        let tabs = self.list_tabs().await?;
        if let Some(tab) = tabs.into_iter().find(|t| t.id == id) {
            return Ok(tab);
        }
        Ok(TabInfo {
            id,
            title: target
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            url: target
                .get("url")
                .and_then(|v| v.as_str())
                .unwrap_or(target_url)
                .to_string(),
            is_brain_tab: false,
            authorized: false,
        })
    }

    /// Send one command to the browser itself rather than to a page.
    async fn call_browser(&self, method: &str, params: Value) -> ComputerResult<Value> {
        let version = self.version().await?;
        let ws = version
            .get("webSocketDebuggerUrl")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ComputerError::Browser("Chrome did not report a browser endpoint".into()))?;
        let mut client = CdpClient::connect(ws).await.map_err(ComputerError::Cdp)?;
        let result = client.call(method, params).await;
        client.close().await;
        result.map_err(ComputerError::Cdp)
    }

    /// Open `url` in its own small window. Unlike a background tab, a window
    /// keeps rendering while the agent works somewhere else. Falls back to a
    /// normal tab when the browser cannot create windows.
    pub async fn open_window(&self, url: &str, width: u32, height: u32) -> ComputerResult<TabInfo> {
        self.create_window(url, width, height, Duration::from_secs(12)).await
    }

    /// The same, but return at once while the page is still loading.
    pub async fn open_window_early(&self, url: &str, width: u32, height: u32) -> ComputerResult<TabInfo> {
        self.create_window(url, width, height, Duration::from_millis(200)).await
    }

    async fn create_window(
        &self,
        url: &str,
        width: u32,
        height: u32,
        wait: Duration,
    ) -> ComputerResult<TabInfo> {
        let url = if url.trim().is_empty() { "about:blank" } else { url };
        let created = self
            .call_browser(
                "Target.createTarget",
                json!({ "url": url, "newWindow": true, "width": width, "height": height }),
            )
            .await;
        let id = match created
            .as_ref()
            .ok()
            .and_then(|v| v.get("targetId"))
            .and_then(|v| v.as_str())
        {
            Some(id) => id.to_string(),
            None => return self.open_in_tab(url).await,
        };
        let _ = self.wait_ready(&id, wait).await;
        self.list_tabs()
            .await?
            .into_iter()
            .find(|t| t.id == id)
            .ok_or(ComputerError::TabNotFound(id))
    }

    /// Put a tab in front of the user, for the moments when they have to act.
    pub async fn bring_to_front(&self, tab_id: &str) {
        let _ = self.call_cdp(tab_id, "Page.bringToFront", json!({})).await;
    }

    /// Sign out of a site that the user signed in to by hand: the browser
    /// forgets its cookies, its storage and what the site may keep.
    pub async fn forget_site(&self, origin: &str) {
        let Ok(url) = url::Url::parse(origin) else { return };
        if !matches!(url.scheme(), "http" | "https") {
            return;
        }
        let Ok(version) = self.version().await else { return };
        let Some(ws) = version.get("webSocketDebuggerUrl").and_then(|v| v.as_str()).map(str::to_string) else {
            return;
        };
        let Ok(mut client) = CdpClient::connect(&ws).await else { return };
        for method in [
            "Storage.clearDataForOrigin",
            "Storage.clearCookies",
        ] {
            let params = if method == "Storage.clearDataForOrigin" {
                json!({ "origin": url.origin().ascii_serialization(), "storageTypes": "all" })
            } else {
                json!({ "browserContextId": "default" })
            };
            let _ = client.call(method, params).await;
        }
        client.close().await;
    }

    pub async fn close_tab(&self, tab_id: &str) -> ComputerResult<()> {
        if self.is_brain_tab(tab_id, "") {
            return Err(ComputerError::Policy(
                "refusing to close the brain's own tab".into(),
            ));
        }
        self.close_any_tab(tab_id).await
    }

    /// Close a chat that is no longer wanted.
    pub async fn close_brain_tab(&self, tab_id: &str) -> ComputerResult<()> {
        self.close_any_tab(tab_id).await?;
        locked(&self.brain_tabs).remove(tab_id);
        Ok(())
    }

    async fn close_any_tab(&self, tab_id: &str) -> ComputerResult<()> {
        // Make sure the tab exists first.
        self.ws_url(tab_id).await?;
        let resp = self
            .http
            .get(format!("{}/json/close/{tab_id}", self.base_url))
            .send()
            .await
            .map_err(|e| ComputerError::Browser(format!("cannot close tab: {e}")))?;
        if !resp.status().is_success() {
            return Err(ComputerError::Browser(format!(
                "cannot close tab: DevTools returned HTTP {}",
                resp.status()
            )));
        }
        Ok(())
    }

    async fn wait_ready_client(client: &mut CdpClient, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            match client.evaluate("document.readyState").await {
                Ok(v) if v.as_str() == Some("complete") => {
                    sleep(Duration::from_millis(140)).await;
                    return true;
                }
                _ => {}
            }
            if Instant::now() >= deadline {
                return false;
            }
            sleep(Duration::from_millis(120)).await;
        }
    }

    pub async fn wait_ready(&self, tab_id: &str, timeout: Duration) -> bool {
        match self.connect(tab_id).await {
            Ok(mut client) => {
                let ready = Self::wait_ready_client(&mut client, timeout).await;
                client.close().await;
                ready
            }
            Err(_) => false,
        }
    }

    /// What the page says when it did not arrive: a net error, a refused
    /// certificate, an empty body.
    async fn page_details(client: &mut CdpClient) -> PageDetails {
        let value = client
            .evaluate(
                r#"(() => ({
                    text: String((document.body && document.body.innerText) || '').replace(/\s+/g, ' ').trim().slice(0, 300),
                    ready: document.readyState,
                    blank: !document.body || document.body.children.length === 0
                }))()"#,
            )
            .await
            .unwrap_or(Value::Null);
        PageDetails {
            text: value["text"].as_str().unwrap_or("").to_string(),
            ready: value["ready"].as_str().unwrap_or("").to_string(),
            blank: value["blank"].as_bool().unwrap_or(false),
        }
    }

    async fn page_info(&self, client: &mut CdpClient) -> (String, String) {
        let url = client
            .evaluate("location.href")
            .await
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        let title = client
            .evaluate("document.title")
            .await
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        (url, title)
    }

    async fn capture_screenshot(
        &self,
        client: &mut CdpClient,
        tab_id: &str,
        prefix: &str,
    ) -> ComputerResult<Option<(String, String)>> {
        let result = match client
            .call("Page.captureScreenshot", json!({ "format": "png" }))
            .await
        {
            Ok(value) => value,
            Err(_) => return Ok(None),
        };
        let Some(data) = result.get("data").and_then(|v| v.as_str()) else {
            return Ok(None);
        };
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else {
            return Ok(None);
        };
        let files = self.files();
        let dir = files.screenshots_dir()?;
        let safe_tab: String = tab_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        let path = dir.join(format!(
            "{}-{}-{}.png",
            sanitize_filename(prefix, "shot"),
            if safe_tab.is_empty() { "tab" } else { &safe_tab },
            short_id()
        ));
        let digest = sha256_hex(&bytes);
        let artifact = files.write_bytes(&path, &bytes)?;
        Ok(Some((artifact.path, digest)))
    }

    /// Observe a tab: DOM snapshot + accessibility tree + screenshot.
    pub async fn observe(&self, tab_id: &str, _mode: ObserveMode) -> ComputerResult<Observation> {
        let mut client = self.connect(tab_id).await?;
        let raw_value = client
            .evaluate(SNAPSHOT_JS)
            .await
            .map_err(ComputerError::Cdp)?;
        let raw = parse_raw_snapshot(&raw_value).map_err(ComputerError::Browser)?;
        let ax = match client.call("Accessibility.getFullAXTree", json!({})).await {
            Ok(value) => Some(AxSummary::from_cdp(&value)),
            Err(_) => None,
        };
        let screenshot = match self.capture_screenshot(&mut client, tab_id, "obs").await {
            Ok(shot) => shot,
            Err(_) => None,
        };
        client.close().await;
        let (screenshot_path, screenshot_digest) = match screenshot {
            Some((path, digest)) => (Some(path), Some(digest)),
            None => (None, None),
        };
        Ok(build_observation(
            tab_id,
            &raw,
            ax.as_ref(),
            screenshot_path,
            screenshot_digest,
        ))
    }

    /// Execute a browser action. Non-browser actions return `Unsupported`.
    pub async fn execute(&self, action: &ComputerAction) -> ComputerResult<ActionResult> {
        match action {
            ComputerAction::Navigate { tab_id, url } => self.action_navigate(tab_id, url).await,
            ComputerAction::Click { tab_id, ref_id } => self.action_click(tab_id, ref_id).await,
            ComputerAction::DoubleClick { tab_id, ref_id } => {
                self.action_double_click(tab_id, ref_id).await
            }
            ComputerAction::Hover { tab_id, ref_id } => self.action_hover(tab_id, ref_id).await,
            ComputerAction::TypeText { tab_id, ref_id, text } => {
                self.action_type(tab_id, ref_id, text).await
            }
            ComputerAction::Press { tab_id, key } => self.action_press(tab_id, key).await,
            ComputerAction::Scroll {
                tab_id,
                ref_id,
                delta_y,
            } => self.action_scroll(tab_id, ref_id.as_deref(), *delta_y).await,
            ComputerAction::SelectOption {
                tab_id,
                ref_id,
                value,
            } => self.action_select(tab_id, ref_id, value).await,
            ComputerAction::UploadFile {
                tab_id,
                ref_id,
                path,
            } => self.action_upload(tab_id, ref_id, path).await,
            ComputerAction::Download {
                tab_id,
                ref_id,
                filename,
            } => self.action_download(tab_id, ref_id, filename.as_deref()).await,
            ComputerAction::ExtractText { tab_id, ref_id } => {
                self.action_extract_text(tab_id, ref_id).await
            }
            ComputerAction::Screenshot { tab_id } => self.action_screenshot(tab_id).await,
            ComputerAction::Wait { tab_id, ms } => {
                sleep(Duration::from_millis((*ms).min(30_000))).await;
                if let Some(tab_id) = tab_id {
                    let _ = self.wait_ready(tab_id, Duration::from_secs(8)).await;
                }
                Ok(ActionResult::ok(format!("Waited {ms} ms")))
            }
            other => Err(ComputerError::Unsupported(other.tool_name().to_string())),
        }
    }

    async fn action_navigate(&self, tab_id: &str, url: &str) -> ComputerResult<ActionResult> {
        let mut client = self.connect(tab_id).await?;
        let result = client
            .call("Page.navigate", json!({ "url": url }))
            .await
            .map_err(ComputerError::Cdp)?;
        if let Some(error_text) = result.get("errorText").and_then(|v| v.as_str()) {
            client.close().await;
            return Err(ComputerError::Browser(format!(
                "navigation to {url} failed: {error_text}"
            )));
        }
        let ready = Self::wait_ready_client(&mut client, Duration::from_secs(15)).await;
        let (final_url, title) = self.page_info(&mut client).await;
        let details = Self::page_details(&mut client).await;
        client.close().await;
        let mut out = ActionResult::ok(format!(
            "Opened {}{} — \"{}\"{}{}",
            if final_url.is_empty() { url } else { &final_url },
            if final_url.is_empty() || same_address(url, &final_url) {
                String::new()
            } else {
                format!(" (forwarded from {url})")
            },
            title,
            if ready { "" } else { " (page still loading)" },
            details.summary()
        ));
        out.mutated = true;
        out.navigated = true;
        out.data = json!({
            "requested_url": url,
            "url": final_url,
            "title": title,
            "ready": ready,
            "details": details.summary()
        });
        Ok(out)
    }

    async fn ensure_visible(
        &self,
        client: &mut CdpClient,
        ref_id: &str,
    ) -> ComputerResult<Value> {
        let ref_json = serde_json::to_string(ref_id).unwrap_or_else(|_| "\"\"".to_string());
        let expr = format!(
            "(function(){{ if (typeof window.__tfEnsureVisible !== 'function') return {{ ok:false, error:'page snapshot is missing; observe the tab first' }}; return window.__tfEnsureVisible({ref_json}); }})()"
        );
        let value = client.evaluate(&expr).await.map_err(ComputerError::Cdp)?;
        if value.get("ok").and_then(|v| v.as_bool()) != Some(true) {
            let message = value
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("element not found in the current page snapshot");
            return Err(ComputerError::ElementNotFound(format!(
                "{ref_id}: {message}"
            )));
        }
        if value.get("secret").and_then(|v| v.as_bool()) == Some(true) {
            return Err(ComputerError::Policy(format!(
                "{ref_id} is a secret field and cannot be automated"
            )));
        }
        if value.get("challenge").and_then(|v| v.as_bool()) == Some(true) {
            return Err(ComputerError::Policy(format!(
                "{ref_id} is a CAPTCHA / anti-bot challenge control"
            )));
        }
        Ok(value)
    }

    /// Codex-grade click targeting: find a point inside the element's box
    /// where the element is actually the topmost hit — not covered by an
    /// overlay or sticky bar — trying the center first, then edge midpoints
    /// and corners. Returns (x, y, verified_hit); `None` when the page
    /// could not be asked.
    async fn verified_click_point(
        &self,
        client: &mut CdpClient,
        ref_id: &str,
        ox: f64,
        oy: f64,
        w: f64,
        h: f64,
    ) -> Option<(f64, f64, bool)> {
        let num = |v: f64| serde_json::to_string(&v).unwrap_or_else(|_| "0".to_string());
        let expr = format!(
            r#"(function(){{
                const refs = window.__tfRefs;
                if (!refs || !refs.get({r})) return {{ hit:false }};
                const el = refs.get({r});
                const pts = [[0.5,0.5],[0.25,0.5],[0.75,0.5],[0.5,0.25],[0.5,0.75],[0.25,0.25],[0.75,0.25],[0.25,0.75],[0.75,0.75]];
                for (const [fx, fy] of pts) {{
                    const px = {x0} + {wd} * fx;
                    const py = {y0} + {ht} * fy;
                    const hit = document.elementFromPoint(px, py);
                    if (hit && (hit === el || el.contains(hit) || hit.contains(el))) {{
                        return {{ hit:true, x:px, y:py }};
                    }}
                }}
                return {{ hit:false, x:{cx}, y:{cy} }};
            }})()"#,
            r = serde_json::to_string(ref_id).unwrap_or_else(|_| "\"\"".to_string()),
            x0 = num(ox),
            y0 = num(oy),
            wd = num(w),
            ht = num(h),
            cx = num(ox + w / 2.0),
            cy = num(oy + h / 2.0)
        );
        let value = client.evaluate(&expr).await.ok()?;
        let hit = value.get("hit").and_then(|v| v.as_bool()).unwrap_or(false);
        let x = value
            .get("x")
            .and_then(|v| v.as_f64())
            .unwrap_or(ox + w / 2.0);
        let y = value
            .get("y")
            .and_then(|v| v.as_f64())
            .unwrap_or(oy + h / 2.0);
        Some((x, y, hit))
    }

    async fn action_click(&self, tab_id: &str, ref_id: &str) -> ComputerResult<ActionResult> {
        self.click_impl(tab_id, ref_id, false).await
    }

    async fn action_double_click(
        &self,
        tab_id: &str,
        ref_id: &str,
    ) -> ComputerResult<ActionResult> {
        self.click_impl(tab_id, ref_id, true).await
    }

    /// Hover: move the mouse over the element and dwell, so hover menus
    /// open and hover-only controls appear for the next observation.
    async fn action_hover(&self, tab_id: &str, ref_id: &str) -> ComputerResult<ActionResult> {
        let mut client = self.connect(tab_id).await?;
        let info = match self.ensure_visible(&mut client, ref_id).await {
            Ok(v) => v,
            Err(err) => {
                client.close().await;
                return Err(err);
            }
        };
        let ox = info.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let oy = info.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let width = info.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let height = info.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);
        if width < 1.0 || height < 1.0 {
            client.close().await;
            return Err(ComputerError::ElementNotFound(format!(
                "{ref_id} has no hoverable size"
            )));
        }
        let (x, y, verified) = match self
            .verified_click_point(&mut client, ref_id, ox, oy, width, height)
            .await
        {
            Some((px, py, hit)) => (px, py, Some(hit)),
            None => (ox + width / 2.0, oy + height / 2.0, None),
        };
        let label = info
            .get("label")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let role = info
            .get("role")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        client
            .call(
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseMoved", "x": x, "y": y }),
            )
            .await
            .map_err(ComputerError::Cdp)?;
        // Dwell: hover menus animate in — give them a moment, then let
        // the engine's post-action observation capture what appeared.
        sleep(Duration::from_millis(450)).await;
        client.close().await;
        let cover_note = if verified == Some(false) {
            "; warning: the hover point is covered by another element — hovering may reveal nothing"
        } else {
            ""
        };
        let mut out = ActionResult::ok(format!(
            "Hovering [{ref_id}] {role} \"{label}\" at ({x:.0}, {y:.0}){cover_note}"
        ));
        out.data = json!({
            "ref": ref_id, "label": label, "role": role,
            "point": [x, y], "verified_hit": verified
        });
        Ok(out)
    }

    async fn click_impl(
        &self,
        tab_id: &str,
        ref_id: &str,
        double: bool,
    ) -> ComputerResult<ActionResult> {
        let mut client = self.connect(tab_id).await?;
        let info = match self.ensure_visible(&mut client, ref_id).await {
            Ok(v) => v,
            Err(err) => {
                client.close().await;
                return Err(err);
            }
        };
        let ox = info.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let oy = info.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let width = info.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let height = info.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);
        if width < 1.0 || height < 1.0 {
            client.close().await;
            return Err(ComputerError::ElementNotFound(format!(
                "{ref_id} has no clickable size"
            )));
        }
        let (x, y, verified) = match self
            .verified_click_point(&mut client, ref_id, ox, oy, width, height)
            .await
        {
            Some((px, py, hit)) => (px, py, Some(hit)),
            None => (ox + width / 2.0, oy + height / 2.0, None),
        };
        let label = info
            .get("label")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let role = info
            .get("role")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        client
            .call(
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseMoved", "x": x, "y": y }),
            )
            .await
            .map_err(ComputerError::Cdp)?;
        sleep(Duration::from_millis(25)).await;
        let presses = if double { 2 } else { 1 };
        for press in 1..=presses {
            if press > 1 {
                sleep(Duration::from_millis(70)).await;
            }
            client
                .call(
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mousePressed", "x": x, "y": y,
                        "button": "left", "buttons": 1, "clickCount": press
                    }),
                )
                .await
                .map_err(ComputerError::Cdp)?;
            client
                .call(
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseReleased", "x": x, "y": y,
                        "button": "left", "buttons": 0, "clickCount": press
                    }),
                )
                .await
                .map_err(ComputerError::Cdp)?;
        }
        sleep(Duration::from_millis(120)).await;
        let ready = Self::wait_ready_client(&mut client, Duration::from_secs(8)).await;
        let (url, title) = self.page_info(&mut client).await;
        let details = Self::page_details(&mut client).await;
        client.close().await;
        let cover_note = if verified == Some(false) {
            "; warning: the click point is covered by another element — the click may have missed"
        } else {
            ""
        };
        let verb = if double { "Double-clicked" } else { "Clicked" };
        let mut out = ActionResult::ok(format!(
            "{verb} [{ref_id}] {} \"{}\"; now on {} — \"{}\"{}",
            role,
            label,
            if url.is_empty() { "(unknown address)" } else { &url },
            title,
            format!("{}{}", details.summary(), cover_note)
        ));
        out.mutated = true;
        out.navigated = true;
        out.data = json!({
            "ref": ref_id, "label": label, "role": role,
            "url": url, "title": title, "ready": ready, "details": details.summary(),
            "point": [x, y], "verified_hit": verified, "double": double
        });
        Ok(out)
    }

    /// Type into a field by real key events, so that pages built like
    /// Google's sign-in forms (which ignore text that is set by script) take
    /// it too. Secret fields only when `secret` is set: the caller has checked
    /// that the user agreed to this very sign-in.
    pub async fn type_into(&self, tab_id: &str, ref_id: &str, text: &str, secret: bool) -> ComputerResult<ActionResult> {
        self.type_field(tab_id, ref_id, text, secret, true).await
    }

    async fn action_type(&self, tab_id: &str, ref_id: &str, text: &str) -> ComputerResult<ActionResult> {
        self.type_field(tab_id, ref_id, text, false, false).await
    }

    async fn type_field(
        &self,
        tab_id: &str,
        ref_id: &str,
        text: &str,
        secret: bool,
        hide_text: bool,
    ) -> ComputerResult<ActionResult> {
        let mut client = self.connect(tab_id).await?;
        let ref_json = serde_json::to_string(ref_id).unwrap_or_else(|_| "\"\"".to_string());
        let expr = format!(
            r#"(function(){{
                const ref = {ref_json};
                const refs = window.__tfRefs;
                if (!refs || !refs.get(ref)) return {{ ok:false, error:'element ref not found; observe again before acting' }};
                const el = refs.get(ref);
                const m = (window.__tfMeta && window.__tfMeta.get(ref)) || {{}};
                if (m.secret && !window.__tfAllowSecret) return {{ ok:false, error:'secret field' }};
                if (m.challenge) return {{ ok:false, error:'challenge control' }};
                try {{ el.scrollIntoView({{ block:'center', inline:'center', behavior:'instant' }}); }} catch(e) {{}}
                try {{ el.focus({{ preventScroll:true }}); }} catch(e) {{ try {{ el.focus(); }} catch(e2) {{}} }}
                const tag = el.tagName ? el.tagName.toLowerCase() : '';
                if (tag === 'input' || tag === 'textarea') {{
                    if (el.readOnly) return {{ ok:false, error:'field is read-only' }};
                    try {{ if (typeof el.select === 'function') el.select(); }} catch(e) {{}}
                }} else if (el.isContentEditable) {{
                    const r = document.createRange(); r.selectNodeContents(el);
                    const s = window.getSelection(); s.removeAllRanges(); s.addRange(r);
                }} else {{
                    return {{ ok:false, error:'element is not an editable text field' }};
                }}
                return {{ ok:true, label: m.label || '', tag: tag }};
            }})()"#
        );
        if secret {
            let _ = client.evaluate("window.__tfAllowSecret = true").await;
        }
        let value = client.evaluate(&expr).await.map_err(ComputerError::Cdp)?;
        let _ = client.evaluate("window.__tfAllowSecret = false").await;
        if value.get("ok").and_then(|v| v.as_bool()) != Some(true) {
            let message = value
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("cannot focus the field");
            client.close().await;
            if message.contains("secret") || message.contains("challenge") {
                return Err(ComputerError::Policy(format!("{ref_id}: {message}")));
            }
            return Err(ComputerError::Browser(format!("{ref_id}: {message}")));
        }
        let label = value
            .get("label")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if !text.is_empty() {
            if text.chars().count() <= MAX_TYPED_KEYS {
                for ch in text.chars() {
                    let key = ch.to_string();
                    let mut down = json!({
                        "type": "keyDown", "key": key, "text": key, "unmodifiedText": key,
                        "windowsVirtualKeyCode": 0, "nativeVirtualKeyCode": 0, "modifiers": 0
                    });
                    if ch == '\n' {
                        down = json!({
                            "type": "rawKeyDown", "key": "Enter", "code": "Enter",
                            "windowsVirtualKeyCode": 13, "nativeVirtualKeyCode": 13, "modifiers": 0
                        });
                    }
                    let _ = client.call("Input.dispatchKeyEvent", down).await;
                    let _ = client
                        .call(
                            "Input.dispatchKeyEvent",
                            json!({ "type": "keyUp", "key": key, "windowsVirtualKeyCode": 0, "nativeVirtualKeyCode": 0, "modifiers": 0 }),
                        )
                        .await;
                }
            } else {
                client
                    .call("Input.insertText", json!({ "text": text }))
                    .await
                    .map_err(ComputerError::Cdp)?;
            }
        }
        sleep(Duration::from_millis(90)).await;
        let (url, title) = self.page_info(&mut client).await;
        client.close().await;
        let count = text.chars().count();
        let mut out = if hide_text {
            ActionResult::ok(format!("Filled [{ref_id}] \"{label}\" ({count} characters, not shown)"))
        } else {
            let preview: String = text.chars().take(40).collect();
            ActionResult::ok(format!("Typed {count} character(s) into [{ref_id}] \"{label}\": \"{preview}\""))
        };
        out.mutated = true;
        out.data = json!({
            "ref": ref_id, "label": label, "chars": count,
            "url": url, "title": title, "hidden_text": hide_text
        });
        Ok(out)
    }

    async fn action_press(&self, tab_id: &str, key: &str) -> ComputerResult<ActionResult> {
        let spec = key_spec(key);
        let mut client = self.connect(tab_id).await?;
        let mut down = json!({
            "type": if spec.text.is_some() { "keyDown" } else { "rawKeyDown" },
            "key": spec.key,
            "code": spec.code,
            "windowsVirtualKeyCode": spec.vk,
            "nativeVirtualKeyCode": spec.vk,
            "modifiers": spec.modifiers
        });
        if let Some(text) = spec.text {
            down["text"] = json!(text);
            down["unmodifiedText"] = json!(text);
        }
        client
            .call("Input.dispatchKeyEvent", down)
            .await
            .map_err(ComputerError::Cdp)?;
        client
            .call(
                "Input.dispatchKeyEvent",
                json!({
                    "type": "keyUp",
                    "key": spec.key,
                    "code": spec.code,
                    "windowsVirtualKeyCode": spec.vk,
                    "nativeVirtualKeyCode": spec.vk,
                    "modifiers": spec.modifiers
                }),
            )
            .await
            .map_err(ComputerError::Cdp)?;
        sleep(Duration::from_millis(220)).await;
        let ready = Self::wait_ready_client(&mut client, Duration::from_secs(6)).await;
        let (url, title) = self.page_info(&mut client).await;
        let details = Self::page_details(&mut client).await;
        client.close().await;
        let mut out = ActionResult::ok(format!("Pressed {key}; now on {url} — \"{title}\"{}", details.summary()));
        out.mutated = true;
        out.navigated = true;
        out.data = json!({ "key": key, "url": url, "title": title, "ready": ready, "details": details.summary() });
        Ok(out)
    }

    async fn action_scroll(
        &self,
        tab_id: &str,
        ref_id: Option<&str>,
        delta_y: i32,
    ) -> ComputerResult<ActionResult> {
        let mut client = self.connect(tab_id).await?;
        let delta = delta_y.clamp(-20_000, 20_000);
        if let Some(ref_id) = ref_id {
            let info = self.ensure_visible(&mut client, ref_id).await?;
            let _ = info;
        }
        let before = client
            .evaluate("window.scrollY")
            .await
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        client
            .evaluate(&format!("window.scrollBy(0, {delta})"))
            .await
            .map_err(ComputerError::Cdp)?;
        sleep(Duration::from_millis(160)).await;
        let after = client
            .evaluate("window.scrollY")
            .await
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(before);
        client.close().await;
        let mut out = ActionResult::ok(format!(
            "Scrolled by {delta}px (scrollY {before:.0} → {after:.0})"
        ));
        out.data = json!({ "before": before, "after": after, "delta": delta });
        Ok(out)
    }

    async fn action_select(&self, tab_id: &str, ref_id: &str, value: &str) -> ComputerResult<ActionResult> {
        let mut client = self.connect(tab_id).await?;
        let ref_json = serde_json::to_string(ref_id).unwrap_or_else(|_| "\"\"".to_string());
        let value_json = serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string());
        let expr = format!(
            r#"(function(){{
                const ref = {ref_json};
                const wanted = {value_json};
                const refs = window.__tfRefs;
                if (!refs || !refs.get(ref)) return {{ ok:false, error:'element ref not found; observe again before acting' }};
                const el = refs.get(ref);
                const m = (window.__tfMeta && window.__tfMeta.get(ref)) || {{}};
                if (m.secret) return {{ ok:false, error:'secret field' }};
                if (!el.tagName || el.tagName.toLowerCase() !== 'select') return {{ ok:false, error:'element is not a native <select> control; click it and choose an option instead' }};
                const norm = (s) => String(s || '').replace(/\s+/g, ' ').trim().toLowerCase();
                const options = Array.from(el.options || []);
                let opt = options.find(o => o.value === wanted)
                    || options.find(o => norm(o.value) === norm(wanted))
                    || options.find(o => norm(o.textContent) === norm(wanted))
                    || options.find(o => norm(o.textContent).indexOf(norm(wanted)) >= 0);
                if (!opt) return {{ ok:false, error:'option not found', available: options.slice(0, 20).map(o => String(o.textContent || '').trim()) }};
                try {{ el.focus(); }} catch(e) {{}}
                el.value = opt.value;
                el.dispatchEvent(new Event('input', {{ bubbles:true }}));
                el.dispatchEvent(new Event('change', {{ bubbles:true }}));
                return {{ ok:true, value: opt.value, label: String(opt.textContent || '').trim() }};
            }})()"#
        );
        let result = client.evaluate(&expr).await.map_err(ComputerError::Cdp)?;
        client.close().await;
        if result.get("ok").and_then(|v| v.as_bool()) != Some(true) {
            let message = result
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("selection failed")
                .to_string();
            if let Some(available) = result.get("available") {
                return Err(ComputerError::Browser(format!(
                    "{message}; available options: {available}"
                )));
            }
            return Err(ComputerError::Browser(format!("{ref_id}: {message}")));
        }
        let label = result
            .get("label")
            .and_then(|v| v.as_str())
            .unwrap_or(value)
            .to_string();
        let mut out = ActionResult::ok(format!("Selected \"{label}\" in [{ref_id}]"));
        out.mutated = true;
        out.data = json!({ "ref": ref_id, "value": result.get("value"), "label": label });
        Ok(out)
    }

    async fn action_upload(&self, tab_id: &str, ref_id: &str, path: &str) -> ComputerResult<ActionResult> {
        let resolved = self.files().resolve(path, true)?;
        let real = resolved.path().to_path_buf();
        if !real.is_file() {
            return Err(ComputerError::File(format!(
                "upload file does not exist: {}",
                real.display()
            )));
        }
        let mut client = self.connect(tab_id).await?;
        let ref_json = serde_json::to_string(ref_id).unwrap_or_else(|_| "\"\"".to_string());
        let expr = format!(
            "(function(){{ const el = window.__tfRefs && window.__tfRefs.get({ref_json}); if (!el) return null; return el; }})()"
        );
        let object_id = client
            .evaluate_object_id(&expr)
            .await
            .map_err(ComputerError::Cdp)?;
        let Some(object_id) = object_id else {
            client.close().await;
            return Err(ComputerError::ElementNotFound(format!(
                "{ref_id} is not present; observe the tab again"
            )));
        };
        let real_string = real.to_string_lossy().to_string();
        let call = client
            .call(
                "DOM.setFileInputFiles",
                json!({ "files": [real_string], "objectId": object_id }),
            )
            .await;
        client.close().await;
        call.map_err(ComputerError::Cdp)?;
        sleep(Duration::from_millis(200)).await;
        let mut out = ActionResult::ok(format!(
            "Uploaded {} to [{ref_id}]",
            real.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| real_string.clone())
        ));
        out.mutated = true;
        out.data = json!({ "ref": ref_id, "path": real_string });
        Ok(out)
    }

    async fn action_download(
        &self,
        tab_id: &str,
        ref_id: &str,
        filename: Option<&str>,
    ) -> ComputerResult<ActionResult> {
        let downloads = self.files().downloads_dir()?;
        let mut client = self.connect(tab_id).await?;
        let download_dir = downloads.to_string_lossy().to_string();
        let set = client
            .call(
                "Browser.setDownloadBehavior",
                json!({
                    "behavior": "allow",
                    "downloadPath": download_dir,
                    "eventsEnabled": true
                }),
            )
            .await;
        if set.is_err() {
            let _ = client
                .call(
                    "Page.setDownloadBehavior",
                    json!({ "behavior": "allow", "downloadPath": download_dir }),
                )
                .await;
        }
        let before: HashSet<PathBuf> = std::fs::read_dir(&downloads)
            .map(|rd| rd.filter_map(|e| e.ok().map(|e| e.path())).collect())
            .unwrap_or_default();
        let info = self.ensure_visible(&mut client, ref_id).await?;
        let ox = info.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let oy = info.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let width = info.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let height = info.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let (x, y, _) = match self
            .verified_click_point(&mut client, ref_id, ox, oy, width, height)
            .await
        {
            Some((px, py, hit)) => (px, py, hit),
            None => (ox + width / 2.0, oy + height / 2.0, true),
        };
        let _ = client
            .call(
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseMoved", "x": x, "y": y }),
            )
            .await;
        let _ = client
            .call(
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mousePressed", "x": x, "y": y,
                    "button": "left", "buttons": 1, "clickCount": 1
                }),
            )
            .await;
        let _ = client
            .call(
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mouseReleased", "x": x, "y": y,
                    "button": "left", "buttons": 0, "clickCount": 1
                }),
            )
            .await;

        // Poll for a completed download.
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut found: Option<PathBuf> = None;
        let mut last_size = 0u64;
        let mut stable_ticks = 0;
        while Instant::now() < deadline {
            sleep(Duration::from_millis(250)).await;
            let Ok(rd) = std::fs::read_dir(&downloads) else {
                continue;
            };
            let new_files: Vec<PathBuf> = rd
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| !before.contains(p))
                .filter(|p| {
                    !p.file_name()
                        .map(|n| n.to_string_lossy().ends_with(".crdownload"))
                        .unwrap_or(false)
                })
                .collect();
            if let Some(path) = new_files.into_iter().next() {
                let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                if size > 0 && size == last_size {
                    stable_ticks += 1;
                } else {
                    stable_ticks = 0;
                }
                last_size = size;
                if stable_ticks >= 2 {
                    found = Some(path);
                    break;
                }
            }
        }
        client.close().await;

        let Some(downloaded) = found else {
            return Err(ComputerError::Browser(format!(
                "download did not produce a file within 20s for [{ref_id}]"
            )));
        };
        let target = if let Some(name) = filename.map(str::trim).filter(|n| !n.is_empty()) {
            let mut safe = sanitize_filename(name, "download.bin");
            let downloaded_ext = downloaded
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| format!(".{e}"))
                .unwrap_or_default();
            if !safe.contains('.') && !downloaded_ext.is_empty() {
                safe.push_str(&downloaded_ext);
            }
            downloads.join(safe)
        } else {
            downloaded.clone()
        };
        let target = if target != downloaded && target.exists() {
            let stem = target
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "download".into());
            let ext = target
                .extension()
                .map(|e| format!(".{}", e.to_string_lossy()))
                .unwrap_or_default();
            downloads.join(format!("{stem}-{}{ext}", short_id()))
        } else {
            target
        };
        if target != downloaded {
            std::fs::rename(&downloaded, &target).map_err(|e| {
                ComputerError::File(format!("cannot rename downloaded file: {e}"))
            })?;
        }
        let bytes = std::fs::read(&target).map_err(|e| ComputerError::File(format!("read failed: {e}")))?;
        let artifact = make_artifact(&target, &bytes);
        let mut out = ActionResult::ok(format!(
            "Downloaded {} ({})",
            artifact.name,
            crate::files::human_bytes(artifact.bytes)
        ));
        out.mutated = true;
        out.download_path = Some(artifact.path.clone());
        out.artifact = Some(artifact.clone());
        out.data = json!({ "ref": ref_id, "path": artifact.path, "bytes": artifact.bytes });
        Ok(out)
    }

    async fn action_extract_text(&self, tab_id: &str, ref_id: &str) -> ComputerResult<ActionResult> {
        let mut client = self.connect(tab_id).await?;
        let ref_json = serde_json::to_string(ref_id).unwrap_or_else(|_| "\"\"".to_string());
        let expr = format!(
            r#"(function(){{
                const ref = {ref_json};
                const refs = window.__tfRefs;
                if (!refs || !refs.get(ref)) return {{ ok:false, error:'element ref not found; observe again before acting' }};
                const el = refs.get(ref);
                const m = (window.__tfMeta && window.__tfMeta.get(ref)) || {{}};
                if (m.secret) return {{ ok:false, error:'secret field cannot be read' }};
                const tag = el.tagName ? el.tagName.toLowerCase() : '';
                let text = '';
                if (tag === 'input' || tag === 'textarea' || tag === 'select') text = el.value || '';
                else text = el.innerText || el.textContent || '';
                text = String(text).replace(/\u00a0/g, ' ').trim();
                return {{ ok:true, text: text.slice(0, 20000), label: m.label || '', length: text.length }};
            }})()"#
        );
        let result = client.evaluate(&expr).await.map_err(ComputerError::Cdp)?;
        client.close().await;
        if result.get("ok").and_then(|v| v.as_bool()) != Some(true) {
            return Err(ComputerError::ElementNotFound(format!(
                "{ref_id}: {}",
                result
                    .get("error")
                    .and_then(|v| v.as_str())
                    .unwrap_or("cannot extract text")
            )));
        }
        let text = result
            .get("text")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let length = result.get("length").and_then(|v| v.as_u64()).unwrap_or(0);
        let preview: String = text.chars().take(240).collect();
        let mut out = ActionResult::ok(format!("Extracted {length} characters from [{ref_id}]: {preview}"));
        out.data = json!({
            "ref": ref_id,
            "text": text,
            "length": length,
            "label": result.get("label").cloned().unwrap_or(Value::Null)
        });
        Ok(out)
    }

    async fn action_screenshot(&self, tab_id: &str) -> ComputerResult<ActionResult> {
        let mut client = self.connect(tab_id).await?;
        let shot = self.capture_screenshot(&mut client, tab_id, "shot").await;
        client.close().await;
        let Some((path, _digest)) = shot? else {
            return Err(ComputerError::Browser("screenshot capture failed".into()));
        };
        let bytes = std::fs::read(&path).map_err(|e| ComputerError::File(format!("read failed: {e}")))?;
        let artifact = make_artifact(Path::new(&path), &bytes);
        let mut out = ActionResult::ok(format!("Captured screenshot {}", artifact.path));
        out.artifact = Some(artifact.clone());
        out.data = json!({ "path": artifact.path, "bytes": artifact.bytes });
        Ok(out)
    }

    pub async fn shutdown(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let child = self.child.lock().ok().and_then(|mut g| g.take());
        if let Some(mut child) = child {
            // Ask first: Chrome writes cookies to disk only now and then, and a
            // killed Chrome forgets a sign-in from a minute ago.
            let asked = tokio::time::timeout(
                Duration::from_secs(3),
                self.call_browser("Browser.close", json!({})),
            )
            .await;
            if asked.is_ok()
                && tokio::time::timeout(Duration::from_secs(6), child.wait())
                    .await
                    .is_ok()
            {
                locked(&self.display).take();
                return;
            }
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
        }
        locked(&self.display).take();
    }
}

impl Drop for BrowserAdapter {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.child.lock() {
            if let Some(child) = guard.as_mut() {
                let _ = child.start_kill();
            }
        }
    }
}

/// Longer text goes in by pasting, which is quicker and just as real.
const MAX_TYPED_KEYS: usize = 120;

/// What a page says when something went wrong, for the agent and the user.
#[derive(Debug, Clone, Default)]
struct PageDetails {
    text: String,
    ready: String,
    blank: bool,
}

impl PageDetails {
    fn summary(&self) -> String {
        let lower = self.text.to_lowercase();
        const PROBLEMS: &[&str] = &[
            "err_", "this site can't be reached", "this site can’t be reached", "refused to connect",
            "took too long", "not private", "certificate", "no internet", "dns", "502", "503", "504",
            "404", "403", "not found", "forbidden", "bad gateway", "service unavailable",
            "غير متاح", "لا يمكن الوصول",
        ];
        if PROBLEMS.iter().any(|p| lower.contains(p)) {
            return format!("; the page says: \"{}\"", self.text.chars().take(220).collect::<String>());
        }
        if self.blank && self.ready == "complete" {
            return "; the page is empty".to_string();
        }
        if self.ready == "loading" {
            return "; the page is still loading".to_string();
        }
        String::new()
    }
}

fn same_address(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

// ---------------------------------------------------------------------------
// Key mapping
// ---------------------------------------------------------------------------

struct KeySpec {
    key: String,
    code: String,
    vk: i64,
    text: Option<String>,
    modifiers: u8,
}

fn key_spec(input: &str) -> KeySpec {
    let parts: Vec<&str> = input
        .split('+')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    let mut modifiers = 0u8;
    let key_part = if parts.is_empty() {
        "Enter"
    } else if parts.len() == 1 {
        parts[0]
    } else {
        for modifier in &parts[..parts.len() - 1] {
            match modifier.to_lowercase().as_str() {
                "ctrl" | "control" => modifiers |= 2,
                "alt" | "option" => modifiers |= 1,
                "meta" | "cmd" | "command" | "win" | "super" => modifiers |= 4,
                "shift" => modifiers |= 8,
                _ => {}
            }
        }
        parts[parts.len() - 1]
    };
    let lower = key_part.to_lowercase();
    let special = |key: &str, code: &str, vk: i64, text: Option<&str>| KeySpec {
        key: key.to_string(),
        code: code.to_string(),
        vk,
        text: text.map(str::to_string),
        modifiers,
    };
    match lower.as_str() {
        "enter" | "return" => special("Enter", "Enter", 13, Some("\r")),
        "tab" => special("Tab", "Tab", 9, None),
        "escape" | "esc" => special("Escape", "Escape", 27, None),
        "backspace" => special("Backspace", "Backspace", 8, None),
        "delete" | "del" => special("Delete", "Delete", 46, None),
        "arrowup" | "up" => special("ArrowUp", "ArrowUp", 38, None),
        "arrowdown" | "down" => special("ArrowDown", "ArrowDown", 40, None),
        "arrowleft" | "left" => special("ArrowLeft", "ArrowLeft", 37, None),
        "arrowright" | "right" => special("ArrowRight", "ArrowRight", 39, None),
        "home" => special("Home", "Home", 36, None),
        "end" => special("End", "End", 35, None),
        "pageup" => special("PageUp", "PageUp", 33, None),
        "pagedown" => special("PageDown", "PageDown", 34, None),
        "space" | "spacebar" => special(" ", "Space", 32, Some(" ")),
        other if other.starts_with('f') && other.len() <= 3 => {
            if let Ok(n) = other[1..].parse::<i64>() {
                if (1..=12).contains(&n) {
                    let upper = other.to_uppercase();
                    return special(&upper, &upper, 111 + n, None);
                }
            }
            single_char_key(key_part, modifiers)
        }
        _ => single_char_key(key_part, modifiers),
    }
}

fn single_char_key(key_part: &str, modifiers: u8) -> KeySpec {
    let mut chars = key_part.chars();
    let ch = chars.next().unwrap_or('\r');
    let produced = if modifiers & 8 != 0 {
        ch.to_ascii_uppercase()
    } else {
        ch
    };
    let key = produced.to_string();
    let code = if produced.is_ascii_alphabetic() {
        format!("Key{}", produced.to_ascii_uppercase())
    } else if produced.is_ascii_digit() {
        format!("Digit{produced}")
    } else {
        match produced {
            ' ' => "Space".to_string(),
            '-' => "Minus".to_string(),
            '=' => "Equal".to_string(),
            '/' => "Slash".to_string(),
            '.' => "Period".to_string(),
            ',' => "Comma".to_string(),
            _ => "Unidentified".to_string(),
        }
    };
    let vk = if produced.is_ascii() {
        (produced.to_ascii_uppercase() as i64).max(0)
    } else {
        0
    };
    KeySpec {
        key,
        code,
        vk,
        text: Some(produced.to_string()),
        modifiers,
    }
}

// ---------------------------------------------------------------------------
// Chrome discovery / launch helpers
// ---------------------------------------------------------------------------

fn pick_free_port() -> ComputerResult<u16> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .map_err(|e| ComputerError::Browser(format!("cannot reserve a debug port: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| ComputerError::Browser(format!("cannot read reserved port: {e}")))?
        .port();
    drop(listener);
    Ok(port)
}

pub fn resolve_chrome(cfg: &BrowserConfig) -> ComputerResult<String> {
    if let Some(path) = &cfg.chrome_path {
        if Path::new(path).exists() {
            return Ok(path.clone());
        }
        return Err(ComputerError::Browser(format!(
            "configured Chrome path does not exist: {path}"
        )));
    }
    for env_key in ["TEACHFLOW_CHROME", "CHROME_PATH"] {
        if let Ok(path) = std::env::var(env_key) {
            if !path.trim().is_empty() && Path::new(path.trim()).exists() {
                return Ok(path.trim().to_string());
            }
        }
    }
    let candidates = [
        "/usr/bin/google-chrome",
        "/usr/bin/google-chrome-stable",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
        "/snap/bin/chromium",
        "/usr/bin/microsoft-edge",
        "/usr/bin/brave-browser",
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    ];
    for candidate in candidates {
        if Path::new(candidate).exists() {
            return Ok(candidate.to_string());
        }
    }
    let names = [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "brave-browser",
    ];
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in names {
                let path = dir.join(name);
                if path.exists() {
                    return Ok(path.to_string_lossy().to_string());
                }
            }
        }
    }
    Err(ComputerError::Browser(
        "Chrome/Chromium was not found. Install Chrome or set TEACHFLOW_CHROME=/path/to/chrome."
            .into(),
    ))
}

/// Capture a simple screenshot of a tab without building a full observation.
pub async fn quick_screenshot(browser: &BrowserAdapter, tab_id: &str) -> ComputerResult<String> {
    let mut client = browser.connect(tab_id).await?;
    let shot = browser.capture_screenshot(&mut client, tab_id, "view").await;
    client.close().await;
    match shot? {
        Some((path, _)) => Ok(path),
        None => Err(ComputerError::Browser("screenshot capture failed".into())),
    }
}

/// Best-effort health check used by `teachflow doctor`.
pub async fn browser_health(cfg: &BrowserConfig) -> Result<Value, String> {
    let chrome = resolve_chrome(cfg).map_err(|e| e.to_string())?;
    let output = Command::new(&chrome)
        .arg("--version")
        .output()
        .await
        .map_err(|e| format!("cannot run {chrome}: {e}"))?;
    let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok(json!({ "chrome_path": chrome, "version": version }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_specs_cover_common_keys_and_modifiers() {
        let enter = key_spec("Enter");
        assert_eq!(enter.key, "Enter");
        assert_eq!(enter.vk, 13);
        assert!(enter.text.is_some());
        let ctrl_a = key_spec("Control+A");
        assert_eq!(ctrl_a.modifiers, 2);
        assert_eq!(ctrl_a.key, "A");
        assert_eq!(ctrl_a.code, "KeyA");
        let arrow = key_spec("ArrowDown");
        assert_eq!(arrow.vk, 40);
        assert!(arrow.text.is_none());
        let shift_tab = key_spec("Shift+Tab");
        assert_eq!(shift_tab.modifiers, 8);
        assert_eq!(shift_tab.key, "Tab");
    }

    #[test]
    fn chrome_is_available_on_this_machine() {
        let cfg = BrowserConfig {
            chrome_path: None,
            remote_debugging_port: None,
            headless: true,
            window_width: 1280,
            window_height: 900,
            profile_dir: std::env::temp_dir().join("tf-profile"),
            downloads_dir: std::env::temp_dir().join("tf-downloads"),
            brain_url_markers: vec![],
            hidden: false,
        };
        // Do not fail the whole suite on machines without Chrome.
        if let Ok(path) = resolve_chrome(&cfg) {
            assert!(Path::new(&path).exists());
        }
    }
}

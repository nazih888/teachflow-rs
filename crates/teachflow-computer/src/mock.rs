//! Deterministic in-memory computer for tests, offline demos and dry runs.
//!
//! File and terminal actions are real (scoped to a temporary workspace);
//! browser actions are simulated through queued observations/results with a
//! sensible generic fallback so a scripted brain can drive a full engine run
//! without Chrome.

use crate::files::{list_files_result, make_artifact, FileAdapter};
use crate::perception::compute_content_hash;
use crate::terminal::TerminalManager;
use async_trait::async_trait;
use chrono::Utc;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use teachflow_core::computer::{capability, AgentComputer, ComputerError, ComputerResult};
use teachflow_core::permissions::discover_capabilities;
use teachflow_core::types::*;

pub struct MockComputer {
    workspace: PathBuf,
    files: FileAdapter,
    terminal: TerminalManager,
    tabs: Mutex<Vec<TabInfo>>,
    current: Mutex<HashMap<String, Observation>>,
    queued_observations: Mutex<VecDeque<Observation>>,
    queued_results: Mutex<VecDeque<Result<ActionResult, ComputerError>>>,
    tab_counter: AtomicU32,
}

impl MockComputer {
    pub fn new(workspace: impl Into<PathBuf>) -> ComputerResult<Self> {
        let files = FileAdapter::new(workspace.into())?;
        let workspace = files.workspace().to_path_buf();
        let terminal = TerminalManager::new(workspace.clone());
        Ok(Self {
            workspace,
            files,
            terminal,
            tabs: Mutex::new(Vec::new()),
            current: Mutex::new(HashMap::new()),
            queued_observations: Mutex::new(VecDeque::new()),
            queued_results: Mutex::new(VecDeque::new()),
            tab_counter: AtomicU32::new(1),
        })
    }

    pub fn files(&self) -> &FileAdapter {
        &self.files
    }

    pub fn push_observation(&self, obs: Observation) {
        if let Ok(mut queue) = self.queued_observations.lock() {
            queue.push_back(obs);
        }
    }

    pub fn set_observation(&self, obs: Observation) {
        let tab = TabInfo {
            id: obs.tab_id.clone(),
            title: obs.title.clone(),
            url: obs.url.clone(),
            is_brain_tab: false,
            authorized: true,
        };
        if let Ok(mut tabs) = self.tabs.lock() {
            if let Some(existing) = tabs.iter_mut().find(|t| t.id == tab.id) {
                existing.title = tab.title.clone();
                existing.url = tab.url.clone();
            } else {
                tabs.push(tab);
            }
        }
        if let Ok(mut current) = self.current.lock() {
            current.insert(obs.tab_id.clone(), obs);
        }
    }

    pub fn add_tab(&self, tab_id: &str, url: &str, title: &str) {
        if let Ok(mut tabs) = self.tabs.lock() {
            if !tabs.iter().any(|t| t.id == tab_id) {
                tabs.push(TabInfo {
                    id: tab_id.to_string(),
                    title: title.to_string(),
                    url: url.to_string(),
                    is_brain_tab: false,
                    authorized: false,
                });
            }
        }
        if let Ok(mut current) = self.current.lock() {
            current.remove(tab_id);
        }
    }

    pub fn push_result(&self, result: Result<ActionResult, ComputerError>) {
        if let Ok(mut queue) = self.queued_results.lock() {
            queue.push_back(result);
        }
    }

    pub fn push_ok(&self, result: ActionResult) {
        self.push_result(Ok(result));
    }

    pub fn push_error(&self, error: ComputerError) {
        self.push_result(Err(error));
    }

    pub fn queued_observations(&self) -> usize {
        self.queued_observations.lock().map(|q| q.len()).unwrap_or(0)
    }

    fn mutate(&self, tab_id: &str, action: &ComputerAction, summary: impl Into<String>) -> ActionResult {
        if let Ok(mut current) = self.current.lock() {
            if let Some(obs) = current.get_mut(tab_id) {
                match action {
                    ComputerAction::TypeText { ref_id, text, .. } => {
                        if let Some(el) = obs.elements.iter_mut().find(|e| e.id == *ref_id) {
                            if !el.secret {
                                el.value = Some(text.clone());
                            }
                        }
                    }
                    ComputerAction::SelectOption { ref_id, value, .. } => {
                        if let Some(el) = obs.elements.iter_mut().find(|e| e.id == *ref_id) {
                            el.value = Some(value.clone());
                        }
                    }
                    ComputerAction::Navigate { url, .. } => {
                        obs.url = url.clone();
                        if obs.title.is_empty() || obs.title == "Mock Page" {
                            obs.title = format!("Mock: {url}");
                        }
                    }
                    _ => {}
                }
                let material = format!("{}|{}|{}", obs.content_hash, action.signature(), obs.url);
                let digest = format!("{:x}", Sha256::digest(material.as_bytes()));
                obs.content_hash = digest.chars().take(20).collect();
                obs.captured_at = Utc::now();
            }
        }
        let mut result = ActionResult::ok(summary);
        result.mutated = true;
        result.navigated = matches!(action, ComputerAction::Navigate { .. });
        result
    }

    fn default_observation(&self, tab_id: &str) -> Observation {
        let (url, title) = self
            .tabs
            .lock()
            .ok()
            .and_then(|tabs| tabs.iter().find(|t| t.id == tab_id).cloned())
            .map(|t| (t.url, t.title))
            .unwrap_or_else(|| ("https://mock.local/".to_string(), "Mock Page".to_string()));
        let elements = vec![
            mock_element("e1", "textbox", "Search", Some("Search"), Bounds { x: 100.0, y: 80.0, width: 400.0, height: 40.0 }),
            mock_element("e2", "button", "Search", None, Bounds { x: 510.0, y: 80.0, width: 90.0, height: 40.0 }),
        ];
        simple_observation(tab_id, &url, &title, elements)
    }
}

fn mock_element(id: &str, role: &str, label: &str, placeholder: Option<&str>, bounds: Bounds) -> UIElement {
    UIElement {
        id: id.to_string(),
        role: role.to_string(),
        label: label.to_string(),
        text: label.to_string(),
        value: None,
        placeholder: placeholder.map(str::to_string),
        href: None,
        src: None,
        tag: if role == "button" { "button".into() } else { "input".into() },
        input_type: if role == "textbox" { Some("text".into()) } else { None },
        bounds,
        visible: true,
        enabled: true,
        checked: None,
        selected: None,
        expanded: None,
        readonly: false,
        secret: false,
        identifier: None,
        region: Some("main-content".into()),
        context: None,
        sources: vec!["mock".into()],
        confidence: 0.9,
        spatial: SpatialRelations::default(),
    }
}

/// Build a mock observation with a stable content hash.
pub fn simple_observation(tab_id: &str, url: &str, title: &str, elements: Vec<UIElement>) -> Observation {
    let text_excerpt = format!("{title} at {url}");
    let content_hash = compute_content_hash(url, title, &text_excerpt, &elements);
    Observation {
        id: format!("obs-{}", short_id()),
        tab_id: tab_id.to_string(),
        url: url.to_string(),
        title: title.to_string(),
        captured_at: Utc::now(),
        viewport: Viewport { width: 1280.0, height: 800.0 },
        scroll: ScrollOffset::default(),
        elements,
        regions: vec![],
        page_type: InterfaceType::Unknown,
        state: PageState::default(),
        text_excerpt: text_excerpt.clone(),
        document_text_length: text_excerpt.len(),
        screenshot_path: None,
        screenshot_digest: None,
        content_hash,
        source_channels: vec!["mock".into()],
        accessibility_summary: vec![],
        auth_form: None,
    }
}

#[async_trait]
impl AgentComputer for MockComputer {
    fn capabilities(&self) -> Vec<Capability> {
        let mut caps = discover_capabilities(&PermissionState::default(), None);
        caps.push(capability(
            "mock.browser",
            "Mock browser",
            "Deterministic in-memory browser simulation for tests and offline demos.",
            "browser",
            RiskLevel::Routine,
        ));
        caps
    }

    fn workspace_root(&self) -> PathBuf {
        self.workspace.clone()
    }

    async fn list_tabs(&self) -> ComputerResult<Vec<TabInfo>> {
        Ok(self.tabs.lock().map(|t| t.clone()).unwrap_or_default())
    }

    async fn open_tab(&self, url: &str, name: Option<&str>) -> ComputerResult<TabInfo> {
        let n = self.tab_counter.fetch_add(1, Ordering::SeqCst);
        let id = format!("mock-tab-{n}");
        let title = name
            .map(str::to_string)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                url::Url::parse(url)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_string))
                    .unwrap_or_else(|| "New Tab".to_string())
            });
        let tab = TabInfo {
            id: id.clone(),
            title: title.clone(),
            url: url.to_string(),
            is_brain_tab: false,
            authorized: false,
        };
        self.add_tab(&id, url, &title);
        Ok(tab)
    }

    async fn close_tab(&self, tab_id: &str) -> ComputerResult<()> {
        let mut tabs = self.tabs.lock().map_err(|_| ComputerError::other("mock lock poisoned"))?;
        let before = tabs.len();
        tabs.retain(|t| t.id != tab_id);
        if tabs.len() == before {
            return Err(ComputerError::TabNotFound(tab_id.to_string()));
        }
        if let Ok(mut current) = self.current.lock() {
            current.remove(tab_id);
        }
        Ok(())
    }

    async fn observe(&self, tab_id: Option<&str>, _mode: ObserveMode) -> ComputerResult<Observation> {
        let target_id = match tab_id {
            Some(id) => id.to_string(),
            None => self
                .tabs
                .lock()
                .ok()
                .and_then(|t| t.first().map(|tab| tab.id.clone()))
                .ok_or_else(|| ComputerError::TabNotFound("no tabs are open".into()))?,
        };
        let queued = self
            .queued_observations
            .lock()
            .ok()
            .and_then(|mut q| q.pop_front());
        if let Some(mut obs) = queued {
            obs.tab_id = target_id.clone();
            obs.captured_at = Utc::now();
            if let Ok(mut current) = self.current.lock() {
                current.insert(target_id.clone(), obs.clone());
            }
            if let Ok(mut tabs) = self.tabs.lock() {
                if let Some(tab) = tabs.iter_mut().find(|t| t.id == target_id) {
                    tab.url = obs.url.clone();
                    tab.title = obs.title.clone();
                }
            }
            return Ok(obs);
        }
        if let Ok(current) = self.current.lock() {
            if let Some(obs) = current.get(&target_id) {
                let mut obs = obs.clone();
                obs.captured_at = Utc::now();
                return Ok(obs);
            }
        }
        let exists = self
            .tabs
            .lock()
            .map(|tabs| tabs.iter().any(|t| t.id == target_id))
            .unwrap_or(false);
        if !exists {
            return Err(ComputerError::TabNotFound(target_id));
        }
        let obs = self.default_observation(&target_id);
        if let Ok(mut current) = self.current.lock() {
            current.insert(target_id, obs.clone());
        }
        Ok(obs)
    }

    async fn execute(&self, action: &ComputerAction) -> ComputerResult<ActionResult> {
        if let Some(queued) = self
            .queued_results
            .lock()
            .ok()
            .and_then(|mut q| q.pop_front())
        {
            return queued;
        }
        match action {
            ComputerAction::ListTabs => {
                let tabs = self.list_tabs().await?;
                let mut result = ActionResult::ok(format!("{} tab(s)", tabs.len()));
                result.data = json!({ "tabs": tabs });
                Ok(result)
            }
            ComputerAction::OpenTab { url, name } => {
                let tab = self.open_tab(url, name.as_deref()).await?;
                let mut result = ActionResult::ok(format!("Opened tab {} at {url}", tab.id));
                result.mutated = true;
                result.data = json!({ "tab": tab });
                Ok(result)
            }
            ComputerAction::CloseTab { tab_id } => {
                self.close_tab(tab_id).await?;
                let mut result = ActionResult::ok(format!("Closed tab {tab_id}"));
                result.mutated = true;
                Ok(result)
            }
            ComputerAction::Observe { tab_id, .. } => {
                let obs = self.observe(tab_id.as_deref(), ObserveMode::Compact).await?;
                let mut result = ActionResult::ok(format!(
                    "Observed {} — \"{}\" ({} elements)",
                    obs.url,
                    obs.title,
                    obs.elements.len()
                ));
                result.data = json!({ "observation_id": obs.id, "content_hash": obs.content_hash });
                Ok(result)
            }
            ComputerAction::Navigate { tab_id, url } => {
                let mut result = self.mutate(tab_id, action, format!("Navigated to {url}"));
                result.navigated = true;
                Ok(result)
            }
            ComputerAction::Click { tab_id, ref_id } => {
                Ok(self.mutate(tab_id, action, format!("Clicked [{ref_id}]")))
            }
            ComputerAction::DoubleClick { tab_id, ref_id } => Ok(self.mutate(
                tab_id,
                action,
                format!("Double-clicked [{ref_id}]"),
            )),
            ComputerAction::Hover { ref_id, .. } => {
                Ok(ActionResult::ok(format!("Hovering over [{ref_id}]")))
            }
            ComputerAction::TypeText { tab_id, ref_id, text } => Ok(self.mutate(
                tab_id,
                action,
                format!("Typed {} character(s) into [{ref_id}]", text.chars().count()),
            )),
            ComputerAction::Press { tab_id, key } => {
                Ok(self.mutate(tab_id, action, format!("Pressed {key}")))
            }
            ComputerAction::SelectOption { tab_id, ref_id, value } => Ok(self.mutate(
                tab_id,
                action,
                format!("Selected \"{value}\" in [{ref_id}]"),
            )),
            ComputerAction::Scroll { tab_id, delta_y, .. } => {
                let mut y = 0.0;
                if let Ok(mut current) = self.current.lock() {
                    if let Some(obs) = current.get_mut(tab_id) {
                        obs.scroll.y = (obs.scroll.y + *delta_y as f64).max(0.0);
                        y = obs.scroll.y;
                    }
                }
                let mut result = ActionResult::ok(format!("Scrolled by {delta_y}px (scrollY {y:.0})"));
                result.data = json!({ "scroll_y": y });
                Ok(result)
            }
            ComputerAction::UploadFile { tab_id, ref_id, path } => Ok(self.mutate(
                tab_id,
                action,
                format!("Uploaded {path} to [{ref_id}]"),
            )),
            ComputerAction::Download { tab_id, ref_id, .. } => {
                let mut result = self.mutate(tab_id, action, format!("Downloaded from [{ref_id}]"));
                result.data = json!({ "download": true, "ref": ref_id, "mock": true });
                Ok(result)
            }
            ComputerAction::ExtractText { tab_id, ref_id } => {
                let current = self.current.lock().ok().and_then(|c| c.get(tab_id).cloned());
                let Some(obs) = current else {
                    return Err(ComputerError::TabNotFound(tab_id.clone()));
                };
                if let Some(el) = obs.element(ref_id) {
                    if el.secret {
                        return Err(ComputerError::Policy("secret field cannot be read".into()));
                    }
                    let text = el
                        .value
                        .clone()
                        .filter(|v| !v.is_empty())
                        .unwrap_or_else(|| el.text.clone());
                    let mut result = ActionResult::ok(format!(
                        "Extracted {} characters from [{ref_id}]",
                        text.chars().count()
                    ));
                    result.data = json!({ "ref": ref_id, "text": text, "length": text.chars().count(), "label": el.label });
                    return Ok(result);
                }
                Err(ComputerError::ElementNotFound(ref_id.clone()))
            }
            ComputerAction::Screenshot { tab_id } => {
                let mut result = ActionResult::ok(format!("Captured screenshot of {tab_id}"));
                result.data = json!({ "mock": true });
                Ok(result)
            }
            ComputerAction::Wait { ms, .. } => {
                tokio::time::sleep(std::time::Duration::from_millis((*ms).min(2_000))).await;
                Ok(ActionResult::ok(format!("Waited {ms} ms")))
            }
            ComputerAction::ReadFile { path } => {
                let (content, real) = self.files.read_file(path, false)?;
                let mut result = ActionResult::ok(format!(
                    "Read {} ({} bytes)",
                    self.files.relative_display(&real),
                    content.len()
                ));
                result.data = json!({
                    "path": self.files.relative_display(&real),
                    "content": content,
                    "bytes": content.len()
                });
                Ok(result)
            }
            ComputerAction::WriteFile { path, content } => {
                self.files.write_step(path, content, false)
            }
            ComputerAction::EditFile { path, old_text, new_text } => {
                self.files.edit_step(path, old_text, new_text, false)
            }
            ComputerAction::SearchFiles { query, path } => {
                self.files.search(query, path.as_deref(), false)
            }
            ComputerAction::ListFiles => {
                let entries = self.files.list_files()?;
                Ok(list_files_result(&entries))
            }
            ComputerAction::ListDir { path } => self.files.list_dir(path.as_deref().unwrap_or("."), false),
            ComputerAction::CopyFile { from, to } => self.files.copy_path(from, to, false),
            ComputerAction::MoveFile { from, to } => self.files.move_path(from, to, false),
            ComputerAction::DeletePath { path } => self.files.delete_path(path, false),
            ComputerAction::ObserveScreen
            | ComputerAction::ClickAt { .. }
            | ComputerAction::TypeOnScreen { .. }
            | ComputerAction::PressOnScreen { .. }
            | ComputerAction::LaunchApp { .. } => Err(ComputerError::Unsupported(format!(
                "this computer has no screen and no programs ({})",
                action.tool_name()
            ))),
            ComputerAction::SignIn { .. } | ComputerAction::SignUp { .. } => Err(ComputerError::Unsupported(
                "signing in is done by Teachflow itself".into(),
            )),
            ComputerAction::TerminalExec {
                command,
                timeout_ms,
                allow_outside_workspace,
                background,
            } => {
                self.terminal
                    .exec(
                        command,
                        *timeout_ms,
                        allow_outside_workspace.unwrap_or(false),
                        background.unwrap_or(false),
                    )
                    .await
            }
            ComputerAction::TerminalSpawn {
                command,
                allow_outside_workspace,
            } => {
                let job_id = self
                    .terminal
                    .spawn_job(command, allow_outside_workspace.unwrap_or(false))
                    .await?;
                let mut result = ActionResult::ok(format!("Started background job {job_id}: {command}"));
                result.mutated = true;
                result.data = json!({ "job_id": job_id, "background": true });
                Ok(result)
            }
            ComputerAction::TerminalWrite { job_id, text } => self.terminal.write(job_id, text).await,
            ComputerAction::TerminalRead { job_id, lines } => {
                self.terminal.read(job_id.as_deref(), *lines).await
            }
            ComputerAction::TerminalListJobs => self.terminal.list_jobs().await,
            ComputerAction::TerminalKill { job_id } => self.terminal.kill(job_id).await,
            ComputerAction::AskUser { .. } | ComputerAction::Finish { .. } => Err(
                ComputerError::Unsupported(action.tool_name().to_string()),
            ),
        }
    }

    async fn shutdown(&self) {
        self.terminal.shutdown().await;
    }
}

/// Convenience used by tests: write a small artifact file through the mock.
pub fn write_mock_artifact(mock: &MockComputer, path: &str, content: &str) -> ComputerResult<Artifact> {
    let artifact = mock.files().write_file(path, content, false)?;
    Ok(make_artifact(std::path::Path::new(&artifact.path), content.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mock_browser_flow_and_files_work() {
        let dir = tempfile::tempdir().unwrap();
        let mock = MockComputer::new(dir.path().join("ws")).unwrap();
        mock.add_tab("tab1", "https://shop.example", "Shop");
        let obs = mock.observe(Some("tab1"), ObserveMode::Compact).await.unwrap();
        assert_eq!(obs.tab_id, "tab1");
        assert!(obs.elements.iter().any(|e| e.label == "Search"));

        let result = mock
            .execute(&ComputerAction::TypeText {
                tab_id: "tab1".into(),
                ref_id: "e1".into(),
                text: "monitor".into(),
            })
            .await
            .unwrap();
        assert!(result.mutated);
        let after = mock.observe(Some("tab1"), ObserveMode::Compact).await.unwrap();
        assert_eq!(after.elements[0].value.as_deref(), Some("monitor"));
        assert_ne!(obs.content_hash, after.content_hash);

        let written = mock
            .execute(&ComputerAction::WriteFile {
                path: "out/report.md".into(),
                content: "# Report".into(),
            })
            .await
            .unwrap();
        assert!(written.artifact.is_some());
        let read = mock
            .execute(&ComputerAction::ReadFile {
                path: "out/report.md".into(),
            })
            .await
            .unwrap();
        assert_eq!(read.data["content"], "# Report");
        assert!(mock
            .execute(&ComputerAction::ReadFile {
                path: "../escape".into()
            })
            .await
            .is_err());

        let exec = mock
            .execute(&ComputerAction::TerminalExec {
                command: "echo mock-ok".into(),
                timeout_ms: None,
                allow_outside_workspace: None,
                background: None,
            })
            .await
            .unwrap();
        assert!(exec.data["stdout"].as_str().unwrap().contains("mock-ok"));
    }

    #[tokio::test]
    async fn queued_observations_and_results_take_priority() {
        let dir = tempfile::tempdir().unwrap();
        let mock = MockComputer::new(dir.path()).unwrap();
        mock.add_tab("tab1", "https://shop.example", "Shop");
        let queued = simple_observation("tab1", "https://shop.example/results", "Results", vec![]);
        mock.push_observation(queued);
        let obs = mock.observe(Some("tab1"), ObserveMode::Compact).await.unwrap();
        assert_eq!(obs.url, "https://shop.example/results");
        mock.push_error(ComputerError::Browser("boom".into()));
        let err = mock
            .execute(&ComputerAction::Click {
                tab_id: "tab1".into(),
                ref_id: "e1".into(),
            })
            .await
            .unwrap_err();
        assert!(matches!(err, ComputerError::Browser(_)));
    }
}

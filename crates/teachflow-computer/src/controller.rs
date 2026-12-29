//! Computer Controller — routes semantic actions to the browser, file and
//! terminal adapters. The engine applies the permission policy before calling
//! into this controller.

use crate::browser::BrowserAdapter;
use crate::files::{list_files_result, FileAdapter};
use crate::screen::{save_screen_picture, screen_state_json, ScreenDesk};
use crate::terminal::TerminalManager;
use async_trait::async_trait;
use serde_json::json;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use teachflow_core::computer::{capability, AgentComputer, ComputerError, ComputerResult};
use teachflow_core::permissions::discover_capabilities;
use teachflow_core::types::*;

pub struct ComputerController {
    browser: Option<Arc<BrowserAdapter>>,
    files: FileAdapter,
    terminal: TerminalManager,
    allow_outside: AtomicBool,
    keep_browser: bool,
    screen: Arc<ScreenDesk>,
}

impl ComputerController {
    pub fn new(browser: Option<Arc<BrowserAdapter>>, files: FileAdapter) -> Self {
        let workspace = files.workspace().to_path_buf();
        let state_dir = workspace.join(teachflow_core::permissions::STATE_DIR);
        Self {
            browser,
            files,
            terminal: TerminalManager::new(workspace.clone()),
            allow_outside: AtomicBool::new(false),
            keep_browser: false,
            screen: Arc::new(ScreenDesk::new(state_dir, workspace)),
        }
    }

    /// Use a browser that somebody else owns: it stays open when the task ends.
    pub fn borrow_browser(mut self) -> Self {
        self.keep_browser = true;
        self
    }

    /// Keep terminal commands out of one more folder.
    pub fn hide_from_terminal(mut self, path: PathBuf) -> Self {
        self.terminal.hide(path);
        self
    }

    pub fn browser(&self) -> Option<&Arc<BrowserAdapter>> {
        self.browser.as_ref()
    }

    pub fn files(&self) -> &FileAdapter {
        &self.files
    }

    pub fn terminal(&self) -> &TerminalManager {
        &self.terminal
    }

    /// Teachflow's own screen, where programs can be started for the user.
    pub fn screen(&self) -> Arc<ScreenDesk> {
        self.screen.clone()
    }

    /// Share one screen between tasks, instead of having one each.
    pub fn use_screen(mut self, screen: Arc<ScreenDesk>) -> Self {
        self.screen = screen;
        self
    }

    /// Run terminal commands in `dir` when `dir` is not inside the project.
    pub fn run_terminal_in(&mut self, dir: PathBuf) {
        self.terminal.set_workspace(dir);
    }

    /// Engine sets this from `world.permissions.allow_outside_workspace` after
    /// the permission engine has approved (or allowed) the action.
    pub fn set_allow_outside(&self, allow: bool) {
        self.allow_outside.store(allow, Ordering::SeqCst);
    }

    fn allow_outside(&self) -> bool {
        self.allow_outside.load(Ordering::SeqCst)
    }

    fn browser_ref(&self) -> ComputerResult<&Arc<BrowserAdapter>> {
        self.browser.as_ref().ok_or_else(|| {
            ComputerError::Unsupported(
                "no browser is configured for this run (start without --no-browser)".into(),
            )
        })
    }

    /// A picture of the screen after a step there, when it can be had.
    async fn after_screen_step(&self, summary: String, mutated: bool) -> ComputerResult<ActionResult> {
        let mut result = ActionResult::ok(summary);
        result.mutated = mutated;
        result.data = json!({ "screen_step": true });
        if let Ok(picture) = self.screen.picture().await {
            let windows = self.screen.windows().await;
            if let Ok(artifact) = save_screen_picture(&self.files, &picture.png) {
                result.data = json!({ "screen": screen_state_json(&picture, &windows), "path": artifact.path, "picture": "screen" });
                result.artifact = Some(artifact);
            }
        }
        Ok(result)
    }

    async fn execute_browser(&self, action: &ComputerAction) -> ComputerResult<ActionResult> {
        let browser = self.browser_ref()?;
        match action {
            ComputerAction::ListTabs => {
                let tabs = browser.list_tabs().await?;
                let mut result = ActionResult::ok(format!("{} open tab(s)", tabs.len()));
                result.data = json!({ "tabs": tabs });
                Ok(result)
            }
            ComputerAction::OpenTab { url, name } => {
                let tab = browser.open_tab(url, name.as_deref()).await?;
                let mut result = ActionResult::ok(format!(
                    "Opened tab {} at {} — \"{}\"",
                    tab.id, tab.url, tab.title
                ));
                result.mutated = true;
                result.navigated = true;
                result.data = json!({ "tab": tab });
                Ok(result)
            }
            ComputerAction::CloseTab { tab_id } => {
                browser.close_tab(tab_id).await?;
                let mut result = ActionResult::ok(format!("Closed tab {tab_id}"));
                result.mutated = true;
                Ok(result)
            }
            ComputerAction::Observe { tab_id, .. } => {
                let resolved = match tab_id {
                    Some(id) => id.clone(),
                    None => {
                        let tabs = browser.list_tabs().await?;
                        tabs.into_iter()
                            .find(|t| !t.is_brain_tab)
                            .map(|t| t.id)
                            .ok_or_else(|| {
                                ComputerError::TabNotFound("no authorized tab is open".into())
                            })?
                    }
                };
                let obs = browser.observe(&resolved, ObserveMode::Compact).await?;
                let mut result = ActionResult::ok(format!(
                    "Observed {} — \"{}\" ({} elements, hash {})",
                    obs.url,
                    obs.title,
                    obs.elements.len(),
                    &obs.content_hash.chars().take(8).collect::<String>()
                ));
                result.data = json!({
                    "observation_id": obs.id,
                    "tab_id": resolved,
                    "content_hash": obs.content_hash
                });
                Ok(result)
            }
            other => browser.execute(other).await,
        }
    }
}

fn describe_windows(windows: &[(String, bool)]) -> String {
    if windows.is_empty() {
        return "; no window is open on the screen".to_string();
    }
    let names: Vec<String> = windows
        .iter()
        .take(8)
        .map(|(t, f)| format!("\"{}\"{}", t.chars().take(60).collect::<String>(), if *f { " (focused)" } else { "" }))
        .collect();
    format!("; windows on the screen: {}", names.join(", "))
}

#[async_trait]
impl AgentComputer for ComputerController {
    fn capabilities(&self) -> Vec<Capability> {
        let mut caps = discover_capabilities(&PermissionState::default(), None);
        if self.browser.is_some() {
            caps.push(capability(
                "browser.observe",
                "Observe pages",
                "Capture interactive elements with stable refs, page text, regions, accessibility summary and screenshots.",
                "browser",
                RiskLevel::Routine,
            ));
        }
        caps
    }

    fn workspace_root(&self) -> PathBuf {
        self.files.workspace().to_path_buf()
    }

    fn set_allow_outside(&self, allow: bool) {
        ComputerController::set_allow_outside(self, allow);
    }

    async fn list_tabs(&self) -> ComputerResult<Vec<TabInfo>> {
        match &self.browser {
            Some(browser) => browser.list_tabs().await,
            None => Ok(Vec::new()),
        }
    }

    async fn open_tab(&self, url: &str, name: Option<&str>) -> ComputerResult<TabInfo> {
        self.browser_ref()?.open_tab(url, name).await
    }

    async fn close_tab(&self, tab_id: &str) -> ComputerResult<()> {
        self.browser_ref()?.close_tab(tab_id).await
    }

    async fn observe(&self, tab_id: Option<&str>, mode: ObserveMode) -> ComputerResult<Observation> {
        let browser = self.browser_ref()?;
        let resolved = match tab_id {
            Some(id) => id.to_string(),
            None => {
                let tabs = browser.list_tabs().await?;
                tabs.into_iter()
                    .find(|t| !t.is_brain_tab)
                    .map(|t| t.id)
                    .ok_or_else(|| ComputerError::TabNotFound("no authorized tab is open".into()))?
            }
        };
        browser.observe(&resolved, mode).await
    }

    async fn execute(&self, action: &ComputerAction) -> ComputerResult<ActionResult> {
        match action {
            ComputerAction::ListTabs
            | ComputerAction::OpenTab { .. }
            | ComputerAction::CloseTab { .. }
            | ComputerAction::Observe { .. }
            | ComputerAction::Navigate { .. }
            | ComputerAction::Click { .. }
            | ComputerAction::DoubleClick { .. }
            | ComputerAction::Hover { .. }
            | ComputerAction::TypeText { .. }
            | ComputerAction::Press { .. }
            | ComputerAction::Scroll { .. }
            | ComputerAction::SelectOption { .. }
            | ComputerAction::UploadFile { .. }
            | ComputerAction::Download { .. }
            | ComputerAction::ExtractText { .. }
            | ComputerAction::Screenshot { .. } => self.execute_browser(action).await,

            ComputerAction::Wait { tab_id, ms } => {
                tokio::time::sleep(Duration::from_millis((*ms).min(30_000))).await;
                if let (Some(tab_id), Some(browser)) = (tab_id, &self.browser) {
                    let _ = browser.wait_ready(tab_id, Duration::from_secs(8)).await;
                }
                Ok(ActionResult::ok(format!("Waited {ms} ms")))
            }

            ComputerAction::ReadFile { path } => {
                let allow = self.allow_outside();
                let (content, real) = self.files.read_file(path, allow)?;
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
                let allow = self.allow_outside();
                self.files.write_step(path, content, allow)
            }
            ComputerAction::EditFile { path, old_text, new_text } => {
                self.files.edit_step(path, old_text, new_text, self.allow_outside())
            }
            ComputerAction::SearchFiles { query, path } => {
                self.files.search(query, path.as_deref(), self.allow_outside())
            }
            ComputerAction::ListFiles => {
                let entries = self.files.list_files()?;
                Ok(list_files_result(&entries))
            }
            ComputerAction::ListDir { path } => {
                self.files.list_dir(path.as_deref().unwrap_or("."), self.allow_outside())
            }
            ComputerAction::CopyFile { from, to } => self.files.copy_path(from, to, self.allow_outside()),
            ComputerAction::MoveFile { from, to } => self.files.move_path(from, to, self.allow_outside()),
            ComputerAction::DeletePath { path } => self.files.delete_path(path, self.allow_outside()),
            ComputerAction::SignIn { .. } | ComputerAction::SignUp { .. } => Err(ComputerError::Unsupported(
                "signing in is done by Teachflow itself, not by the computer adapter".into(),
            )),

            ComputerAction::TerminalExec {
                command,
                timeout_ms,
                allow_outside_workspace,
                background,
            } => {
                let allow = allow_outside_workspace.unwrap_or(false) && self.allow_outside();
                self.terminal
                    .exec(command, *timeout_ms, allow, background.unwrap_or(false))
                    .await
            }
            ComputerAction::TerminalSpawn {
                command,
                allow_outside_workspace,
            } => {
                let allow = allow_outside_workspace.unwrap_or(false) && self.allow_outside();
                let job_id = self.terminal.spawn_job(command, allow).await?;
                let mut result = ActionResult::ok(format!("Started background job {job_id}: {command}"));
                result.mutated = true;
                result.data = json!({ "job_id": job_id, "background": true });
                Ok(result)
            }
            ComputerAction::TerminalWrite { job_id, text } => {
                self.terminal.write(job_id, text).await
            }
            ComputerAction::TerminalRead { job_id, lines } => {
                self.terminal.read(job_id.as_deref(), *lines).await
            }
            ComputerAction::TerminalListJobs => self.terminal.list_jobs().await,
            ComputerAction::TerminalKill { job_id } => self.terminal.kill(job_id).await,

            ComputerAction::LaunchApp { command, args } => {
                let (program, from_system) = self
                    .screen
                    .find_launchable(command)
                    .map_err(ComputerError::Other)?;
                let on_screen = teachflow_core::permissions::is_program(command)
                    && self.screen.support().available;
                let pid = if on_screen {
                    self.screen.launch_on_screen(&program, args).await
                } else {
                    self.screen.launch_plain(&program, args)
                }
                .map_err(ComputerError::Other)?;
                let windows = if on_screen { self.screen.windows().await } else { Vec::new() };
                let name = program.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                let mut result = ActionResult::ok(if on_screen {
                    format!("Started {name} (process {pid}) on Teachflow's screen{}", describe_windows(&windows))
                } else {
                    format!("Started {name} (process {pid}){}", describe_windows(&windows))
                });
                result.mutated = true;
                result.data = json!({
                    "program": program.display().to_string(),
                    "from_system": from_system,
                    "pid": pid,
                    "on_screen": on_screen,
                    "windows": windows.iter().map(|(t, f)| json!({ "title": t, "focused": f })).collect::<Vec<_>>(),
                });
                Ok(result)
            }
            ComputerAction::ObserveScreen => {
                let screen = self.screen.as_ref();
                let picture = screen.picture().await.map_err(ComputerError::Other)?;
                let windows = screen.windows().await;
                let artifact = save_screen_picture(&self.files, &picture.png).map_err(ComputerError::File)?;
                let mut result = ActionResult::ok(format!(
                    "Looked at the screen: {}{}",
                    picture
                        .focused_window
                        .as_deref()
                        .map(|t| format!("\"{}\"", t.chars().take(80).collect::<String>()))
                        .unwrap_or_else(|| "no window is open".into()),
                    describe_windows(&windows)
                ));
                result.artifact = Some(artifact.clone());
                result.data = json!({ "screen": screen_state_json(&picture, &windows), "path": artifact.path, "picture": "screen" });
                Ok(result)
            }
            ComputerAction::ClickAt { x, y, cell, button, double } => {
                let (fx, fy) = match (cell.as_deref().and_then(crate::screen::cell_center), x, y) {
                    (Some((cx, cy)), _, _) => (cx, cy),
                    (None, Some(x), Some(y)) => (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)),
                    _ => {
                        return Err(ComputerError::Other(
                            "click_at needs a grid cell from the last screen picture or x and y".into(),
                        ))
                    }
                };
                let button = button.as_deref().unwrap_or("left");
                self.screen.click(fx, fy, button, *double).await.map_err(ComputerError::Other)?;
                let what = if *double { "Double-clicked" } else { "Clicked" };
                self.after_screen_step(format!("{what} at {:.0}%, {:.0}%", fx * 100.0, fy * 100.0), true).await
            }
            ComputerAction::TypeOnScreen { text, submit } => {
                self.screen.type_text(text, *submit).await.map_err(ComputerError::Other)?;
                let preview: String = text.chars().take(60).collect();
                let summary = if *submit {
                    format!("Typed \"{preview}\" and pressed Enter")
                } else {
                    format!("Typed \"{preview}\" on the screen")
                };
                self.after_screen_step(summary, true).await
            }
            ComputerAction::PressOnScreen { key } => {
                self.screen.press_key(key).await.map_err(ComputerError::Other)?;
                self.after_screen_step(format!("Pressed {key} on the screen"), true).await
            }

            ComputerAction::AskUser { .. } | ComputerAction::Finish { .. } => Err(
                ComputerError::Unsupported(action.tool_name().to_string()),
            ),
        }
    }

    fn screen(&self) -> Option<Arc<dyn Screen>> {
        Some(self.screen.clone())
    }

    async fn type_secret(
        &self,
        tab_id: &str,
        ref_id: &str,
        text: &str,
        secret: bool,
    ) -> ComputerResult<ActionResult> {
        self.browser_ref()?.type_into(tab_id, ref_id, text, secret).await
    }

    async fn bring_to_front(&self, tab_id: &str) {
        if let Some(browser) = &self.browser {
            browser.bring_to_front(tab_id).await;
        }
    }

    async fn submit_form(&self, tab_id: &str, ref_id: &str) -> ComputerResult<ActionResult> {
        let browser = self.browser_ref()?;
        browser.bring_to_front(tab_id).await;
        let result = browser
            .execute(&ComputerAction::Click { tab_id: tab_id.to_string(), ref_id: ref_id.to_string() })
            .await?;
        Ok(result)
    }

    async fn shutdown(&self) {
        if let Some(browser) = self.browser.as_ref().filter(|_| !self.keep_browser) {
            browser.shutdown().await;
        }
        self.terminal.shutdown().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn controller_without_browser_still_handles_files_and_terminal() {
        let dir = tempfile::tempdir().unwrap();
        let files = FileAdapter::new(dir.path().join("ws")).unwrap();
        let controller = ComputerController::new(None, files);
        let written = controller
            .execute(&ComputerAction::WriteFile {
                path: "notes/a.txt".into(),
                content: "hello".into(),
            })
            .await
            .unwrap();
        assert!(written.artifact.is_some());
        let read = controller
            .execute(&ComputerAction::ReadFile {
                path: "notes/a.txt".into(),
            })
            .await
            .unwrap();
        assert_eq!(read.data["content"], "hello");
        assert!(controller
            .execute(&ComputerAction::ReadFile {
                path: "/etc/hostname".into()
            })
            .await
            .is_err());
        let exec = controller
            .execute(&ComputerAction::TerminalExec {
                command: "printf ok".into(),
                timeout_ms: None,
                allow_outside_workspace: None,
                background: None,
            })
            .await
            .unwrap();
        assert_eq!(exec.data["stdout"], "ok");
        assert!(controller
            .execute(&ComputerAction::Click {
                tab_id: "tab1".into(),
                ref_id: "e1".into()
            })
            .await
            .is_err());
    }
}

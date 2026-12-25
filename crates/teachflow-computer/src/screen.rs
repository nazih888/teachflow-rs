//! Teachflow's own screen.
//!
//! The browser already runs on a hidden display of its own (see `display.rs`)
//! so that its windows stay inside the Teachflow window. That display can
//! also hold the programs the agent starts for the user: it looks at it with
//! `scrot` and works on it with `xdotool`, and the dashboard can show it in
//! the same panel as a page.
//!
//! Only windows that Teachflow started exist there. The user's own windows,
//! on their own screen, are never part of this.

use crate::display::{end_with_parent, HiddenDisplay};
use crate::files::FileAdapter;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use teachflow_core::permissions::{resolve_workspace_path, STATE_DIR};
use teachflow_core::types::*;
use tokio::process::{Child, Command};

/// The picture the agent and the panel see. Smaller than the display itself,
/// so that text stays readable in a panel and pictures stay small.
pub const PICTURE_SIZE: (u32, u32) = (1280, 1000);
const WINDOW_SIZE: (u32, u32) = (1180, 900);
/// The numbered grid that is laid over the picture for the agent.
pub const GRID_COLUMNS: u32 = 8;
pub const GRID_ROWS: u32 = 6;
/// The picture does not change unless somebody looks.
const KEEP_AWAKE: Duration = Duration::from_secs(30);
const MAX_TYPED: usize = 2_000;
const KEYS_PER_STEP: Duration = Duration::from_millis(12);

fn find_program(name: &str) -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .chain(["/usr/bin", "/usr/local/bin", "/bin"].iter().map(PathBuf::from))
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

fn window_manager() -> Option<PathBuf> {
    ["openbox", "xfwm4", "metacity", "mutter", "twm", "matchbox-window-manager"]
        .iter()
        .find_map(|name| find_program(name))
}

/// Can this machine have a screen for Teachflow, and what is missing?
pub fn screen_support() -> ScreenSupport {
    let mut missing = Vec::new();
    if !cfg!(target_os = "linux") {
        return ScreenSupport {
            available: false,
            missing: vec!["Linux with X11".into()],
            reason: Some("the screen can be used on Linux only, for now".into()),
        };
    }
    for (program, package) in [
        ("Xvfb", "xvfb"),
        ("scrot", "scrot"),
        ("xdotool", "xdotool"),
        ("xwininfo", "x11-utils"),
    ] {
        if find_program(program).is_none() {
            missing.push(format!("{program} (package {package})"));
        }
    }
    let reason = (!missing.is_empty()).then(|| {
        format!(
            "the screen needs {} on this computer. Install them once, for example with: sudo apt install xvfb scrot xdotool x11-utils openbox",
            missing.join(", ")
        )
    });
    ScreenSupport { available: missing.is_empty(), missing, reason }
}

/// The text that goes with a picture of the screen: the numbered grid.
pub fn grid_text(picture: &ScreenPicture) -> String {
    let mut lines = vec![format!(
        "SCREEN PICTURE {}x{}. Grid: {} columns A-{} from left to right, {} rows 1-{} from top to bottom. click_at{{\"cell\":\"C4\"}} clicks the middle of that cell; x and y from 0 to 1 give an exact point.",
        picture.width,
        picture.height,
        GRID_COLUMNS,
        column_name(GRID_COLUMNS - 1),
        GRID_ROWS,
        GRID_ROWS
    )];
    let column = |x: f64| ((x * GRID_COLUMNS as f64) as u32).min(GRID_COLUMNS - 1);
    let row = |y: f64| ((y * GRID_ROWS as f64) as u32).min(GRID_ROWS - 1);
    lines.push(format!(
        "Mouse is at {}.",
        cell_name(column(picture.cursor_x), row(picture.cursor_y))
    ));
    match &picture.focused_window {
        Some(title) if !title.is_empty() => lines.push(format!("Focused window: \\\"{}\\\".", title.chars().take(120).collect::<String>())),
        _ => lines.push("No window is open on the screen.".to_string()),
    }
    lines.join("\n")
}

pub fn column_name(index: u32) -> char {
    (b'A' + (index.min(25) as u8)) as char
}

pub fn cell_name(column: u32, row: u32) -> String {
    format!("{}{}", column_name(column), row + 1)
}

/// The middle of a grid cell, as fractions of the picture's size.
pub fn cell_center(cell: &str) -> Option<(f64, f64)> {
    let text: String = cell.trim().to_uppercase().chars().filter(|c| !c.is_whitespace()).collect();
    let mut chars = text.chars();
    let letter = chars.next()?;
    let column = letter as u32;
    if column < 'A' as u32 || column >= 'A' as u32 + GRID_COLUMNS {
        return None;
    }
    let row: u32 = chars.as_str().parse().ok()?;
    if row == 0 || row > GRID_ROWS {
        return None;
    }
    Some(((column - 'A' as u32) as f64 + 0.5, row as f64 - 0.5))
        .map(|(c, r)| (c / GRID_COLUMNS as f64, r / GRID_ROWS as f64))
}

/// A key as `xdotool` spells it. `ctrl+shift+s`, `Return`, `alt+F4`.
pub fn key_for_xdotool(key: &str) -> String {
    key.split('+')
        .map(|part| part.trim())
        .filter(|part| !part.is_empty())
        .map(|part| match part.to_lowercase().as_str() {
            "enter" | "return" | "ret" => "Return".to_string(),
            "esc" | "escape" => "Escape".to_string(),
            "backspace" => "BackSpace".to_string(),
            "delete" | "del" => "Delete".to_string(),
            "space" | "spacebar" => "space".to_string(),
            "up" | "arrowup" => "Up".to_string(),
            "down" | "arrowdown" => "Down".to_string(),
            "left" | "arrowleft" => "Left".to_string(),
            "right" | "arrowright" => "Right".to_string(),
            "pageup" => "Prior".to_string(),
            "pagedown" => "Next".to_string(),
            "ctrl" | "control" => "ctrl".to_string(),
            "alt" => "alt".to_string(),
            "shift" => "shift".to_string(),
            "super" | "meta" | "cmd" | "win" => "super".to_string(),
            "tab" => "Tab".to_string(),
            other => {
                if other.len() >= 2 && other.starts_with('f') && other[1..].chars().all(|c| c.is_ascii_digit()) {
                    other.to_uppercase()
                } else if part.chars().count() == 1 {
                    part.to_string()
                } else {
                    part.to_string()
                }
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

/// The buttons of a mouse click, as `xdotool` numbers them.
fn button_number(button: &str) -> u8 {
    match button {
        "right" => 3,
        "middle" => 2,
        _ => 1,
    }
}

fn manager_running(manager: &mut Option<Child>) -> bool {
    match manager.as_mut() {
        Some(child) => matches!(child.try_wait(), Ok(None)),
        None => false,
    }
}

pub struct ScreenDesk {
    state_dir: PathBuf,
    workspace: PathBuf,
    display: tokio::sync::Mutex<Option<HiddenDisplay>>,
    manager: Mutex<Option<Child>>,
    programs: Mutex<BTreeMap<u32, String>>,
    awake_until: Mutex<Instant>,
    started_here: AtomicBool,
}

impl ScreenDesk {
    pub fn new(state_dir: PathBuf, workspace: PathBuf) -> Self {
        Self {
            state_dir,
            workspace,
            display: tokio::sync::Mutex::new(None),
            manager: Mutex::new(None),
            programs: Mutex::new(BTreeMap::new()),
            awake_until: Mutex::new(Instant::now()),
            started_here: AtomicBool::new(false),
        }
    }

    /// Use the display the browser already runs on, instead of starting one.
    pub async fn use_display_of(&self, browser: &crate::browser::BrowserAdapter) -> bool {
        if !browser.has_hidden_display() {
            return false;
        }
        let Some(number) = browser.display_number() else {
            return false;
        };
        let key_file = self.state_dir.join("display-key");
        self.adopt(number, key_file).await
    }

    async fn adopt(&self, number: u32, key_file: PathBuf) -> bool {
        let mut guard = self.display.lock().await;
        if guard.is_some() {
            return true;
        }
        *guard = Some(HiddenDisplay::adopted(number, key_file));
        true
    }

    /// The display, started if it is needed and not there yet.
    async fn ensure_display(&self) -> Result<(u32, PathBuf), String> {
        let support = screen_support();
        if !support.available {
            return Err(support.reason.unwrap_or_else(|| "the screen is not available".into()));
        }
        let mut guard = self.display.lock().await;
        if guard.is_none() {
            let display = HiddenDisplay::start_sized(&self.state_dir, WINDOW_SIZE.0, WINDOW_SIZE.1).await?;
            self.started_here.store(true, Ordering::SeqCst);
            *guard = Some(display);
        }
        let display = guard.as_ref().ok_or("the display did not start")?;
        let number = display.number();
        let key_file = display.key_file().to_path_buf();
        drop(guard);
        // Programs need somebody to draw their frames and move their focus.
        // Do not hold the manager lock across an await: this future must be
        // Send for the Screen trait.
        let needs_manager = match self.manager.lock() {
            Ok(mut manager) => !manager_running(&mut manager),
            Err(_) => false,
        };
        if needs_manager {
            if let Some(program) = window_manager() {
                let mut command = Command::new(program);
                command
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .kill_on_drop(true)
                    .env("DISPLAY", format!(":{number}"))
                    .env("XAUTHORITY", &key_file)
                    .env_remove("WAYLAND_DISPLAY");
                end_with_parent(&mut command);
                let spawned = command.spawn().ok();
                if let Ok(mut manager) = self.manager.lock() {
                    let running = manager_running(&mut manager);
                    if !running {
                        *manager = spawned;
                    }
                }
            }
        }
        Ok((number, key_file))
    }

    async fn run_tool(&self, program: &str, args: &[&str]) -> Result<String, String> {
        let (number, key_file) = self.ensure_display().await?;
        let path = find_program(program).ok_or_else(|| format!("{program} is not installed"))?;
        let mut command = Command::new(path);
        command.args(args).stdin(Stdio::null()).kill_on_drop(true);
        command
            .env("DISPLAY", format!(":{number}"))
            .env("XAUTHORITY", &key_file)
            .env_remove("WAYLAND_DISPLAY");
        let output = tokio::time::timeout(Duration::from_secs(8), command.output())
            .await
            .map_err(|_| format!("{program} did not answer in time"))?
            .map_err(|e| format!("cannot run {program}: {e}"))?;
        if !output.status.success() {
            return Err(format!(
                "{program} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim().chars().take(200).collect::<String>()
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    /// The display number, for programs that the agent starts.
    pub async fn display(&self) -> Result<(u32, PathBuf), String> {
        self.ensure_display().await
    }

    /// Looked at lately? The panel shows pictures in a loop while it is open.
    pub fn is_awake(&self) -> bool {
        Instant::now() < *self.awake_until.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn keep_awake(&self) {
        *self.awake_until.lock().unwrap_or_else(|p| p.into_inner()) = Instant::now() + KEEP_AWAKE;
    }

    /// Was the display started by the screen itself (not the browser)?
    pub fn started_here(&self) -> bool {
        self.started_here.load(Ordering::SeqCst)
    }

    /// The windows on the screen, as `(title, focused)`.
    pub async fn windows(&self) -> Vec<(String, bool)> {
        let Ok(list) = self.run_tool("xdotool", &["search", "--onlyvisible", "--name", "."]).await else {
            return Vec::new();
        };
        let focused = self.run_tool("xdotool", &["getwindowfocus"]).await.unwrap_or_default();
        let mut windows = Vec::new();
        for id in list.lines().filter(|l| l.chars().all(|c| c.is_ascii_digit())).take(40) {
            let title = self.run_tool("xdotool", &["getwindowname", id]).await.unwrap_or_default();
            // A name the user does not need: the frames of the window manager.
            if title.is_empty() || ["openbox", "mutter", "xfwm4"].iter().any(|w| title == *w) {
                continue;
            }
            windows.push((title, focused.trim() == id));
        }
        windows
    }

    /// Start a program on the screen. Returns its process id.
    pub async fn launch_on_screen(&self, program: &Path, args: &[String]) -> Result<u32, String> {
        let (number, key_file) = self.ensure_display().await?;
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(&self.workspace)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(false);
        command
            .env("DISPLAY", format!(":{number}"))
            .env("XAUTHORITY", &key_file)
            .env_remove("WAYLAND_DISPLAY")
            .env("TEACHFLOW", "1");
        end_with_parent(&mut command);
        let child = command.spawn().map_err(|e| format!("cannot start {}: {e}", program.display()))?;
        let pid = child.id().unwrap_or(0);
        self.programs.lock().unwrap_or_else(|p| p.into_inner()).insert(pid, program.display().to_string());
        // Give it a moment to put its window up.
        tokio::time::sleep(Duration::from_millis(900)).await;
        self.keep_awake();
        Ok(pid)
    }

    /// Start a program without a window, for the project. Returns its pid.
    pub fn launch_plain(&self, program: &Path, args: &[String]) -> Result<u32, String> {
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(&self.workspace)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(false)
            .env("TEACHFLOW", "1");
        end_with_parent(&mut command);
        let child = command.spawn().map_err(|e| format!("cannot start {}: {e}", program.display()))?;
        let pid = child.id().unwrap_or(0);
        self.programs.lock().unwrap_or_else(|p| p.into_inner()).insert(pid, program.display().to_string());
        Ok(pid)
    }

    /// Programs that were started and are still there, as text for the agent.
    pub fn running_programs(&self) -> Vec<(u32, String)> {
        let mut programs = self.programs.lock().unwrap_or_else(|p| p.into_inner());
        programs.retain(|pid, _| Path::new(&format!("/proc/{pid}")).exists() || !cfg!(target_os = "linux"));
        programs.iter().map(|(pid, name)| (*pid, name.clone())).collect()
    }

    /// A program by its name on this machine, or a file of the project.
    pub fn find_launchable(&self, command: &str) -> Result<(PathBuf, bool), String> {
        let name = command.trim();
        if name.is_empty() {
            return Err("no program was named".into());
        }
        let path_like = name.contains('/') || name.starts_with('.');
        if path_like {
            let resolved = resolve_workspace_path(&self.workspace, name, true).map_err(|e| e.to_string())?;
            if !resolved.path().is_file() {
                return Err(format!("there is no file {name}"));
            }
            return Ok((resolved.path().to_path_buf(), false));
        }
        if let Some(found) = find_program(name) {
            return Ok((found, true));
        }
        if let Ok(resolved) = resolve_workspace_path(&self.workspace, name, false) {
            if resolved.path().is_file() {
                return Ok((resolved.path().to_path_buf(), false));
            }
        }
        Err(format!(
            "there is no program called '{name}' on this computer, and no such file in the project"
        ))
    }
}

#[async_trait::async_trait]
impl Screen for ScreenDesk {
    fn support(&self) -> ScreenSupport {
        screen_support()
    }

    async fn picture(&self) -> Result<ScreenPicture, String> {
        self.keep_awake();
        let dir = self.state_dir.join(STATE_DIR).join("screen");
        std::fs::create_dir_all(&dir).map_err(|e| format!("cannot make the screen folder: {e}"))?;
        let file = dir.join("screen.png");
        let target = file.to_string_lossy().to_string();
        let (w, h) = PICTURE_SIZE;
        self.run_tool("scrot", &["--overwrite", "--silent", "--scale", &format!("{w},{h}"), &target]).await?;
        let png = std::fs::read(&file).map_err(|e| format!("cannot read the picture: {e}"))?;
        let geometry = self
            .run_tool("xdotool", &["getdisplaygeometry"])
            .await
            .ok()
            .and_then(|text| {
                let mut parts = text.split_whitespace().filter_map(|n| n.parse::<f64>().ok());
                Some((parts.next()?, parts.next()?))
            })
            .unwrap_or((WINDOW_SIZE.0 as f64, WINDOW_SIZE.1 as f64));
        let cursor = self
            .run_tool("xdotool", &["getmouselocation", "--shell"])
            .await
            .map(|text| {
                let get = |key: &str| {
                    text.lines()
                        .find_map(|l| l.strip_prefix(key))
                        .and_then(|v| v.trim().parse::<f64>().ok())
                        .unwrap_or(0.0)
                };
                (get("X=") / geometry.0.max(1.0), get("Y=") / geometry.1.max(1.0))
            })
            .unwrap_or((0.0, 0.0));
        let windows = self.windows().await;
        let focused = windows.iter().find(|(_, f)| *f).map(|(t, _)| t.clone()).or_else(|| windows.first().map(|(t, _)| t.clone()));
        Ok(ScreenPicture {
            width: w,
            height: h,
            cursor_x: cursor.0.clamp(0.0, 1.0),
            cursor_y: cursor.1.clamp(0.0, 1.0),
            focused_window: focused,
            png,
        })
    }

    async fn click(&self, x: f64, y: f64, button: &str, double: bool) -> Result<(), String> {
        let (_, _) = self.ensure_display().await?;
        let (w, h) = WINDOW_SIZE;
        let (px, py) = ((x.clamp(0.0, 1.0) * w as f64) as u32, (y.clamp(0.0, 1.0) * h as f64) as u32);
        self.run_tool("xdotool", &["mousemove", "--sync", &px.to_string(), &py.to_string()]).await?;
        tokio::time::sleep(Duration::from_millis(60)).await;
        let clicks = if double { "2" } else { "1" };
        self.run_tool("xdotool", &["click", "--repeat", clicks, "--delay", "80", &button_number(button).to_string()]).await?;
        tokio::time::sleep(Duration::from_millis(250)).await;
        self.keep_awake();
        Ok(())
    }

    async fn type_text(&self, text: &str, submit: bool) -> Result<(), String> {
        self.ensure_display().await?;
        let text: String = text.chars().take(MAX_TYPED).collect();
        if !text.is_empty() {
            self.run_tool("xdotool", &["type", "--clearmodifiers", "--delay", &KEYS_PER_STEP.as_millis().to_string(), "--", &text]).await?;
        }
        if submit {
            self.run_tool("xdotool", &["key", "Return"]).await?;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        self.keep_awake();
        Ok(())
    }

    async fn press_key(&self, key: &str) -> Result<(), String> {
        self.ensure_display().await?;
        let keys = key_for_xdotool(key);
        if keys.is_empty() {
            return Err("no key was named".into());
        }
        self.run_tool("xdotool", &["key", "--clearmodifiers", "--", &keys]).await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
        self.keep_awake();
        Ok(())
    }
}

/// Where a screen picture goes, for the conversation and for the agent.
pub fn save_screen_picture(files: &FileAdapter, png: &[u8]) -> Result<Artifact, String> {
    let dir = files.screenshots_dir().map_err(|e| e.to_string())?;
    let path = dir.join(format!("screen-{}.png", short_id()));
    files.write_bytes(&path, png).map_err(|e| e.to_string())
}

/// What the agent reads after a step on the screen: what changed there.
pub fn screen_state_json(picture: &ScreenPicture, windows: &[(String, bool)]) -> Value {
    json!({
        "width": picture.width,
        "height": picture.height,
        "cursor": [picture.cursor_x, picture.cursor_y],
        "focused_window": picture.focused_window,
        "windows": windows.iter().map(|(t, f)| json!({ "title": t, "focused": f })).collect::<Vec<_>>(),
        "grid": grid_text(picture),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_are_found_by_their_letters_and_numbers() {
        assert_eq!(cell_center("A1"), Some((0.5 / 8.0, 0.5 / 6.0)));
        assert_eq!(cell_center(" h 6 "), Some((7.5 / 8.0, 5.5 / 6.0)));
        assert_eq!(cell_center("I1"), None);
        assert_eq!(cell_center("A7"), None);
        assert_eq!(cell_center("4"), None);
        let picture = ScreenPicture {
            width: 1280,
            height: 1000,
            cursor_x: 0.1,
            cursor_y: 0.95,
            focused_window: Some("Calculator".into()),
            png: vec![],
        };
        let text = grid_text(&picture);
        assert!(text.contains("Mouse is at A6."));
        assert!(text.contains("Focused window: \"Calculator\"."));
    }

    #[test]
    fn keys_are_spelled_for_xdotool() {
        assert_eq!(key_for_xdotool("enter"), "Return");
        assert_eq!(key_for_xdotool("ctrl+shift+s"), "ctrl+shift+s");
        assert_eq!(key_for_xdotool("alt+F4"), "alt+F4");
        assert_eq!(key_for_xdotool("up"), "Up");
        assert_eq!(key_for_xdotool("PageDown"), "Next");
    }

    #[test]
    fn a_screen_step_is_plain_data_for_the_agent() {
        let picture = ScreenPicture { width: 1280, height: 1000, cursor_x: 0.5, cursor_y: 0.5, focused_window: None, png: vec![] };
        let value = screen_state_json(&picture, &[("Notes".into(), true)]);
        assert_eq!(value["windows"][0]["title"], "Notes");
        assert!(value["grid"].as_str().unwrap().contains("No window is open"));
    }
}

//! Conversations. A session belongs to one project folder and holds what the
//! user asked, what was done, and what came out of it. Each one is a JSON file
//! next to the browser profile, readable by the user only.

use crate::engine::{EnginePhase, EngineSnapshot, TimelineEvent};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use teachflow_computer::{change_since, Original};
use teachflow_core::permissions::STATE_DIR;
use teachflow_core::types::{short_id, ApprovalMode};

const CHANGE_LINES: usize = 1_500;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Turn {
    pub id: String,
    pub prompt: String,
    /// Name of the model that did it.
    pub model: String,
    pub started_at: DateTime<Utc>,
    #[serde(default)]
    pub finished_at: Option<DateTime<Utc>>,
    /// `running`, `completed`, `stopped` or `failed`.
    pub status: String,
    #[serde(default)]
    pub answer: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    /// How well the result is backed by something that was seen.
    #[serde(default)]
    pub completion: Option<Value>,
    #[serde(default)]
    pub plan: Vec<Value>,
    #[serde(default)]
    pub timeline: Vec<TimelineEvent>,
    /// Pages that are still open and may be used by the next task.
    #[serde(default)]
    pub tabs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub title: String,
    pub workspace: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub turns: Vec<Turn>,
    /// What each changed file held before the session touched it.
    #[serde(default)]
    pub originals: BTreeMap<String, Original>,
}

fn clip(text: &str, max: usize) -> String {
    let text = text.trim();
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", text[..at].trim_end()),
        None => text.to_string(),
    }
}

/// The first line of the first message, short enough for a list.
fn title_from(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("New session");
    clip(line, 60)
}

/// One line about a step, for telling the model what was done before.
fn step_line(event: &TimelineEvent) -> Option<String> {
    let input = &event.data["input"];
    let text = |key: &str| input[key].as_str().unwrap_or("").trim();
    let did = match event.data["tool"].as_str()? {
        "write_file" => format!("wrote {}", text("path")),
        "edit_file" => format!("edited {}", text("path")),
        "terminal_exec" | "terminal_spawn" => format!("ran `{}`", clip(text("command"), 160)),
        "open_tab" | "navigate" => format!("opened {}", clip(text("url"), 160)),
        _ => return None,
    };
    match event.kind.as_str() {
        "action" => Some(did),
        "action_failed" => Some(format!("{did} (failed: {})", clip(&event.detail, 120))),
        _ => None,
    }
}

impl Turn {
    pub fn new(prompt: &str, model: &str) -> Self {
        Self {
            id: format!("turn-{}", short_id()),
            prompt: prompt.to_string(),
            model: model.to_string(),
            started_at: Utc::now(),
            finished_at: None,
            status: "running".into(),
            answer: None,
            error: None,
            completion: None,
            plan: Vec::new(),
            timeline: Vec::new(),
            tabs: Vec::new(),
        }
    }

    pub fn fail(&mut self, error: impl Into<String>) {
        self.status = "failed".into();
        self.error = Some(error.into());
        self.finished_at = Some(Utc::now());
    }

    /// Take over what the engine did so far.
    pub fn absorb(&mut self, snap: &EngineSnapshot) {
        self.status = match snap.phase {
            EnginePhase::Completed => "completed",
            EnginePhase::Stopped => "stopped",
            EnginePhase::Failed => "failed",
            _ => "running",
        }
        .into();
        self.answer.clone_from(&snap.final_message);
        self.error = snap.error.clone().filter(|_| snap.phase == EnginePhase::Failed);
        self.finished_at = snap.finished_at;
        self.timeline.clone_from(&snap.timeline);
        self.completion = snap.completion.as_ref().filter(|_| snap.phase.is_terminal()).map(|c| {
            json!({ "status": c.status, "summary": c.summary, "claimed_only": c.claimed_only })
        });
        self.plan = plan_view(snap);
        self.tabs = snap
            .world
            .iter()
            .flat_map(|w| &w.permissions.tabs)
            .filter(|t| t.authorized && !t.is_brain_tab)
            .map(|t| t.tab_id.clone())
            .collect();
    }
}

pub fn plan_view(snap: &EngineSnapshot) -> Vec<Value> {
    snap.world
        .iter()
        .flat_map(|w| &w.plan.steps)
        .map(|s| json!({ "id": s.id, "title": s.title, "status": s.status }))
        .collect()
}

impl Session {
    pub fn new(workspace: &Path, first_message: &str) -> Self {
        let now = Utc::now();
        Self {
            id: format!("s-{}", short_id()),
            title: title_from(first_message),
            workspace: workspace.display().to_string(),
            created_at: now,
            updated_at: now,
            turns: Vec::new(),
            originals: BTreeMap::new(),
        }
    }

    pub fn summary(&self) -> Value {
        json!({
            "id": self.id,
            "title": self.title,
            "workspace": self.workspace,
            "updated_at": self.updated_at,
            "status": self.turns.last().map(|t| t.status.as_str()).unwrap_or("completed"),
        })
    }

    /// The session without the file contents, which only the diffs need.
    pub fn view(&self) -> Value {
        json!({
            "id": self.id,
            "title": self.title,
            "workspace": self.workspace,
            "created_at": self.created_at,
            "updated_at": self.updated_at,
            "turns": self.turns,
        })
    }

    /// What was said and done, for the model that continues.
    pub fn history(&self) -> String {
        const TURNS: usize = 8;
        let mut out = Vec::new();
        let finished: Vec<&Turn> = self.turns.iter().filter(|t| t.status != "running").collect();
        let skipped = finished.len().saturating_sub(TURNS);
        for (at, turn) in finished.iter().enumerate().skip(skipped) {
            let last = at + 1 == finished.len();
            out.push(format!("User: {}", clip(&turn.prompt, 700)));
            let mut steps: Vec<String> = turn.timeline.iter().filter_map(step_line).collect();
            steps.dedup();
            let extra = steps.len().saturating_sub(12);
            if extra > 0 {
                steps.drain(..extra);
                steps.insert(0, format!("{extra} earlier steps"));
            }
            if !steps.is_empty() {
                out.push(format!("You: {}", steps.join("; ")));
            }
            let end = match (&turn.answer, &turn.error) {
                (Some(answer), _) => clip(answer, if last { 2_400 } else { 500 }),
                (None, Some(error)) => format!("(the task failed: {})", clip(error, 300)),
                (None, None) => "(the user stopped the task)".into(),
            };
            out.push(format!("Result: {end}"));
        }
        out.join("\n")
    }
}

/// Differences between the files now and before the session.
pub fn changes(workspace: &Path, originals: &BTreeMap<String, Original>) -> Vec<Value> {
    originals
        .iter()
        .filter_map(|(path, original)| {
            // `join` keeps an absolute path, for files outside the project.
            let mut change = change_since(original, &workspace.join(path), CHANGE_LINES)?;
            change["path"] = json!(path);
            Some(change)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Files
// ---------------------------------------------------------------------------

/// Write next to the target and rename, so that a crash half-way leaves the old
/// file intact.
fn write_private(path: &Path, value: &impl Serialize) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let part = path.with_extension("part");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(&part)?.write_all(&serde_json::to_vec(value)?)?;
    std::fs::rename(&part, path)
}

pub struct SessionStore {
    dir: PathBuf,
    sessions: Mutex<HashMap<String, Session>>,
}

impl SessionStore {
    pub fn open(home: &Path) -> Self {
        let dir = home.join(STATE_DIR).join("sessions");
        let mut sessions = HashMap::new();
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.extension().map(|e| e != "json").unwrap_or(true) {
                continue;
            }
            let loaded = std::fs::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|b| serde_json::from_slice::<Session>(&b).map_err(|e| e.to_string()));
            match loaded {
                Ok(mut session) => {
                    for turn in session.turns.iter_mut().filter(|t| t.status == "running") {
                        turn.fail("Teachflow was closed while this task was running.");
                    }
                    sessions.insert(session.id.clone(), session);
                }
                Err(e) => tracing::warn!("cannot read the session {}: {e}", path.display()),
            }
        }
        Self {
            dir,
            sessions: Mutex::new(sessions),
        }
    }

    fn all(&self) -> std::sync::MutexGuard<'_, HashMap<String, Session>> {
        self.sessions.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Newest first.
    pub fn list(&self) -> Vec<Value> {
        let all = self.all();
        let mut sessions: Vec<&Session> = all.values().collect();
        sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        sessions.into_iter().map(Session::summary).collect()
    }

    pub fn workspaces(&self) -> Vec<String> {
        self.all().values().map(|s| s.workspace.clone()).collect()
    }

    pub fn get(&self, id: &str) -> Option<Session> {
        self.all().get(id).cloned()
    }

    pub fn insert(&self, session: Session) {
        self.save(&session);
        self.all().insert(session.id.clone(), session);
    }

    /// Change a session and save it. Returns the new version.
    pub fn update(&self, id: &str, change: impl FnOnce(&mut Session)) -> Option<Session> {
        let session = {
            let mut all = self.all();
            let session = all.get_mut(id)?;
            change(session);
            session.updated_at = Utc::now();
            session.clone()
        };
        self.save(&session);
        Some(session)
    }

    pub fn remove(&self, id: &str) -> bool {
        let known = self.all().remove(id).is_some();
        if known {
            let _ = std::fs::remove_file(self.dir.join(format!("{id}.json")));
        }
        known
    }

    fn save(&self, session: &Session) {
        let path = self.dir.join(format!("{}.json", session.id));
        if let Err(e) = write_private(&path, session) {
            tracing::warn!("cannot save the session {}: {e}", path.display());
        }
    }
}

/// The model picked in the message box. API keys are never part of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModelChoice {
    Chat { url: String },
    Http { base_url: String, model: String },
    Demo,
    /// The model inside Teachflow itself (see `crate::embedded`):
    /// weights on this disk, inference on this CPU/RAM, nothing else
    /// to install or sign in to.
    Local,
}

/// A site the user signed in to by hand in the browser panel. Teachflow
/// remembers that it happened, so the settings can list and forget it; the
/// sign-in itself lives in the browser profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandSignIn {
    /// The site's origin, for example `https://example.com`.
    pub origin: String,
    /// A name for the list, usually the site's own name.
    pub label: String,
}

/// What the dashboard remembers from one start to the next.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub model: Option<ModelChoice>,
    pub approval_mode: Option<ApprovalMode>,
    pub auto_approve_terminal: Option<bool>,
    /// Folders the user opened.
    pub projects: Vec<String>,
    /// `project` (the default) or `computer`: how far a task may reach.
    pub work_scope: Option<String>,
    /// Sign in to sites with saved logins without asking.
    pub allow_sign_in: Option<bool>,
    /// Offer to make new accounts on sites that ask for one.
    pub allow_sign_up: Option<bool>,
    /// Keep the vault key in the system keyring (the default), or in a file
    /// only this user can read.
    pub keyring: Option<bool>,
    /// Sites the user signed in to by hand.
    pub hand_sign_ins: Vec<HandSignIn>,
    /// AI chat websites beyond the known four that the user picked as the
    /// brain at least once, so they stay in the provider list.
    pub custom_sites: Vec<String>,
    /// `midnight` (the default), `daylight` or `desert`.
    pub theme: Option<String>,
    /// Advisor mode: the chat answers one best-plan question first, then
    /// the saved API/local model (or the chat itself) executes its steps.
    pub advisor_first: Option<bool>,
}

impl Preferences {
    fn path(home: &Path) -> PathBuf {
        home.join(STATE_DIR).join("dashboard.json")
    }

    pub fn load(home: &Path) -> Self {
        std::fs::read(Self::path(home))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, home: &Path) {
        if let Err(e) = write_private(&Self::path(home), self) {
            tracing::warn!("cannot save the settings: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(kind: &str, tool: &str, input: Value) -> TimelineEvent {
        TimelineEvent {
            id: "e".into(),
            at: Utc::now(),
            cycle: 1,
            kind: kind.into(),
            title: String::new(),
            detail: "exit 101".into(),
            data: json!({ "tool": tool, "input": input }),
        }
    }

    #[test]
    fn the_history_tells_what_was_asked_done_and_answered() {
        let mut session = Session::new(Path::new("/p"), "\n  Fix the login test\nplease");
        assert_eq!(session.title, "Fix the login test");
        let mut turn = Turn::new("Fix the login test", "ChatGPT");
        turn.timeline = vec![
            step("decision", "edit_file", json!({ "path": "src/login.rs" })),
            step("action_failed", "terminal_exec", json!({ "command": "cargo test" })),
            step("action", "read_file", json!({ "path": "src/login.rs" })),
            step("action", "edit_file", json!({ "path": "src/login.rs" })),
        ];
        turn.status = "completed".into();
        turn.answer = Some("The test passes now.".into());
        session.turns = vec![turn, Turn::new("and now?", "ChatGPT")];
        assert_eq!(
            session.history(),
            "User: Fix the login test\nYou: ran `cargo test` (failed: exit 101); edited src/login.rs\nResult: The test passes now."
        );
    }

    #[test]
    fn sessions_survive_a_restart_and_unfinished_work_is_marked() {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::open(home.path());
        let mut session = Session::new(home.path(), "hello");
        session.originals.insert("a.txt".into(), Original::Text("x".into()));
        session.turns.push(Turn::new("hello", "Demo"));
        let id = session.id.clone();
        store.insert(session);
        let gone = Session::new(home.path(), "remove me");
        let gone_id = gone.id.clone();
        store.insert(gone);
        assert!(store.remove(&gone_id) && !store.remove(&gone_id));

        let again = SessionStore::open(home.path());
        assert_eq!(again.list().len(), 1);
        let session = again.get(&id).unwrap();
        assert_eq!(session.turns[0].status, "failed");
        assert!(session.turns[0].error.as_deref().unwrap().contains("was closed"));
        assert_eq!(session.originals["a.txt"], Original::Text("x".into()));
        assert!(!session.view().to_string().contains("originals"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = home.path().join(format!(".teachflow/sessions/{id}.json"));
            assert_eq!(std::fs::metadata(file).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn changes_compare_with_the_state_before_the_session() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "new\n").unwrap();
        std::fs::write(dir.path().join("same.txt"), "same\n").unwrap();
        let originals = BTreeMap::from([
            ("a.txt".to_string(), Original::Text("old\n".into())),
            ("same.txt".to_string(), Original::Text("same\n".into())),
            ("b.txt".to_string(), Original::Text("b\n".into())),
        ]);
        let changes = changes(dir.path(), &originals);
        let seen: Vec<String> = changes.iter().map(|c| format!("{} {}", c["status"], c["path"])).collect();
        assert_eq!(seen, ["\"modified\" \"a.txt\"", "\"deleted\" \"b.txt\""]);
    }

    #[test]
    fn preferences_are_kept() {
        let home = tempfile::tempdir().unwrap();
        assert!(Preferences::load(home.path()).model.is_none());
        let saved = Preferences {
            model: Some(ModelChoice::Chat { url: "https://chatgpt.com/".into() }),
            projects: vec!["/p".into()],
            ..Preferences::default()
        };
        saved.save(home.path());
        let loaded = Preferences::load(home.path());
        assert_eq!(loaded.model, saved.model);
        assert_eq!(loaded.projects, saved.projects);
    }
}

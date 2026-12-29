//! Workspace file adapter — every path is resolved through the core path
//! safety layer (workspace scoping, `..` rejection, symlink-escape rejection).

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use teachflow_core::computer::{ComputerError, ComputerResult};
use teachflow_core::diff::{diff_lines, FileDiff};
use teachflow_core::permissions::{resolve_workspace_path, WorkspacePath, STATE_DIR};
use teachflow_core::types::{short_id, Artifact, ActionResult};

pub const MAX_READ_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_WRITE_BYTES: usize = 5 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEntry {
    pub path: String,
    pub name: String,
    pub kind: String,
    pub bytes: u64,
}

/// What a file held before the agent first touched it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "was", content = "text")]
pub enum Original {
    /// The file did not exist.
    Missing,
    Text(String),
    /// Too large, or not text.
    Opaque,
}

/// Files larger than this are listed as changed, without a comparison.
const MAX_JOURNAL_BYTES: usize = 1024 * 1024;
/// Lines of a diff that go to the user with a single step.
const STEP_DIFF_LINES: usize = 240;
const SKIPPED_DIRS: &[&str] = &[
    STATE_DIR, ".git", "node_modules", "target", ".venv", "__pycache__", ".next", "dist", "build",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub path: String,
    pub line: usize,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct FileAdapter {
    workspace: PathBuf,
    /// Shared by all clones, so the owner sees what the agent changed.
    journal: Arc<Mutex<BTreeMap<String, Original>>>,
}

impl FileAdapter {
    pub fn new(workspace: impl AsRef<Path>) -> ComputerResult<Self> {
        let workspace = workspace.as_ref();
        std::fs::create_dir_all(workspace)
            .map_err(|e| ComputerError::Workspace(format!("cannot create workspace: {e}")))?;
        let canonical = std::fs::canonicalize(workspace)
            .map_err(|e| ComputerError::Workspace(format!("cannot resolve workspace: {e}")))?;
        Ok(Self {
            workspace: canonical,
            journal: Arc::default(),
        })
    }

    /// Every file the agent wrote, with what it held before that.
    pub fn originals(&self) -> BTreeMap<String, Original> {
        self.journal.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn remember(&self, path: &Path) {
        let key = self.relative_display(path);
        let mut journal = self.journal.lock().unwrap_or_else(|p| p.into_inner());
        journal.entry(key).or_insert_with(|| read_original(path));
    }

    pub fn workspace(&self) -> &Path {
        &self.workspace
    }

    pub fn state_dir(&self) -> ComputerResult<PathBuf> {
        let dir = self.workspace.join(STATE_DIR);
        std::fs::create_dir_all(&dir)
            .map_err(|e| ComputerError::Workspace(format!("cannot create state dir: {e}")))?;
        // The workspace can be somebody's Git project; stay out of its status.
        let ignore = dir.join(".gitignore");
        if !ignore.exists() {
            let _ = std::fs::write(&ignore, "*\n");
        }
        Ok(dir)
    }

    pub fn screenshots_dir(&self) -> ComputerResult<PathBuf> {
        let dir = self.state_dir()?.join("screenshots");
        std::fs::create_dir_all(&dir)
            .map_err(|e| ComputerError::Workspace(format!("cannot create screenshots dir: {e}")))?;
        Ok(dir)
    }

    pub fn downloads_dir(&self) -> ComputerResult<PathBuf> {
        let dir = self.workspace.join("downloads");
        std::fs::create_dir_all(&dir)
            .map_err(|e| ComputerError::Workspace(format!("cannot create downloads dir: {e}")))?;
        Ok(dir)
    }

    pub fn resolve(&self, raw: &str, allow_outside: bool) -> ComputerResult<WorkspacePath> {
        resolve_workspace_path(&self.workspace, raw, allow_outside)
            .map_err(|e| ComputerError::Workspace(e.to_string()))
    }

    pub fn relative_display(&self, path: &Path) -> String {
        path.strip_prefix(&self.workspace)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| path.to_string_lossy().to_string())
    }

    pub fn list_files(&self) -> ComputerResult<Vec<FileEntry>> {
        let mut entries = Vec::new();
        let mut stack = vec![(self.workspace.clone(), 0usize)];
        let mut visited = 0usize;
        while let Some((dir, depth)) = stack.pop() {
            if depth > 4 || visited > 600 {
                continue;
            }
            let Ok(read_dir) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut children: Vec<PathBuf> = read_dir
                .filter_map(|e| e.ok().map(|e| e.path()))
                .collect();
            children.sort();
            for path in children {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                if name == ".teachflow" || name == ".git" || name == "node_modules" || name == "target" {
                    continue;
                }
                let Ok(meta) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.file_type().is_symlink() {
                    // Do not follow symlinks while listing; never expose targets.
                    continue;
                }
                visited += 1;
                if meta.is_dir() {
                    entries.push(FileEntry {
                        path: format!("{}/", self.relative_display(&path)),
                        name,
                        kind: "dir".into(),
                        bytes: 0,
                    });
                    if depth < 4 {
                        stack.push((path, depth + 1));
                    }
                } else if meta.is_file() {
                    entries.push(FileEntry {
                        path: self.relative_display(&path),
                        name,
                        kind: guess_kind(&path.to_string_lossy()),
                        bytes: meta.len(),
                    });
                }
                if entries.len() >= 400 {
                    return Ok(entries);
                }
            }
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(entries)
    }


    /// A compact map of the whole workspace for the brain's planning
    /// prompt: paths, kinds, sizes and the first heading of text files.
    /// Built locally, so a task can be planned against every file while
    /// only the files a step actually needs are ever read in full — the
    /// chat never has to swallow the codebase, and a local brain keeps
    /// its short context for the work itself.
    pub fn workspace_map(&self) -> String {
        let Ok(entries) = self.list_files() else {
            return String::new();
        };
        if entries.is_empty() {
            return String::new();
        }
        let dirs = entries.iter().filter(|e| e.kind == "dir").count();
        let mut out = format!(
            "\n\n## Workspace map (built locally from {} entries: {} folders, {} files)\nIn this workspace. You do not have file contents yet — read a file when a step needs it. Paths below are exact.\n",
            entries.len(),
            dirs,
            entries.len() - dirs
        );
        let total = entries.len();
        let mut shown = 0usize;
        for entry in &entries {
            let mut line = if entry.kind == "dir" {
                format!("- {}/", entry.path.trim_end_matches('/'))
            } else {
                let size = if entry.bytes >= 1024 * 1024 {
                    format!("{:.1} MB", entry.bytes as f64 / 1048576.0)
                } else if entry.bytes >= 1024 {
                    format!("{:.1} KB", entry.bytes as f64 / 1024.0)
                } else {
                    format!("{} B", entry.bytes)
                };
                format!("- {} ({} · {})", entry.path, entry.kind, size)
            };
            if entry.kind != "dir" {
                if let Some(heading) = first_heading(&self.workspace.join(&entry.path)) {
                    line.push_str(&format!(" — {heading}"));
                }
            }
            if out.len() + line.len() > 6000 {
                break;
            }
            out.push_str(&line);
            out.push('\n');
            shown += 1;
        }
        if shown < total {
            out.push_str(&format!(
                "… and {} more entries not shown. List a folder to see inside it.\n",
                total - shown
            ));
        }
        out
    }

    /// The entries of one folder, a few levels deep.
    pub fn list_dir(&self, raw: &str, allow_outside: bool) -> ComputerResult<ActionResult> {
        let dir = self.resolve(raw, allow_outside)?.path().to_path_buf();
        if !dir.is_dir() {
            return Err(ComputerError::File(format!("{} is not a folder", dir.display())));
        }
        const MAX: usize = 400;
        let mut entries = Vec::new();
        let mut stack = vec![(dir.clone(), 0usize)];
        while let Some((folder, depth)) = stack.pop() {
            let Ok(read) = std::fs::read_dir(&folder) else { continue };
            let mut children: Vec<PathBuf> = read.filter_map(|e| e.ok().map(|e| e.path())).collect();
            children.sort();
            for path in children {
                let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                if name == STATE_DIR || name == ".git" {
                    continue;
                }
                let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
                if meta.file_type().is_symlink() {
                    continue;
                }
                let shown = path.strip_prefix(&dir).unwrap_or(&path).to_string_lossy().to_string();
                if meta.is_dir() {
                    entries.push(FileEntry { path: format!("{shown}/"), name, kind: "dir".into(), bytes: 0 });
                    if depth < 1 {
                        stack.push((path, depth + 1));
                    }
                } else if meta.is_file() {
                    entries.push(FileEntry { path: shown, name, kind: guess_kind(&path.to_string_lossy()), bytes: meta.len() });
                }
                if entries.len() >= MAX {
                    break;
                }
            }
            if entries.len() >= MAX {
                break;
            }
        }
        let shown = dir.display().to_string();
        let mut result = ActionResult::ok(format!("{} entries in {shown}", entries.len()));
        result.data = json!({ "folder": shown, "entries": entries });
        Ok(result)
    }

    fn target_of(&self, from: &Path, to_raw: &str, allow_outside: bool) -> ComputerResult<PathBuf> {
        let target = self.resolve(to_raw, allow_outside)?.path().to_path_buf();
        // A folder as the target keeps the name the file had.
        if target.is_dir() {
            if let Some(name) = from.file_name() {
                return Ok(target.join(name));
            }
        }
        Ok(target)
    }

    /// Copy a file or a folder.
    pub fn copy_path(&self, from: &str, to: &str, allow_outside: bool) -> ComputerResult<ActionResult> {
        let source = self.resolve(from, allow_outside)?.path().to_path_buf();
        if !source.exists() {
            return Err(ComputerError::File(format!("{from} does not exist")));
        }
        let target = self.target_of(&source, to, allow_outside)?;
        if target.starts_with(&source) && source.is_dir() {
            return Err(ComputerError::File("a folder cannot be copied into itself".into()));
        }
        copy_tree(&source, &target)?;
        let mut result = ActionResult::ok(format!("Copied {} to {}", source.display(), target.display()));
        result.mutated = true;
        result.data = json!({ "from": source.display().to_string(), "to": target.display().to_string() });
        Ok(result)
    }

    /// Move or rename a file or a folder.
    pub fn move_path(&self, from: &str, to: &str, allow_outside: bool) -> ComputerResult<ActionResult> {
        let source = self.resolve(from, allow_outside)?.path().to_path_buf();
        if !source.exists() {
            return Err(ComputerError::File(format!("{from} does not exist")));
        }
        let target = self.target_of(&source, to, allow_outside)?;
        if target.exists() {
            return Err(ComputerError::File(format!(
                "{} already exists; choose another name",
                target.display()
            )));
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| ComputerError::File(format!("cannot create {}: {e}", parent.display())))?;
        }
        if std::fs::rename(&source, &target).is_err() {
            // Another disk: copy, then remove the original.
            copy_tree(&source, &target)?;
            remove_tree(&source)?;
        }
        let mut result = ActionResult::ok(format!("Moved {} to {}", source.display(), target.display()));
        result.mutated = true;
        result.data = json!({ "from": source.display().to_string(), "to": target.display().to_string() });
        Ok(result)
    }

    /// Move a file or a folder to Teachflow's wastebasket. Returns where it
    /// went, so that the user can get it back.
    pub fn delete_path(&self, raw: &str, allow_outside: bool) -> ComputerResult<ActionResult> {
        let source = self.resolve(raw, allow_outside)?.path().to_path_buf();
        let meta = std::fs::symlink_metadata(&source).map_err(|_| ComputerError::File(format!("{raw} does not exist")))?;
        if source == self.workspace {
            return Err(ComputerError::File("the project folder itself cannot be deleted".into()));
        }
        let bin = self.state_dir()?.join("wastebasket");
        std::fs::create_dir_all(&bin).map_err(|e| ComputerError::File(format!("cannot make the wastebasket: {e}")))?;
        let name = source.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "item".into());
        let mut target = bin.join(format!("{}-{name}", chrono::Utc::now().format("%Y%m%d-%H%M%S")));
        let mut n = 1;
        while target.exists() {
            target = bin.join(format!("{}-{n}-{name}", chrono::Utc::now().format("%Y%m%d-%H%M%S")));
            n += 1;
        }
        if std::fs::rename(&source, &target).is_err() {
            if meta.file_type().is_symlink() {
                return Err(ComputerError::File(format!("{} is a link and cannot be moved", source.display())));
            }
            copy_tree(&source, &target)?;
            remove_tree(&source)?;
        }
        // Where it came from, so that it can be put back.
        let _ = std::fs::write(target.with_extension("origin"), source.to_string_lossy().as_bytes());
        let mut result = ActionResult::ok(format!(
            "Moved {} to the wastebasket (it can be got back from there)",
            source.display()
        ));
        result.mutated = true;
        result.data = json!({ "path": source.display().to_string(), "wastebasket": target.display().to_string() });
        Ok(result)
    }

    pub fn read_file(&self, raw: &str, allow_outside: bool) -> ComputerResult<(String, PathBuf)> {
        let resolved = self.resolve(raw, allow_outside)?;
        let path = resolved.path().to_path_buf();
        let meta = std::fs::metadata(&path)
            .map_err(|e| ComputerError::File(format!("cannot read {}: {e}", self.relative_display(&path))))?;
        if !meta.is_file() {
            return Err(ComputerError::File(format!(
                "not a regular file: {}",
                self.relative_display(&path)
            )));
        }
        if meta.len() > MAX_READ_BYTES {
            return Err(ComputerError::File(format!(
                "file is too large to read ({} bytes, limit {} bytes)",
                meta.len(),
                MAX_READ_BYTES
            )));
        }
        let bytes = std::fs::read(&path)
            .map_err(|e| ComputerError::File(format!("read failed: {e}")))?;
        let text = String::from_utf8(bytes).map_err(|_| {
            ComputerError::File("file is not valid UTF-8 text; binary files cannot be read".into())
        })?;
        Ok((text, path))
    }

    pub fn write_file(
        &self,
        raw: &str,
        content: &str,
        allow_outside: bool,
    ) -> ComputerResult<Artifact> {
        if content.len() > MAX_WRITE_BYTES {
            return Err(ComputerError::File(format!(
                "content too large ({} bytes, limit {} bytes)",
                content.len(),
                MAX_WRITE_BYTES
            )));
        }
        let resolved = self.resolve(raw, allow_outside)?;
        let path = resolved.path().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| ComputerError::File(format!("cannot create parent directory: {e}")))?;
        }
        self.remember(&path);
        std::fs::write(&path, content.as_bytes())
            .map_err(|e| ComputerError::File(format!("write failed: {e}")))?;
        Ok(make_artifact(&path, content.as_bytes()))
    }

    /// Write a file and report the change the way the user sees it.
    pub fn write_step(&self, raw: &str, content: &str, allow_outside: bool) -> ComputerResult<ActionResult> {
        let path = self.resolve(raw, allow_outside)?.path().to_path_buf();
        let before = read_original(&path);
        let artifact = self.write_file(raw, content, allow_outside)?;
        let verb = if before == Original::Missing { "Wrote" } else { "Rewrote" };
        Ok(self.change_result(verb, artifact, &before, content))
    }

    /// Replace one passage. It has to be there exactly once: a guess about which
    /// place was meant would damage the file.
    pub fn edit_step(
        &self,
        raw: &str,
        old_text: &str,
        new_text: &str,
        allow_outside: bool,
    ) -> ComputerResult<ActionResult> {
        let (content, path) = self.read_file(raw, allow_outside)?;
        let shown = self.relative_display(&path);
        if old_text.is_empty() {
            return Err(ComputerError::File(
                "old_text is empty; copy the passage to change from the file, or use write_file for a new file".into(),
            ));
        }
        if old_text == new_text {
            return Err(ComputerError::File("old_text and new_text are the same".into()));
        }
        // Chats write plain line breaks, also for files with Windows ones.
        let (old_text, new_text) = if content.contains("\r\n") && !old_text.contains("\r\n") {
            (old_text.replace('\n', "\r\n"), new_text.replace("\r\n", "\n").replace('\n', "\r\n"))
        } else {
            (old_text.to_string(), new_text.to_string())
        };
        match content.matches(&old_text).count() {
            1 => {}
            0 => {
                return Err(ComputerError::File(format!(
                    "old_text is not in {shown}. Read the file again and copy the passage exactly, including spaces and line breaks"
                )))
            }
            n => {
                return Err(ComputerError::File(format!(
                    "old_text occurs {n} times in {shown}. Include more of the lines around it so that it occurs once"
                )))
            }
        }
        let updated = content.replacen(&old_text, &new_text, 1);
        let artifact = self.write_file(raw, &updated, allow_outside)?;
        Ok(self.change_result("Edited", artifact, &Original::Text(content), &updated))
    }

    fn change_result(&self, verb: &str, artifact: Artifact, before: &Original, after: &str) -> ActionResult {
        let shown = self.relative_display(Path::new(&artifact.path));
        let diff = compare(before, after, STEP_DIFF_LINES);
        let mut result = ActionResult::ok(match &diff {
            Some(d) => format!("{verb} {shown} (+{} -{})", d.added, d.removed),
            None => format!("{verb} {shown} ({} bytes)", artifact.bytes),
        });
        result.mutated = true;
        result.data = json!({ "path": shown, "artifact": artifact, "diff": diff });
        result.artifact = Some(artifact);
        result
    }

    /// Find `query` in the text files below `path`. Plain text first; when that
    /// finds nothing, the query is tried as a regular expression.
    pub fn search(&self, query: &str, path: Option<&str>, allow_outside: bool) -> ComputerResult<ActionResult> {
        if query.trim().is_empty() {
            return Err(ComputerError::File("the search text is empty".into()));
        }
        let root = match path.map(str::trim).filter(|p| !p.is_empty()) {
            Some(raw) => self.resolve(raw, allow_outside)?.path().to_path_buf(),
            None => self.workspace.clone(),
        };
        if !root.exists() {
            return Err(ComputerError::File(format!("{} does not exist", self.relative_display(&root))));
        }
        // An all-lowercase query matches any case, like most editors do.
        let any_case = !query.chars().any(char::is_uppercase);
        let plain = regex::RegexBuilder::new(&regex::escape(query)).case_insensitive(any_case).build();
        let pattern = regex::RegexBuilder::new(query).case_insensitive(any_case).build();
        let mut hits = Vec::new();
        for finder in [plain, pattern].into_iter().flatten() {
            hits = self.search_with(&finder, &root);
            if !hits.is_empty() {
                break;
            }
        }
        let files: std::collections::BTreeSet<&str> = hits.iter().map(|h| h.path.as_str()).collect();
        let mut result = ActionResult::ok(format!(
            "{} match(es) for \"{query}\" in {} file(s)",
            hits.len(),
            files.len()
        ));
        result.data = json!({ "query": query, "hits": hits });
        Ok(result)
    }

    fn search_with(&self, finder: &regex::Regex, root: &Path) -> Vec<SearchHit> {
        const MAX_HITS: usize = 100;
        const MAX_FILES: usize = 20_000;
        let mut hits = Vec::new();
        let mut seen = 0usize;
        let mut waiting = vec![root.to_path_buf()];
        while let Some(path) = waiting.pop() {
            // Links are not followed: they can lead out of the workspace.
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            if meta.is_dir() {
                let skip = path != root
                    && path.file_name().is_some_and(|n| SKIPPED_DIRS.iter().any(|d| n == *d));
                if !skip {
                    let mut children: Vec<PathBuf> = std::fs::read_dir(&path)
                        .map(|d| d.filter_map(|e| e.ok().map(|e| e.path())).collect())
                        .unwrap_or_default();
                    children.sort();
                    waiting.extend(children.into_iter().rev());
                }
                continue;
            }
            seen += 1;
            if seen > MAX_FILES {
                break;
            }
            if !meta.is_file() || meta.len() > MAX_READ_BYTES {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            for (at, line) in text.lines().enumerate() {
                if finder.is_match(line) {
                    hits.push(SearchHit {
                        path: self.relative_display(&path),
                        line: at + 1,
                        text: line.trim_end().chars().take(240).collect(),
                    });
                    if hits.len() >= MAX_HITS {
                        return hits;
                    }
                }
            }
        }
        hits
    }

    pub fn write_bytes(&self, path: &Path, bytes: &[u8]) -> ComputerResult<Artifact> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| ComputerError::File(format!("cannot create parent directory: {e}")))?;
        }
        std::fs::write(path, bytes).map_err(|e| ComputerError::File(format!("write failed: {e}")))?;
        Ok(make_artifact(path, bytes))
    }
}

fn read_original(path: &Path) -> Original {
    match std::fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Original::Missing,
        Err(_) => Original::Opaque,
        Ok(bytes) if bytes.len() > MAX_JOURNAL_BYTES => Original::Opaque,
        Ok(bytes) => String::from_utf8(bytes).map_or(Original::Opaque, Original::Text),
    }
}

fn compare(before: &Original, after: &str, max_lines: usize) -> Option<FileDiff> {
    if after.len() > MAX_JOURNAL_BYTES {
        return None;
    }
    match before {
        Original::Missing => Some(diff_lines("", after, max_lines)),
        Original::Text(text) => Some(diff_lines(text, after, max_lines)),
        Original::Opaque => None,
    }
}

/// How a file differs from what it held at first. `None` when it is the same.
pub fn change_since(original: &Original, path: &Path, max_lines: usize) -> Option<serde_json::Value> {
    let now = read_original(path);
    if now == *original && now != Original::Opaque {
        return None;
    }
    let status = match (original, &now) {
        (Original::Missing, _) => "added",
        (_, Original::Missing) => "deleted",
        _ => "modified",
    };
    let after = match &now {
        Original::Text(text) => Some(text.as_str()),
        Original::Missing => Some(""),
        Original::Opaque => None,
    };
    let diff = after.and_then(|text| compare(original, text, max_lines));
    Some(json!({ "status": status, "diff": diff }))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

pub fn make_artifact(path: &Path, bytes: &[u8]) -> Artifact {
    Artifact {
        id: format!("art-{}", short_id()),
        name: path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "artifact".to_string()),
        kind: guess_kind(&path.to_string_lossy()),
        path: path.to_string_lossy().to_string(),
        bytes: bytes.len() as u64,
        sha256: Some(sha256_hex(bytes)),
        created_at: Utc::now(),
    }
}


/// The first heading-like line (`# Title`, `//! docs`, `"""doc`) of a
/// text file, searched in its first few non-empty lines.
fn first_heading(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_string_lossy().to_lowercase();
    if !matches!(
        ext.as_str(),
        "md" | "markdown"
            | "txt"
            | "rs"
            | "py"
            | "js"
            | "jsx"
            | "ts"
            | "tsx"
            | "go"
            | "java"
            | "c"
            | "h"
            | "cpp"
            | "hpp"
            | "cs"
            | "rb"
            | "toml"
            | "yaml"
            | "yml"
            | "json"
            | "sh"
    ) {
        return None;
    }
    use std::io::Read;
    let mut buf = vec![0u8; 4096];
    let mut file = std::fs::File::open(path).ok()?;
    let n = file.read(&mut buf).ok()?;
    buf.truncate(n);
    let text = String::from_utf8_lossy(&buf);
    let triple_quote = "\u{22}\u{22}\u{22}";
    let mut seen = 0usize;
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        seen += 1;
        if seen > 5 {
            break;
        }
        let stripped = t
            .strip_prefix("# ")
            .or_else(|| t.strip_prefix("//!"))
            .or_else(|| t.strip_prefix("///"))
            .or_else(|| t.strip_prefix(triple_quote));
        if let Some(s) = stripped {
            let s = s.trim().trim_end_matches('#').trim();
            if !s.is_empty() {
                return Some(s.chars().take(90).collect());
            }
        }
    }
    None
}

pub fn guess_kind(name: &str) -> String {
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "pdf" => "pdf",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico" => "image",
        "rs" | "py" | "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" | "go" | "java" | "c" | "h"
        | "cpp" | "hpp" | "sh" | "json" | "toml" | "yaml" | "yml" | "html" | "css" | "sql" => "code",
        "md" | "txt" | "doc" | "docx" | "odt" | "rtf" | "tex" => "document",
        "csv" | "tsv" | "xls" | "xlsx" | "ods" => "spreadsheet",
        "zip" | "tar" | "gz" | "tgz" | "7z" | "rar" => "archive",
        "" => "file",
        other => other,
    }
    .to_string()
}

/// Turn an arbitrary suggested file name into a safe single path component.
pub fn sanitize_filename(name: &str, fallback: &str) -> String {
    // Strip any directory components first so "../../etc/passwd" becomes "passwd".
    let base = name
        .rsplit(|c| c == '/' || c == '\\')
        .next()
        .unwrap_or(name);
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c| c == '.' || c == '_' || c == '-');
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.chars().take(120).collect()
    }
}

/// Human readable byte size.
fn copy_tree(from: &Path, to: &Path) -> ComputerResult<()> {
    let meta = std::fs::symlink_metadata(from).map_err(|e| ComputerError::File(format!("cannot read {}: {e}", from.display())))?;
    if meta.file_type().is_symlink() {
        return Err(ComputerError::File(format!("{} is a link; links are not copied", from.display())));
    }
    if meta.is_dir() {
        std::fs::create_dir_all(to).map_err(|e| ComputerError::File(format!("cannot create {}: {e}", to.display())))?;
        let entries = std::fs::read_dir(from).map_err(|e| ComputerError::File(format!("cannot list {}: {e}", from.display())))?;
        for entry in entries.flatten() {
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent).map_err(|e| ComputerError::File(format!("cannot create {}: {e}", parent.display())))?;
        }
        std::fs::copy(from, to).map(|_| ()).map_err(|e| ComputerError::File(format!("cannot copy {}: {e}", from.display())))
    }
}

fn remove_tree(path: &Path) -> ComputerResult<()> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| ComputerError::File(e.to_string()))?;
    let done = if meta.is_dir() && !meta.file_type().is_symlink() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    done.map_err(|e| ComputerError::File(format!("cannot remove {}: {e}", path.display())))
}

pub fn human_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

pub fn list_files_result(files: &[FileEntry]) -> ActionResult {
    let mut out = ActionResult::ok(format!("{} entries in the workspace", files.len()));
    out.data = serde_json::json!({ "files": files });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_read_and_list_are_workspace_scoped() {
        let dir = tempfile::tempdir().unwrap();
        let adapter = FileAdapter::new(dir.path().join("ws")).unwrap();
        let artifact = adapter.write_file("notes/plan.md", "# Plan\nHello", false).unwrap();
        assert_eq!(artifact.kind, "document");
        assert!(artifact.path.ends_with("notes/plan.md"));
        let (text, _) = adapter.read_file("notes/plan.md", false).unwrap();
        assert_eq!(text, "# Plan\nHello");
        let files = adapter.list_files().unwrap();
        assert!(files.iter().any(|f| f.path == "notes/plan.md"));
        assert!(adapter.read_file("../escape.txt", false).is_err());
        assert!(adapter.write_file("/tmp/outside.txt", "x", false).is_err());
    }

    #[test]
    fn download_names_are_sanitized() {
        assert_eq!(sanitize_filename("../../etc/passwd", "download.bin"), "passwd");
        assert_eq!(sanitize_filename("my report (final).pdf", "download.bin"), "my_report__final_.pdf");
        assert_eq!(sanitize_filename("...", "download.bin"), "download.bin");
    }

    #[test]
    fn kinds_are_guessed() {
        assert_eq!(guess_kind("a.pdf"), "pdf");
        assert_eq!(guess_kind("a.PNG"), "image");
        assert_eq!(guess_kind("main.rs"), "code");
        assert_eq!(guess_kind("sheet.csv"), "spreadsheet");
    }

    fn adapter() -> (tempfile::TempDir, FileAdapter) {
        let dir = tempfile::tempdir().unwrap();
        let files = FileAdapter::new(dir.path().join("ws")).unwrap();
        (dir, files)
    }

    #[test]
    fn an_edit_changes_one_place_and_shows_it() {
        let (_dir, files) = adapter();
        files.write_file("src/a.rs", "let a = 1;\nlet b = 1;\n", false).unwrap();
        let result = files.edit_step("src/a.rs", "let b = 1;", "let b = 2;", false).unwrap();
        assert!(result.mutated && result.artifact.is_some());
        assert_eq!(result.summary, "Edited src/a.rs (+1 -1)");
        assert_eq!(result.data["diff"]["added"], 1);
        assert_eq!(files.read_file("src/a.rs", false).unwrap().0, "let a = 1;\nlet b = 2;\n");
        for (old, new, problem) in [
            ("= ", "== ", "occurs 2 times"),
            ("let c", "let d", "is not in src/a.rs"),
            ("", "x", "is empty"),
            ("let a", "let a", "the same"),
        ] {
            let error = files.edit_step("src/a.rs", old, new, false).unwrap_err().to_string();
            assert!(error.contains(problem), "{error}");
        }
        assert_eq!(files.read_file("src/a.rs", false).unwrap().0, "let a = 1;\nlet b = 2;\n");
        assert!(files.edit_step("../a.rs", "a", "b", false).is_err());
    }

    #[test]
    fn an_edit_keeps_windows_line_breaks() {
        let (_dir, files) = adapter();
        files.write_file("a.txt", "one\r\ntwo\r\nthree\r\n", false).unwrap();
        files.edit_step("a.txt", "one\ntwo", "one\n1.5\ntwo", false).unwrap();
        assert_eq!(files.read_file("a.txt", false).unwrap().0, "one\r\n1.5\r\ntwo\r\nthree\r\n");
    }

    #[test]
    fn the_journal_keeps_the_first_version_only() {
        let (_dir, files) = adapter();
        std::fs::write(files.workspace().join("old.txt"), "original\n").unwrap();
        // The agent and the owner hold different clones.
        let agent = files.clone();
        agent.write_step("old.txt", "second\n", false).unwrap();
        agent.write_step("old.txt", "third\n", false).unwrap();
        agent.write_step("new.txt", "hello\n", false).unwrap();
        let originals = files.originals();
        assert_eq!(originals["old.txt"], Original::Text("original\n".into()));
        assert_eq!(originals["new.txt"], Original::Missing);
        let old = files.workspace().join("old.txt");
        let change = change_since(&originals["old.txt"], &old, 50).unwrap();
        assert_eq!((&change["status"], &change["diff"]["removed"]), (&json!("modified"), &json!(1)));
        std::fs::write(&old, "original\n").unwrap();
        assert!(change_since(&originals["old.txt"], &old, 50).is_none(), "nothing left to show");
        std::fs::remove_file(&old).unwrap();
        assert_eq!(change_since(&originals["old.txt"], &old, 50).unwrap()["status"], "deleted");
    }

    #[test]
    fn search_finds_text_and_skips_what_is_not_the_users() {
        let (_dir, files) = adapter();
        for (path, text) in [
            ("src/login.rs", "fn main() {}\nfn check_Login() {}\n"),
            ("node_modules/x/index.js", "check_login"),
            ("inner/.teachflow/chrome-profile/Cookies", "check_login"),
        ] {
            files.write_file(path, text, false).unwrap();
        }
        let found = |query: &str, path: Option<&str>| {
            let data = files.search(query, path, false).unwrap().data;
            serde_json::from_value::<Vec<SearchHit>>(data["hits"].clone())
                .unwrap()
                .into_iter()
                .map(|h| format!("{}:{}", h.path, h.line))
                .collect::<Vec<_>>()
        };
        assert_eq!(found("check_login", None), ["src/login.rs:2"]);
        assert_eq!(found("Check_login", None), Vec::<String>::new());
        assert_eq!(found("fn \\w+\\(\\)", Some("src")), ["src/login.rs:1", "src/login.rs:2"]);
        assert!(files.search("x", Some("../"), false).is_err());
        assert!(files.search(" ", None, false).is_err());
    }

    #[test]
    fn the_state_folder_stays_out_of_git() {
        let (_dir, files) = adapter();
        let state = files.state_dir().unwrap();
        assert_eq!(std::fs::read_to_string(state.join(".gitignore")).unwrap(), "*\n");
    }

    #[test]
    fn workspace_map_shows_headings_and_skips_hidden() {
        let (_dir, files) = adapter();
        std::fs::create_dir_all(files.workspace().join("src")).unwrap();
        std::fs::write(files.workspace().join("README.md"), "# My Project\n\nDocs.\n").unwrap();
        std::fs::write(
            files.workspace().join("src").join("main.rs"),
            "//! The app entry\nfn main() {}\n",
        )
        .unwrap();
        std::fs::write(files.workspace().join("data.bin"), [0u8, 159, 146, 150]).unwrap();
        std::fs::create_dir_all(files.workspace().join(".git")).unwrap();
        std::fs::write(files.workspace().join(".git").join("config"), "secret\n").unwrap();
        let map = files.workspace_map();
        assert!(map.contains("README.md"), "{map}");
        assert!(map.contains("My Project"), "{map}");
        assert!(map.contains("src/main.rs"), "{map}");
        assert!(map.contains("The app entry"), "{map}");
        assert!(!map.contains(".git/config"), "{map}");
        assert!(map.len() <= 6500, "{}", map.len());
    }
}

//! Workspace file adapter — every path is resolved through the core path
//! safety layer (workspace scoping, `..` rejection, symlink-escape rejection).

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use teachflow_core::computer::{ComputerError, ComputerResult};
use teachflow_core::permissions::{resolve_workspace_path, WorkspacePath};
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

#[derive(Debug, Clone)]
pub struct FileAdapter {
    workspace: PathBuf,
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
        })
    }

    pub fn workspace(&self) -> &Path {
        &self.workspace
    }

    pub fn state_dir(&self) -> ComputerResult<PathBuf> {
        let dir = self.workspace.join(".teachflow");
        std::fs::create_dir_all(&dir)
            .map_err(|e| ComputerError::Workspace(format!("cannot create state dir: {e}")))?;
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
        std::fs::write(&path, content.as_bytes())
            .map_err(|e| ComputerError::File(format!("write failed: {e}")))?;
        Ok(make_artifact(&path, content.as_bytes()))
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
}

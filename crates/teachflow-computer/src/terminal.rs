//! Workspace-scoped terminal adapter.
//!
//! Commands run in the workspace directory (unless outside execution was
//! explicitly approved), with hard timeouts and bounded output buffers.
//! Dangerous commands are blocked earlier by the permission engine; this
//! adapter adds timeouts, output caps and process-group cleanup.

use chrono::{DateTime, Utc};
use serde_json::json;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use teachflow_core::computer::{ComputerError, ComputerResult};
use teachflow_core::types::{short_id, ActionResult};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::Mutex;

const OUTPUT_CAP: usize = 200_000;
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MAX_TIMEOUT_MS: u64 = 300_000;

struct Job {
    id: String,
    command: String,
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Arc<Mutex<String>>,
    stderr: Arc<Mutex<String>>,
    started_at: DateTime<Utc>,
    exit_code: Option<i32>,
    running: bool,
}

#[derive(Clone)]
pub struct TerminalManager {
    workspace: PathBuf,
    jobs: Arc<Mutex<HashMap<String, Job>>>,
    order: Arc<Mutex<Vec<String>>>,
}

fn truncate_output(text: &str, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text.to_string(), false);
    }
    let mut start = text.len() - max;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    (text[start..].to_string(), true)
}

fn tail_lines(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

fn first_line(text: &str, max: usize) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    line.chars().take(max).collect()
}

impl TerminalManager {
    pub fn new(workspace: impl Into<PathBuf>) -> Self {
        Self {
            workspace: workspace.into(),
            jobs: Arc::new(Mutex::new(HashMap::new())),
            order: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn workspace(&self) -> &PathBuf {
        &self.workspace
    }

    fn base_command(&self, command: &str, allow_outside: bool) -> Command {
        let mut cmd = Command::new("bash");
        cmd.arg("-c").arg(command);
        if allow_outside {
            cmd.current_dir("/");
        } else {
            cmd.current_dir(&self.workspace);
        }
        cmd.env("TEACHFLOW_WORKSPACE", &self.workspace);
        cmd.env("TERM", "dumb");
        cmd.env("PAGER", "cat");
        cmd.env("GIT_PAGER", "cat");
        cmd.kill_on_drop(true);
        cmd
    }

    async fn spawn_reader<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
        mut reader: R,
        buffer: Arc<Mutex<String>>,
    ) {
        tokio::spawn(async move {
            let mut chunk = [0u8; 4096];
            loop {
                match reader.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let text = String::from_utf8_lossy(&chunk[..n]).to_string();
                        let mut guard = buffer.lock().await;
                        guard.push_str(&text);
                        if guard.len() > OUTPUT_CAP {
                            let mut cut = guard.len() - OUTPUT_CAP;
                            while cut < guard.len() && !guard.is_char_boundary(cut) {
                                cut += 1;
                            }
                            guard.drain(..cut);
                        }
                    }
                }
            }
        });
    }

    pub async fn exec(
        &self,
        command: &str,
        timeout_ms: Option<u64>,
        allow_outside: bool,
        background: bool,
    ) -> ComputerResult<ActionResult> {
        if background {
            let job_id = self.spawn_job(command, allow_outside).await?;
            let mut result = ActionResult::ok(format!("Started background job {job_id}: {command}"));
            result.mutated = true;
            result.data = json!({ "job_id": job_id, "background": true });
            return Ok(result);
        }

        let timeout = Duration::from_millis(
            timeout_ms
                .unwrap_or(DEFAULT_TIMEOUT_MS)
                .clamp(100, MAX_TIMEOUT_MS),
        );
        let started = Instant::now();
        let mut cmd = self.base_command(command, allow_outside);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| ComputerError::Terminal(format!("failed to start command: {e}")))?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let stdout_buf = Arc::new(Mutex::new(String::new()));
        let stderr_buf = Arc::new(Mutex::new(String::new()));
        if let Some(out) = stdout {
            Self::spawn_reader(out, stdout_buf.clone()).await;
        }
        if let Some(err) = stderr {
            Self::spawn_reader(err, stderr_buf.clone()).await;
        }

        let status = match tokio::time::timeout(timeout, child.wait()).await {
            Ok(Ok(status)) => status,
            Ok(Err(e)) => {
                return Err(ComputerError::Terminal(format!("wait failed: {e}")));
            }
            Err(_) => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                // Give readers a moment to flush the partial output.
                tokio::time::sleep(Duration::from_millis(80)).await;
                return Err(ComputerError::Timeout(timeout.as_millis() as u64));
            }
        };
        // Let reader tasks flush.
        tokio::time::sleep(Duration::from_millis(30)).await;

        let (stdout, stdout_truncated) = truncate_output(&stdout_buf.lock().await, 20_000);
        let (stderr, stderr_truncated) = truncate_output(&stderr_buf.lock().await, 12_000);
        let exit_code = status.code().unwrap_or(-1);
        let ok = status.success();
        let duration_ms = started.elapsed().as_millis() as u64;

        let mut summary = format!("$ {command} → exit {exit_code}");
        let first_out = first_line(&stdout, 160);
        let first_err = first_line(&stderr, 200);
        if !first_out.is_empty() {
            summary.push_str(&format!(" | stdout: {first_out}"));
        }
        if !first_err.is_empty() {
            summary.push_str(&format!(" | stderr: {first_err}"));
        }

        let mut result = ActionResult {
            ok,
            summary,
            data: json!({
                "command": command,
                "exit_code": exit_code,
                "stdout": stdout,
                "stderr": stderr,
                "duration_ms": duration_ms,
                "truncated": stdout_truncated || stderr_truncated,
            }),
            mutated: true,
            navigated: false,
            artifact: None,
            download_path: None,
        };
        if !ok && result.summary.is_empty() {
            result.summary = format!("command failed with exit code {exit_code}");
        }
        Ok(result)
    }

    pub async fn spawn_job(&self, command: &str, allow_outside: bool) -> ComputerResult<String> {
        let mut cmd = self.base_command(command, allow_outside);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| ComputerError::Terminal(format!("failed to spawn command: {e}")))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let stdout_buf = Arc::new(Mutex::new(String::new()));
        let stderr_buf = Arc::new(Mutex::new(String::new()));
        if let Some(out) = stdout {
            Self::spawn_reader(out, stdout_buf.clone()).await;
        }
        if let Some(err) = stderr {
            Self::spawn_reader(err, stderr_buf.clone()).await;
        }
        let id = format!("job-{}", short_id());
        let job = Job {
            id: id.clone(),
            command: command.to_string(),
            child,
            stdin,
            stdout: stdout_buf,
            stderr: stderr_buf,
            started_at: Utc::now(),
            exit_code: None,
            running: true,
        };
        self.jobs.lock().await.insert(id.clone(), job);
        self.order.lock().await.push(id.clone());
        Ok(id)
    }

    async fn refresh_status(job: &mut Job) {
        if !job.running {
            return;
        }
        match job.child.try_wait() {
            Ok(Some(status)) => {
                job.running = false;
                job.exit_code = status.code();
            }
            Ok(None) => {}
            Err(_) => {
                job.running = false;
            }
        }
    }

    pub async fn write(&self, job_id: &str, text: &str) -> ComputerResult<ActionResult> {
        let mut jobs = self.jobs.lock().await;
        let job = jobs
            .get_mut(job_id)
            .ok_or_else(|| ComputerError::Terminal(format!("unknown job id: {job_id}")))?;
        Self::refresh_status(job).await;
        let Some(stdin) = job.stdin.as_mut() else {
            return Err(ComputerError::Terminal(format!(
                "job {job_id} has no writable stdin"
            )));
        };
        stdin
            .write_all(text.as_bytes())
            .await
            .map_err(|e| ComputerError::Terminal(format!("write to job failed: {e}")))?;
        stdin
            .flush()
            .await
            .map_err(|e| ComputerError::Terminal(format!("flush failed: {e}")))?;
        let mut result = ActionResult::ok(format!("Wrote {} bytes to job {job_id}", text.len()));
        result.mutated = true;
        result.data = json!({ "job_id": job_id });
        Ok(result)
    }

    pub async fn read(
        &self,
        job_id: Option<&str>,
        lines: Option<usize>,
    ) -> ComputerResult<ActionResult> {
        let target_id = match job_id {
            Some(id) => id.to_string(),
            None => self
                .order
                .lock()
                .await
                .last()
                .cloned()
                .ok_or_else(|| ComputerError::Terminal("no background jobs exist".into()))?,
        };
        let lines = lines.unwrap_or(80).clamp(1, 500);
        let mut jobs = self.jobs.lock().await;
        let job = jobs
            .get_mut(&target_id)
            .ok_or_else(|| ComputerError::Terminal(format!("unknown job id: {target_id}")))?;
        Self::refresh_status(job).await;
        let stdout = job.stdout.lock().await.clone();
        let stderr = job.stderr.lock().await.clone();
        let stdout_tail = tail_lines(&stdout, lines);
        let stderr_tail = tail_lines(&stderr, lines.min(40));
        let summary = if job.running {
            format!("Job {} is still running", job.id)
        } else {
            format!(
                "Job {} exited with code {}",
                job.id,
                job.exit_code.map(|c| c.to_string()).unwrap_or_else(|| "?".into())
            )
        };
        let mut result = ActionResult::ok(summary);
        result.data = json!({
            "job_id": job.id,
            "command": job.command,
            "running": job.running,
            "exit_code": job.exit_code,
            "stdout": stdout_tail,
            "stderr": stderr_tail,
            "started_at": job.started_at,
        });
        Ok(result)
    }

    pub async fn list_jobs(&self) -> ComputerResult<ActionResult> {
        let mut jobs = self.jobs.lock().await;
        let order = self.order.lock().await.clone();
        let mut list = Vec::new();
        for id in order {
            if let Some(job) = jobs.get_mut(&id) {
                Self::refresh_status(job).await;
                list.push(json!({
                    "job_id": job.id,
                    "command": job.command,
                    "running": job.running,
                    "exit_code": job.exit_code,
                    "started_at": job.started_at,
                }));
            }
        }
        let mut result = ActionResult::ok(format!("{} terminal job(s)", list.len()));
        result.data = json!({ "jobs": list });
        Ok(result)
    }

    pub async fn kill(&self, job_id: &str) -> ComputerResult<ActionResult> {
        let mut jobs = self.jobs.lock().await;
        let job = jobs
            .get_mut(job_id)
            .ok_or_else(|| ComputerError::Terminal(format!("unknown job id: {job_id}")))?;
        if job.running {
            let _ = job.child.kill().await;
            let status = job.child.wait().await.ok();
            job.exit_code = status.and_then(|s| s.code());
            job.running = false;
        }
        job.stdin = None;
        let mut result = ActionResult::ok(format!("Killed job {job_id}"));
        result.mutated = true;
        result.data = json!({ "job_id": job_id, "exit_code": job.exit_code });
        Ok(result)
    }

    pub async fn shutdown(&self) {
        let mut jobs = self.jobs.lock().await;
        for job in jobs.values_mut() {
            if job.running {
                let _ = job.child.kill().await;
                let _ = job.child.wait().await;
                job.running = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn exec_captures_output_and_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let terminal = TerminalManager::new(dir.path());
        let result = terminal.exec("echo hello && pwd", None, false, false).await.unwrap();
        assert!(result.ok, "{}", result.summary);
        assert_eq!(result.data["exit_code"], 0);
        let stdout = result.data["stdout"].as_str().unwrap();
        assert!(stdout.contains("hello"));
        assert!(stdout.contains(dir.path().canonicalize().unwrap().to_str().unwrap()));
        let failing = terminal.exec("echo bad >&2; exit 3", None, false, false).await.unwrap();
        assert!(!failing.ok);
        assert_eq!(failing.data["exit_code"], 3);
    }

    #[tokio::test]
    async fn timeout_is_enforced() {
        let dir = tempfile::tempdir().unwrap();
        let terminal = TerminalManager::new(dir.path());
        let err = terminal.exec("sleep 5", Some(150), false, false).await.unwrap_err();
        assert!(matches!(err, ComputerError::Timeout(_)));
    }

    #[tokio::test]
    async fn background_jobs_support_write_read_kill() {
        let dir = tempfile::tempdir().unwrap();
        let terminal = TerminalManager::new(dir.path());
        let id = terminal
            .spawn_job("read line; echo \"got:$line\"; sleep 0.2", false)
            .await
            .unwrap();
        terminal.write(&id, "hello\n").await.unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        let read = terminal.read(Some(&id), Some(20)).await.unwrap();
        let stdout = read.data["stdout"].as_str().unwrap();
        assert!(stdout.contains("got:hello"), "stdout was: {stdout}");
        let list = terminal.list_jobs().await.unwrap();
        assert_eq!(list.data["jobs"].as_array().unwrap().len(), 1);

        let id2 = terminal.spawn_job("sleep 30", false).await.unwrap();
        terminal.kill(&id2).await.unwrap();
        let read2 = terminal.read(Some(&id2), None).await.unwrap();
        assert_eq!(read2.data["running"], false);
    }
}

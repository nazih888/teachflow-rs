//! The Canvas: Teachflow's persistent, writable memory for a workspace.
//!
//! A single Markdown file — `<workspace>/.teachflow/canvas.md` — that the
//! engine reads back before planning and deciding (a bounded excerpt joins
//! every analysis and decision prompt), and writes a short lesson to after
//! each run: the goal, the plan that was followed, and how it ended. Over
//! tasks, the canvas becomes a growing, workspace-specific memory — this
//! project's quirks, the pages that work, the approaches that failed —
//! written by Teachflow itself, in the open. The operator can read, edit
//! or delete the file at any time; deleting it simply starts the memory
//! fresh. Nothing about it is hidden from the person who owns the
//! workspace.

use chrono::Utc;
use std::path::{Path, PathBuf};

const HEADER: &str = "# Canvas — lessons Teachflow learned in this workspace\n\
\n\
Teachflow writes a short lesson here after each task and reads this file \
back before planning the next one. Safe to read, edit or delete — \
Teachflow will simply start fresh.\n";

/// The file is kept near this size; older lessons roll off the top.
const MAX_FILE_CHARS: usize = 48_000;

pub fn canvas_path(state_dir: &Path) -> PathBuf {
    state_dir.join("canvas.md")
}

/// The most recent canvas text that fits `max_chars`, ready to join a
/// prompt. `None` when there is no canvas yet or it is empty.
pub fn load_excerpt_from(state_dir: Option<&Path>, max_chars: usize) -> Option<String> {
    let dir = state_dir?;
    let text = std::fs::read_to_string(canvas_path(dir)).ok()?;
    let text = text.trim().to_string();
    if text.is_empty() {
        return None;
    }
    let total = text.chars().count();
    if total <= max_chars {
        return Some(text);
    }
    let tail: String = text.chars().skip(total - max_chars).collect();
    let tail = tail
        .lines()
        .skip(1)
        .collect::<Vec<_>>()
        .join("\n");
    Some(format!("…(earlier canvas lessons omitted)\n{tail}"))
}

/// Append one lesson entry: when, how the task ended, its goal, the plan
/// that was followed and a closing note (final message or error).
pub fn record_lesson(state_dir: &Path, goal: &str, outcome: &str, steps: &[String], note: &str) {
    if std::fs::create_dir_all(state_dir).is_err() {
        return;
    }
    let path = canvas_path(state_dir);
    let mut text = std::fs::read_to_string(&path).unwrap_or_else(|_| HEADER.to_string());
    if text.trim().is_empty() {
        text = HEADER.to_string();
    }
    let when = Utc::now().format("%Y-%m-%d %H:%M UTC");
    let plan = if steps.is_empty() {
        "(no plan recorded)".to_string()
    } else {
        clip(&steps.join(" → "), 300)
    };
    let entry = format!(
        "\n## {when} — {outcome}\n- Goal: {}\n- Plan: {}\n- Note: {}\n",
        clip(&one_line(goal), 180),
        plan,
        clip(&one_line(note), 300)
    );
    text.push_str(&entry);
    if text.chars().count() > MAX_FILE_CHARS {
        let header_end = text.find("\n## ").map(|i| i + 1).unwrap_or(0);
        let header = text[..header_end].to_string();
        let keep = MAX_FILE_CHARS.saturating_sub(header.chars().count());
        let total = text.chars().count();
        let tail: String = text.chars().skip(total.saturating_sub(keep)).collect();
        text = format!("{header}{tail}");
    }
    let _ = std::fs::write(&path, text);
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lessons_accumulate_and_the_excerpt_caps_them() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load_excerpt_from(Some(dir.path()), 1000).is_none());
        record_lesson(
            dir.path(),
            "Find monitors",
            "completed",
            &["Open shop".into(), "Compare three".into()],
            "USB-C matters most",
        );
        record_lesson(dir.path(), "Fix login", "failed", &[], "session expired twice");
        let excerpt = load_excerpt_from(Some(dir.path()), 1000).unwrap();
        assert!(excerpt.contains("Find monitors"), "{excerpt}");
        assert!(excerpt.contains("session expired twice"), "{excerpt}");
        let small = load_excerpt_from(Some(dir.path()), 120).unwrap();
        assert!(small.chars().count() <= 160, "len {}", small.chars().count());
        assert!(small.contains("session expired"), "{small}");
    }

    #[test]
    fn the_canvas_file_stays_bounded_over_many_tasks() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..80 {
            record_lesson(
                dir.path(),
                &format!("goal number {i}"),
                "completed",
                &["a step".into()],
                &"x".repeat(400),
            );
        }
        let text = std::fs::read_to_string(canvas_path(dir.path())).unwrap();
        assert!(text.chars().count() <= MAX_FILE_CHARS + 700, "{}", text.chars().count());
        assert!(text.contains("goal number 79"), "newest lesson survives");
    }
}

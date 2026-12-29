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

pub(crate) const HEADER: &str = "# Canvas — lessons Teachflow learned in this workspace\n\
\n\
Teachflow writes a short lesson here after each task and reads this file \
back before planning the next one. Safe to read, edit or delete — \
Teachflow will simply start fresh.\n";

/// The file is kept near this size; older lessons roll off the top.
pub(crate) const MAX_FILE_CHARS: usize = 48_000;
/// Teachflow's drive, woven into every prompt and every skill it writes:
/// finish completely and verifiably, in the fewest reliable steps, reusing
/// what it has already learned — and whenever a step has no effect, change
/// approach instead of repeating it. Quality and speed are not extras;
/// they are how the next attempt gets better than the last.
pub fn drive_block() -> &'static str {
    "DRIVE — be thirsty: reach the goal completely, and prove it with evidence before saying done. Prefer the fewest reliable steps: search boxes, shortcuts and direct addresses beat long click trails; batch independent reads. Reuse the Canvas lessons and skills above before inventing a new way. If a click or step has no effect, change approach — never repeat the same thing and hope. Quality first, speed second, shortcuts never at the cost of either. Look for better skills and technology as you work — the kernel scouts the workspace, remembers every new technology it finds, and prioritizes matching skills. Think in probabilities: keep several candidate ways alive with rough chances, let each observation raise or lower them, and verify to collapse to one — never bet everything on the first guess. When something unexpected happens, note the lesson so it is never paid for twice."
}


pub fn canvas_path(state_dir: &Path) -> PathBuf {
    state_dir.join("canvas.md")
}
/// Write a file atomically: sibling temp file, then rename over the
/// target. A crash mid-write leaves the previous version intact — the
/// learning kernel relies on this so memory can never be half-written.
pub(crate) fn atomic_write(path: &Path, content: &str) -> std::io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let tmp = dir.join(format!(
        ".{name}.tmp-{}-{}",
        std::process::id(),
        TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&tmp, content)?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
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
        "\n## {when} — {outcome}\n- Goal: {}\n- Plan ({} steps): {}\n- Note: {}\n",
        clip(&one_line(goal), 180),
        steps.len(),
        plan,
        clip(&one_line(note), 300)
    );
    text.push_str(&entry);
    if text.chars().count() > MAX_FILE_CHARS {
        text = consolidate(&text);
    }
    if text.chars().count() > MAX_FILE_CHARS {
        // Still too big (one giant entry): fall back to keeping the tail.
        let header_end = text.find("\n## ").map(|i| i + 1).unwrap_or(0);
        let header = text[..header_end].to_string();
        let keep = MAX_FILE_CHARS.saturating_sub(header.chars().count());
        let total = text.chars().count();
        let tail: String = text.chars().skip(total.saturating_sub(keep)).collect();
        text = format!("{header}{tail}");
    }
    let _ = atomic_write(&path, &text);
}


/// Memory consolidation: when the canvas grows past its cap, distill the
/// repeated notes into a "standing lessons" section (most frequent
/// first, like a memory that keeps what recurs) and keep only the recent
/// entries word-for-word. Deterministic — no model involved.
pub(crate) fn consolidate(text: &str) -> String {
    let header_end = text.find("\n## ").map(|i| i + 1).unwrap_or(0);
    let header = &text[..header_end];
    #[derive(Default)]
    struct Stats {
        seen: usize,
        succeeded: usize,
        failed: usize,
        last: usize,
    }
    let mut stats: std::collections::HashMap<String, Stats> = std::collections::HashMap::new();
    let mut idx = 0usize;
    // Outcome of the entry currently being read, from its heading
    // ("## 2026-… — completed"). Unknown/stopped headings are neutral
    // evidence: they count as seen, but move neither posterior.
    let mut outcome_success = true;
    let mut outcome_known = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("## ") {
            if trimmed.contains("completed") {
                outcome_success = true;
                outcome_known = true;
            } else if trimmed.contains("failed") {
                outcome_success = false;
                outcome_known = true;
            } else {
                outcome_known = false;
            }
        } else if let Some(note) = trimmed.strip_prefix("- Note:") {
            let note = note.trim();
            if !note.is_empty() {
                let e = stats.entry(note.to_string()).or_default();
                e.seen += 1;
                if outcome_known {
                    if outcome_success {
                        e.succeeded += 1;
                    } else {
                        e.failed += 1;
                    }
                }
                e.last = idx;
            }
        }
        idx += 1;
    }
    // Probabilistic ranking: every recurring note carries a
    // Beta-posterior reliability (Laplace-smoothed success rate:
    // (successes + 1) / (successes + failures + 2)) and is ranked by
    // reliability × log-evidence. A lesson proven 20 times at ~90%
    // outranks one seen once at 50% — and a lesson that keeps failing
    // sinks toward the bottom however often it was seen.
    let reliability = |s: &Stats| -> f64 {
        (s.succeeded as f64 + 1.0) / (s.succeeded as f64 + s.failed as f64 + 2.0)
    };
    let score = |s: &Stats| -> f64 { reliability(s) * (s.seen as f64).ln_1p() };
    let mut notes: Vec<(String, Stats)> = stats.into_iter().collect();
    notes.sort_by(|a, b| {
        score(&b.1)
            .partial_cmp(&score(&a.1))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(b.1.last.cmp(&a.1.last))
    });
    notes.truncate(20);
    let mut standing =
        String::from("\n## Standing lessons (consolidated from repeated experience)\n");
    for (note, s) in &notes {
        let pct = (reliability(s) * 100.0).round() as i64;
        standing.push_str(&format!(
            "- {note} (seen {}×, reliability ~{pct}%)\n",
            s.seen
        ));
    }
    let total = text.chars().count();
    let tail: String = text.chars().skip(total.saturating_sub(12_000)).collect();
    let tail = match tail.find("\n## ") {
        Some(i) => &tail[i + 1..],
        None => &tail[..],
    };
    format!("{header}{standing}\n{tail}")
}

/// Growth step: turn a finished task into a reusable skill under
/// `~/.teachflow/skills/auto-<slug>/` — Teachflow writing its own future
/// instructions from experience. One draft per distinct goal; an existing
/// auto-skill is never overwritten (the user may have edited it), and the
/// draft links to the closest existing skill so it joins the network.
/// Returns the created folder, if any.
pub fn draft_skill(
    home: &Path,
    goal: &str,
    outcome: &str,
    steps: &[String],
    note: &str,
) -> Option<PathBuf> {
    let slug = slugify(goal)?;
    let dir = crate::skills::skills_dir(home).join(format!("auto-{slug}"));
    if dir.exists() {
        return None;
    }
    std::fs::create_dir_all(&dir).ok()?;
    let existing = crate::skills::load(home);
    let link = crate::skills::relevant(&existing, goal)
        .first()
        .map(|s| s.id.clone());
    let goal_one = one_line(goal);
    let mut body = format!(
        "---\nname: Auto — {}\ndescription: Learned from a finished Teachflow task ({}): {}. Use when a similar goal appears.\n",
        clip(&goal_one, 60),
        outcome,
        clip(&goal_one, 140)
    );
    if let Some(link) = &link {
        body.push_str(&format!("links: {link}\n"));
    }
    body.push_str("---\n\n");
    let heading = if outcome == "completed" {
        "What worked (the plan, in order)"
    } else {
        "What was tried (the task did not finish — a lesson in what to avoid or change, not a recipe)"
    };
    body.push_str(&format!(
        "Learned {} from a task that ended as: {}.\n\nGoal was: {}\n\n{heading}:\n",
        Utc::now().format("%Y-%m-%d"),
        outcome,
        goal_one
    ));
    if steps.is_empty() {
        body.push_str("- (no plan recorded)\n");
    } else {
        for (i, s) in steps.iter().enumerate() {
            body.push_str(&format!("{}. {}\n", i + 1, one_line(s)));
        }
    }
    let note_one = one_line(note);
    if !note_one.is_empty() {
        body.push_str(&format!("\nLesson note: {}\n", clip(&note_one, 300)));
    }
    body.push_str(
        "\n## Thirst — faster and better next time\n- Fewest reliable steps: prefer search boxes, shortcuts and direct addresses over long click trails; batch independent reads instead of one-by-one.\n- Verify with evidence before saying done; if a step had no effect, change approach instead of repeating it.\n- Reuse this skill and the Canvas standing lessons before inventing a new way; improve this skill when you learn something better.\n\nReuse this approach where it fits the current files and pages — it is experience distilled from one task, not a fixed script. Teachflow wrote this skill itself; edit or delete it freely.\n",
    );
    atomic_write(&dir.join("SKILL.md"), &body).ok()?;
    Some(dir)
}

fn slugify(goal: &str) -> Option<String> {
    let words: Vec<String> = goal
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() > 2)
        .take(5)
        .map(str::to_string)
        .collect();
    if words.is_empty() {
        return None;
    }
    let mut slug = words.join("-");
    slug.truncate(40);
    let slug = slug.trim_end_matches('-').to_string();
    (!slug.is_empty()).then_some(slug)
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
    fn repeated_notes_consolidate_into_standing_lessons() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..140 {
            record_lesson(
                dir.path(),
                &format!("goal number {i}"),
                "failed",
                &["a step".into()],
                &"x".repeat(400),
            );
        }
        record_lesson(
            dir.path(),
            "goal last",
            "completed",
            &["final step".into()],
            "fresh unique note",
        );
        let text = std::fs::read_to_string(canvas_path(dir.path())).unwrap();
        assert!(text.contains("Standing lessons"), "{text}");
        assert!(text.contains("(seen "), "{text}");
        assert!(text.contains("reliability ~"), "{text}");
        assert!(text.contains("fresh unique note"), "{text}");
        assert!(text.chars().count() <= MAX_FILE_CHARS + 700, "{}", text.chars().count());
    }

    #[test]
    fn a_finished_task_grows_a_reusable_skill_once() {
        let home = tempfile::tempdir().unwrap();
        let created = draft_skill(
            home.path(),
            "Compare monitors under $300",
            "completed",
            &["Open shop".into(), "Filter by price".into()],
            "USB-C matters",
        )
        .expect("first draft created");
        let text = std::fs::read_to_string(created.join("SKILL.md")).unwrap();
        assert!(text.contains("Compare monitors"), "{text}");
        assert!(text.contains("Filter by price"), "{text}");
        assert!(draft_skill(
            home.path(),
            "Compare monitors under $300",
            "completed",
            &[],
            ""
        )
        .is_none());
        // A failed task also teaches: it drafts a lesson-skill.
        let failed = draft_skill(
            home.path(),
            "Book train tickets for Friday",
            "failed",
            &["Search trains".into()],
            "the site hid prices behind sign-in",
        )
        .expect("failed-task draft created");
        let failed_text = std::fs::read_to_string(failed.join("SKILL.md")).unwrap();
        assert!(failed_text.contains("did not finish"), "{failed_text}");
        assert!(failed_text.contains("Thirst"), "{failed_text}");
        assert_eq!(crate::skills::load(home.path()).len(), 2);
    }

    #[test]
    fn drive_block_demands_verified_speed() {
        let drive = drive_block();
        assert!(drive.contains("evidence"));
        assert!(drive.contains("fewest reliable steps"));
        assert!(drive.contains("candidate ways alive"));
    }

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

    #[test]
    fn reliability_ranks_proven_lessons_above_lucky_and_failing_ones() {
        // Hand-computed Beta posteriors (Laplace-smoothed):
        //   proven-wins:      8 wins, 0 losses  -> 9/10 = ~90%, score .9*ln(9)  = 1.98
        //   mixed-lesson:     6 wins, 4 losses  -> 7/12 = ~58%, score .58*ln(11) = 1.40
        //   neutral-note:     4 stopped (neutral) -> 1/2 = ~50%, score .5*ln(5)  = 0.80
        //   one-lucky:        1 win             -> 2/3  = ~67%, score .67*ln(2)  = 0.46
        //   frequent-failures: 0 wins, 14 losses -> 1/16 = ~6%,  score .06*ln(15) = 0.17
        // The most-seen lesson (14 failures) must rank LAST.
        let entry = |outcome: &str, note: &str| {
            format!("\n## 2026-01-01 10:00 UTC — {outcome}\n- Goal: g\n- Note: {note}\n")
        };
        let mut text = String::from("# Canvas\n");
        for _ in 0..8 {
            text.push_str(&entry("completed", "proven-wins"));
        }
        for _ in 0..6 {
            text.push_str(&entry("completed", "mixed-lesson"));
        }
        for _ in 0..4 {
            text.push_str(&entry("failed", "mixed-lesson"));
        }
        for _ in 0..4 {
            text.push_str(&entry("stopped", "neutral-note"));
        }
        text.push_str(&entry("completed", "one-lucky"));
        for _ in 0..14 {
            text.push_str(&entry("failed", "frequent-failures"));
        }
        let out = consolidate(&text);
        let pos = |needle: &str| out.find(needle).unwrap_or(usize::MAX);
        assert!(pos("proven-wins") < pos("mixed-lesson"), "{out}");
        assert!(pos("mixed-lesson") < pos("neutral-note"), "{out}");
        assert!(pos("neutral-note") < pos("one-lucky"), "{out}");
        assert!(pos("one-lucky") < pos("frequent-failures"), "{out}");
        assert!(out.contains("proven-wins (seen 8×, reliability ~90%)"), "{out}");
        assert!(out.contains("mixed-lesson (seen 10×, reliability ~58%)"), "{out}");
        assert!(out.contains("neutral-note (seen 4×, reliability ~50%)"), "{out}");
        assert!(out.contains("one-lucky (seen 1×, reliability ~67%)"), "{out}");
        assert!(out.contains("frequent-failures (seen 14×, reliability ~6%)"), "{out}");
    }
}

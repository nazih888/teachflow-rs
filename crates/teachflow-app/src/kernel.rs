//! The Learning Kernel: the single component responsible for everything
//! Teachflow learns — Canvas lessons, standing-rule consolidation and
//! self-drafted skills — engineered so learning can never break a run.
//!
//! Guarantees:
//! - **Never panics.** Every public entry point is wrapped; a failure in
//!   learning degrades to "learned nothing this time", never a crash.
//! - **Never corrupts.** All writes are atomic (temp file + rename), so a
//!   crash or power loss mid-write leaves the previous memory intact.
//! - **Self-healing.** A damaged canvas (lost header, junk bytes, deleted
//!   intro, oversize) is repaired on next use: salvageable lessons are
//!   kept, garbage dropped, caps re-enforced.
//! - **Bounded.** File size, notes, steps and excerpts all have hard
//!   caps; memory use stays flat forever, on any hardware.
//! - **Probabilistic.** Lessons carry reliability earned from success
//!   and failure evidence (Beta posterior); standing rules rank by
//!   reliability × evidence and always ride along in excerpts.
//! - **Verified.** A drafted skill is only kept if the skill loader can
//!   actually read it back; otherwise it is rolled back.
//!
//! The kernel is stateless: everything derives from the workspace
//! `.teachflow/canvas.md` and `~/.teachflow/skills/`, which stay plain
//! user-editable files. Deleting them simply starts learning fresh —
//! the kernel treats a missing memory as a new one, never as an error.

use std::path::{Path, PathBuf};

use crate::canvas;

/// Read a bounded excerpt for a prompt — healing the canvas first if it
/// was damaged, so prompts always see the best surviving memory.
pub fn excerpt(state_dir: Option<&Path>, max_chars: usize) -> Option<String> {
    let dir = state_dir?;
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| heal(dir)));
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        excerpt_inner(dir, max_chars)
    })) {
        Ok(v) => v,
        Err(_) => None,
    }
}

/// Excerpt with a probabilistic twist: standing lessons carry the
/// highest-reliability knowledge (rules proven again and again), so
/// they always ride along in the prompt — even when the newest-tail
/// budget alone would push them out. Recent lessons fill the rest.
fn excerpt_inner(dir: &Path, max_chars: usize) -> Option<String> {
    let text = std::fs::read_to_string(canvas::canvas_path(dir)).ok()?;
    let text = text.trim().to_string();
    if text.is_empty() {
        return None;
    }
    let total = text.chars().count();
    if total <= max_chars {
        return Some(text);
    }
    if max_chars > 400 {
        if let Some(section) = standing_section(&text) {
            let section_chars = section.chars().count();
            if section_chars + 200 < max_chars {
                let budget = max_chars - section_chars - 40;
                let tail: String = text
                    .chars()
                    .skip(total.saturating_sub(budget))
                    .collect();
                let tail = tail.lines().skip(1).collect::<Vec<_>>().join("\n");
                return Some(format!("{section}\n…(recent lessons)\n{tail}"));
            }
        }
    }
    canvas::load_excerpt_from(Some(dir), max_chars)
}

fn standing_section(text: &str) -> Option<String> {
    let start = text.find("## Standing lessons")?;
    let rest = &text[start..];
    let end = rest.find("\n## ").map(|i| i + 1).unwrap_or(rest.len());
    Some(rest[..end].trim().to_string())
}

/// Append one lesson. Heals first (so binary garbage can't wipe
/// salvageable lessons), then records. Never fails the caller.
pub fn record(state_dir: &Path, goal: &str, outcome: &str, steps: &[String], note: &str) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        heal(state_dir);
        canvas::record_lesson(state_dir, goal, outcome, steps, note);
    }));
}

/// Draft a reusable skill from a finished (or failed) task, then verify
/// the skill loader can read it back. Unverifiable drafts are rolled
/// back — the kernel never files a skill future-Teachflow cannot use.
pub fn draft(
    home: &Path,
    goal: &str,
    outcome: &str,
    steps: &[String],
    note: &str,
) -> Option<PathBuf> {
    if goal.trim().is_empty() {
        return None;
    }
    let steps: Vec<String> = steps.iter().take(64).cloned().collect();
    let created = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        canvas::draft_skill(home, goal, outcome, &steps, note)
    })) {
        Ok(Some(path)) => path,
        _ => return None,
    };
    let want = created.file_name()?.to_string_lossy().into_owned();
    let verified = crate::skills::load(home).iter().any(|s| s.id == want);
    if !verified {
        let _ = std::fs::remove_dir_all(&created);
        return None;
    }
    Some(created)
}

/// Repair the canvas file if it is damaged. Returns true when a repair
/// was written. A missing file is fine (learning simply hasn't started).
pub fn heal(state_dir: &Path) -> bool {
    let path = canvas::canvas_path(state_dir);
    let Ok(bytes) = std::fs::read(&path) else {
        return false;
    };
    let invalid_utf8 = std::str::from_utf8(&bytes).is_err();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let (healed, changed) = heal_text(&text);
    if changed || invalid_utf8 {
        let _ = canvas::atomic_write(&path, &healed);
        true
    } else {
        false
    }
}

/// One-line health summary for `teachflow doctor`.
pub fn health_line(state_dir: &Path, home: Option<&Path>) -> String {
    let path = canvas::canvas_path(state_dir);
    let Ok(bytes) = std::fs::read(&path) else {
        return "Learning kernel: no canvas yet — it starts fresh on the first task (healthy)"
            .into();
    };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let chars = text.chars().count();
    let mut lessons = 0usize;
    let mut standing = 0usize;
    let mut in_standing = false;
    let mut top_reliability: Option<String> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("## ") {
            in_standing = rest.starts_with("Standing lessons");
            if !in_standing {
                lessons += 1;
            }
        } else if in_standing && line.starts_with("- ") {
            standing += 1;
            if top_reliability.is_none() {
                if let Some(pos) = line.find("reliability ~") {
                    let rest = &line[pos + "reliability ~".len()..];
                    let pct: String =
                        rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                    if !pct.is_empty() {
                        top_reliability = Some(pct);
                    }
                }
            }
        }
    }
    let auto_skills = home
        .map(|h| {
            crate::skills::load(h)
                .iter()
                .filter(|s| s.id.starts_with("auto-"))
                .count()
        })
        .unwrap_or(0);
    let needs_repair = heal_text(&text).1 || std::str::from_utf8(&bytes).is_err();
    let top = top_reliability
        .map(|pct| format!(" · top reliability ~{pct}%"))
        .unwrap_or_default();
    format!(
        "Learning kernel: canvas {chars} chars · {lessons} lessons · {standing} standing rules · {auto_skills} auto-skills{top} · {}",
        if needs_repair {
            "memory needs repair — will self-heal on next use"
        } else {
            "healthy"
        }
    )
}

/// Pure repair: ensure the header, drop junk before the first entry,
/// re-enforce the size cap. Returns (text, changed).
fn heal_text(text: &str) -> (String, bool) {
    let mut changed = false;
    let (head, tail): (&str, &str) = if text.starts_with("# Canvas") {
        match text.find("\n## ") {
            Some(i) => (&text[..i + 1], &text[i + 1..]),
            None => (text, ""),
        }
    } else {
        changed = true;
        match text.find("\n## ") {
            Some(i) => (canvas::HEADER, &text[i + 1..]),
            None => (canvas::HEADER, ""),
        }
    };
    let mut healed = format!("{head}{tail}");
    if healed.chars().count() > canvas::MAX_FILE_CHARS {
        changed = true;
        healed = canvas::consolidate(&healed);
    }
    if healed.chars().count() > canvas::MAX_FILE_CHARS {
        // Still too big: hard tail-keep under a fresh header.
        changed = true;
        let keep = canvas::MAX_FILE_CHARS.saturating_sub(canvas::HEADER.len());
        let total = healed.chars().count();
        let tail: String = healed.chars().skip(total.saturating_sub(keep)).collect();
        let tail = match tail.find("\n## ") {
            Some(i) => &tail[i + 1..],
            None => &tail[..],
        };
        healed = format!("{}{tail}", canvas::HEADER);
    }
    (healed, changed)
}


/// Technologies the kernel watches for in a workspace, by manifest or
/// signature filename. Filename-only on purpose: free, instant and safe
/// on watch-class hardware — no file contents are read.
pub fn scout_techs(file_names: &[String]) -> Vec<&'static str> {
    fn push(techs: &mut Vec<&'static str>, tech: &'static str) {
        if !techs.contains(&tech) {
            techs.push(tech);
        }
    }
    let has = |name: &str| file_names.iter().any(|f| f == name);
    let ends = |suffix: &str| file_names.iter().any(|f| f.ends_with(suffix));
    let mut techs: Vec<&'static str> = Vec::new();
    if has("Cargo.toml") || ends(".rs") {
        push(&mut techs, "Rust");
    }
    if has("package.json")
        || ends(".ts")
        || ends(".tsx")
        || ends(".js")
        || ends(".jsx")
        || ends(".mjs")
    {
        push(&mut techs, "JavaScript/TypeScript (Node)");
    }
    if has("requirements.txt") || has("pyproject.toml") || has("setup.py") || ends(".py") {
        push(&mut techs, "Python");
    }
    if has("go.mod") {
        push(&mut techs, "Go");
    }
    if has("pom.xml") || has("build.gradle") || has("build.gradle.kts") {
        push(&mut techs, "Java/Kotlin (JVM)");
    }
    if ends(".csproj") || ends(".sln") {
        push(&mut techs, ".NET");
    }
    if has("Gemfile") {
        push(&mut techs, "Ruby");
    }
    if has("composer.json") {
        push(&mut techs, "PHP");
    }
    if has("Dockerfile") {
        push(&mut techs, "Docker");
    }
    if has("Makefile") || has("makefile") {
        push(&mut techs, "Make");
    }
    if ends(".html") {
        push(&mut techs, "HTML/CSS");
    }
    if ends(".sh") {
        push(&mut techs, "Shell scripting");
    }
    techs
}

/// The relevance query for skill picking: the goal, enriched with the
/// technologies the scout found in this workspace.
pub fn scout_query(goal: &str, techs: &[&str]) -> String {
    if techs.is_empty() {
        goal.to_string()
    } else {
        format!("{goal} {}", techs.join(" "))
    }
}

/// Remember technologies seen in workspaces, in the Canvas
/// "Technology watch" section — deduplicated and capped. This is where
/// the kernel decides new technology goes: the watch list, so future
/// plans and skill picks treat it as known territory.
pub fn watch_techs(state_dir: &Path, techs: &[&str]) {
    if techs.is_empty() {
        return;
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        heal(state_dir);
        let path = canvas::canvas_path(state_dir);
        let text =
            std::fs::read_to_string(&path).unwrap_or_else(|_| canvas::HEADER.to_string());
        let marker = "## Technology watch";
        let mut known: Vec<String> = Vec::new();
        let (before, after): (String, String) = match text.find(marker) {
            Some(start) => {
                let rest = &text[start + marker.len()..];
                let (section, after) = match rest.find("\n## ") {
                    Some(i) => (&rest[..i], &rest[i + 1..]),
                    None => (rest, ""),
                };
                for line in section.lines() {
                    if let Some(name) = line.trim().strip_prefix("- ") {
                        known.push(name.trim().to_string());
                    }
                }
                (text[..start].to_string(), after.to_string())
            }
            None => (text.clone(), String::new()),
        };
        let mut fresh: Vec<&str> = Vec::new();
        for tech in techs {
            if !known.iter().any(|k| k == tech) && !fresh.contains(tech) {
                fresh.push(tech);
            }
        }
        if fresh.is_empty() {
            return;
        }
        known.extend(fresh.iter().map(|t| t.to_string()));
        if known.len() > 40 {
            known.drain(..known.len() - 40);
        }
        let mut section = String::from(marker);
        section.push_str(
            "\nTechnologies Teachflow has seen in its workspaces. Matching skills are prioritized for these.\n",
        );
        for name in &known {
            section.push_str(&format!("- {name}\n"));
        }
        section.push('\n');
        let mut rebuilt = before;
        if !rebuilt.is_empty() && !rebuilt.ends_with("\n\n") {
            rebuilt.push('\n');
        }
        rebuilt.push_str(&section);
        rebuilt.push_str(&after);
        if canvas::atomic_write(&path, &rebuilt).is_ok() {
            // Re-enforce every kernel invariant (caps included).
            heal(state_dir);
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heal_repairs_a_lost_header_and_junk_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let path = canvas::canvas_path(dir.path());
        std::fs::write(
            &path,
            "garbage line\nmore junk\n## 2026-01-01 10:00 UTC — completed\n- Goal: keep me\n",
        )
        .unwrap();
        assert!(heal(dir.path()));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# Canvas"), "{text}");
        assert!(text.contains("keep me"), "{text}");
        assert!(!text.contains("garbage line"), "{text}");
        assert!(!heal(dir.path()), "healing is idempotent");
    }

    #[test]
    fn record_survives_binary_garbage() {
        let dir = tempfile::tempdir().unwrap();
        let path = canvas::canvas_path(dir.path());
        std::fs::write(&path, [0xff, 0xfe, 0x00, 0x9f, b'\n']).unwrap();
        record(
            dir.path(),
            "Recovered goal",
            "completed",
            &["step one".into()],
            "note",
        );
        let text = std::fs::read_to_string(&path).expect("canvas is valid UTF-8 again");
        assert!(text.starts_with("# Canvas"), "{text}");
        assert!(text.contains("Recovered goal"), "{text}");
        let ex = excerpt(Some(dir.path()), 4000).expect("excerpt");
        assert!(ex.contains("Recovered goal"));
    }

    #[test]
    fn oversize_canvas_is_capped_and_healed() {
        let dir = tempfile::tempdir().unwrap();
        let path = canvas::canvas_path(dir.path());
        let mut big = String::from("# Canvas\n");
        for i in 0..300 {
            big.push_str(&format!(
                "\n## 2026-01-01 — failed\n- Goal: g{i}\n- Note: {}\n",
                "y".repeat(300)
            ));
        }
        std::fs::write(&path, &big).unwrap();
        assert!(heal(dir.path()));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.chars().count() <= canvas::MAX_FILE_CHARS + 700,
            "{}",
            text.chars().count()
        );
    }

    #[test]
    fn draft_is_verified_and_empty_goals_never_draft() {
        let home = tempfile::tempdir().unwrap();
        assert!(draft(home.path(), "   ", "completed", &[], "").is_none());
        let created = draft(
            home.path(),
            "Tidy the downloads folder",
            "completed",
            &["list files".into()],
            "sort by date",
        )
        .expect("draft created");
        let id = created.file_name().unwrap().to_string_lossy().into_owned();
        assert!(crate::skills::load(home.path()).iter().any(|s| s.id == id));
    }

    #[test]
    fn health_line_reports_and_missing_is_fine() {
        let dir = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        assert!(health_line(dir.path(), Some(home.path())).contains("no canvas yet"));
        record(dir.path(), "Goal one", "completed", &["s".into()], "n");
        let line = health_line(dir.path(), Some(home.path()));
        assert!(line.contains("Learning kernel"), "{line}");
        assert!(line.contains("1 lessons"), "{line}");
        assert!(line.contains("healthy"), "{line}");
    }

    #[test]
    fn scout_detects_workspace_technologies() {
        let names: Vec<String> = [
            "Cargo.toml",
            "index.html",
            "main.py",
            "Dockerfile",
            "package.json",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let techs = scout_techs(&names);
        assert!(techs.contains(&"Rust"), "{techs:?}");
        assert!(techs.contains(&"Docker"), "{techs:?}");
        assert!(techs.contains(&"Python"), "{techs:?}");
        assert!(techs.contains(&"JavaScript/TypeScript (Node)"), "{techs:?}");
        let query = scout_query("fix the build", &techs);
        assert!(query.contains("fix the build") && query.contains("Rust"), "{query}");
    }

    #[test]
    fn watch_techs_remembers_without_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        watch_techs(dir.path(), &["Rust"]);
        watch_techs(dir.path(), &["Rust", "Docker"]);
        watch_techs(dir.path(), &["Rust", "Docker"]);
        let text = std::fs::read_to_string(canvas::canvas_path(dir.path())).unwrap();
        assert!(text.contains("## Technology watch"), "{text}");
        assert_eq!(text.matches("- Rust").count(), 1, "{text}");
        assert_eq!(text.matches("- Docker").count(), 1, "{text}");
    }

    #[test]
    fn standing_lessons_always_ride_along() {
        let dir = tempfile::tempdir().unwrap();
        let path = canvas::canvas_path(dir.path());
        let mut text = String::from(
            "# Canvas\n\n## Standing lessons (consolidated from repeated experience)\n- always verify with evidence (seen 9×, reliability ~90%)\n",
        );
        for i in 0..60 {
            text.push_str(&format!(
                "\n## 2026-01-01 — completed\n- Goal: goal {i}\n- Note: recent note {i}\n"
            ));
        }
        std::fs::write(&path, &text).unwrap();
        let ex = excerpt(Some(dir.path()), 1200).expect("excerpt");
        assert!(ex.contains("Standing lessons"), "{ex}");
        assert!(ex.contains("always verify"), "{ex}");
        assert!(ex.contains("recent note 59"), "{ex}");
        assert!(ex.chars().count() <= 1250, "{}", ex.chars().count());
    }

    #[test]
    fn health_line_reports_top_reliability() {
        let dir = tempfile::tempdir().unwrap();
        let path = canvas::canvas_path(dir.path());
        std::fs::write(
            &path,
            "# Canvas\n\n## Standing lessons (consolidated from repeated experience)\n- always verify with evidence (seen 9×, reliability ~90%)\n- older lesson (seen 3×, reliability ~50%)\n",
        )
        .unwrap();
        let line = health_line(dir.path(), None);
        assert!(line.contains("2 standing rules"), "{line}");
        assert!(line.contains("reliability ~90%"), "{line}");
    }
}

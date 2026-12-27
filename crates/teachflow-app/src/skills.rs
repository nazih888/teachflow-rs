//! Skills: small instruction files the user keeps in
//! `~/.teachflow/skills/<name>/SKILL.md` (a plain `.md` file directly in the
//! folder works too). When a task matches a skill, its text joins the
//! analysis prompt so the plan follows it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use teachflow_core::permissions::STATE_DIR;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub body: String,
}

pub fn skills_dir(home: &Path) -> PathBuf {
    home.join(STATE_DIR).join("skills")
}

pub fn load(home: &Path) -> Vec<Skill> {
    let dir = skills_dir(home);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    let mut skills = Vec::new();
    for path in paths {
        let (file, fallback) = if path.is_dir() {
            let inside = path.join("SKILL.md");
            let fallback = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "skill".into());
            (inside.is_file().then_some(inside), fallback)
        } else if path.extension().is_some_and(|e| e == "md") {
            let fallback = path
                .file_stem()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "skill".into());
            (Some(path.clone()), fallback)
        } else {
            continue;
        };
        let Some(file) = file else { continue };
        if let Ok(text) = std::fs::read_to_string(&file) {
            if !text.trim().is_empty() {
                skills.push(parse(&text, &fallback));
            }
        }
    }
    skills
}

/// One skill file: optional `---` front matter with `name:`/`description:`,
/// then the instructions themselves.
fn parse(text: &str, fallback_name: &str) -> Skill {
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut body = text.trim();
    if let Some(rest) = body.strip_prefix("---") {
        if let Some(end) = rest.find("\n---") {
            let head = &rest[..end];
            for line in head.lines() {
                if let Some((key, value)) = line.split_once(':') {
                    let value = value
                        .trim()
                        .trim_matches('"')
                        .trim_matches('\'')
                        .trim()
                        .to_string();
                    match key.trim() {
                        "name" if !value.is_empty() => name = Some(value),
                        "description" if !value.is_empty() => description = Some(value),
                        _ => {}
                    }
                }
            }
            body = rest[end + 4..].trim_start_matches(['\r', '\n']).trim();
        }
    }
    let name = name.unwrap_or_else(|| fallback_name.to_string());
    let description = description.unwrap_or_else(|| {
        body.lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with('#'))
            .map(|line| line.chars().take(160).collect())
            .unwrap_or_default()
    });
    let body: String = body.chars().take(4000).collect();
    Skill {
        name,
        description,
        body,
    }
}

fn tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.chars().count() > 2)
        .map(str::to_string)
        .collect()
}

/// The skills whose words show up in this task, best matches first (at most
/// two; their text is long).
pub fn relevant<'a>(skills: &'a [Skill], task: &str) -> Vec<&'a Skill> {
    let task_tokens: HashSet<String> = tokens(task).into_iter().collect();
    let mut scored: Vec<(usize, &Skill)> = skills
        .iter()
        .map(|skill| {
            let mut score = 0usize;
            for token in tokens(&skill.name) {
                if task_tokens.contains(&token) {
                    score += 3;
                }
            }
            for token in tokens(&skill.description) {
                if task_tokens.contains(&token) {
                    score += 2;
                }
            }
            for token in tokens(&skill.body) {
                if task_tokens.contains(&token) {
                    score += 1;
                }
            }
            (score, skill)
        })
        .filter(|(score, _)| *score > 0)
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    scored.truncate(2);
    scored.into_iter().map(|(_, skill)| skill).collect()
}

/// The text to append to the analysis prompt: the skill index always, and
/// the full text of the skills that fit this task. Empty when there are no
/// skills.
pub fn prompt_block(home: &Path, task: &str) -> String {
    let skills = load(home);
    if skills.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "\n\n## User skills\nTeachflow skills live in ~/.teachflow/skills. \
         When a skill fits this task, follow it fully and weave its guidance \
         into the plan; say so in the plan when you do.\n",
    );
    for skill in &skills {
        out.push_str(&format!("- {}: {}\n", skill.name, skill.description));
    }
    for skill in relevant(&skills, task) {
        out.push_str(&format!("\n### Skill: {}\n{}\n", skill.name, skill.body));
    }
    out
}

/// What the settings screen shows: names and descriptions, no bodies.
pub fn summary(home: &Path) -> Vec<serde_json::Value> {
    load(home)
        .iter()
        .map(|skill| serde_json::json!({ "name": skill.name, "description": skill.description }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn front_matter_names_the_skill() {
        let skill = parse(
            "---\nname: Compare products\ndescription: Compare prices and specs\n---\nDo it well.\n",
            "folder-name",
        );
        assert_eq!(skill.name, "Compare products");
        assert_eq!(skill.description, "Compare prices and specs");
        assert_eq!(skill.body, "Do it well.");
    }

    #[test]
    fn without_front_matter_the_first_line_describes_it() {
        let skill = parse("# Shopping\nAlways check the price first.\n", "shopping");
        assert_eq!(skill.name, "shopping");
        assert_eq!(skill.description, "Always check the price first.");
    }

    #[test]
    fn relevance_picks_the_matching_skill() {
        let skills = vec![
            Skill {
                name: "compare-products".into(),
                description: "Compare prices and specifications of products".into(),
                body: "Make a table.".into(),
            },
            Skill {
                name: "organize-files".into(),
                description: "Sort files into folders".into(),
                body: "List first.".into(),
            },
        ];
        let picked = relevant(&skills, "compare these laptops and their prices");
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].name, "compare-products");
        assert!(relevant(&skills, "write a poem about the sea").is_empty());
    }
}

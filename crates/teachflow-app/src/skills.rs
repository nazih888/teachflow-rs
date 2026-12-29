//! Skills: small instruction files the user keeps in
//! `~/.teachflow/skills/<name>/SKILL.md` (a plain `.md` file directly in the
//! folder works too). When a task matches a skill, its text joins the
//! analysis prompt so the plan follows it.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use teachflow_core::permissions::STATE_DIR;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    /// Folder/file id (`coding`, `deep-resolve`, …): what `links:` names.
    pub id: String,
    pub name: String,
    pub description: String,
    pub body: String,
    /// Associated skills (by id or name) that spread in after this one
    /// matches a task — the memory-association half of a skill network.
    pub links: Vec<String>,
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
    let mut links: Vec<String> = Vec::new();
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
                        "links" if !value.is_empty() => {
                            links = value
                                .split(',')
                                .map(|part| part.trim().to_string())
                                .filter(|part| !part.is_empty())
                                .collect();
                        }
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
        id: fallback_name.to_string(),
        name,
        description,
        body,
        links,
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
    // TF-IDF weighting: a word that appears in many skills ("file", "task")
    // says little; a rare word found in exactly one skill is a strong
    // signal. Weighting matches by log-rarity keeps the pick sharp as
    // the library grows toward hundreds of skills.
    let n = skills.len() as f64;
    let mut df: HashMap<String, usize> = HashMap::new();
    for skill in skills {
        let mut seen: HashSet<String> = HashSet::new();
        seen.extend(tokens(&skill.name));
        seen.extend(tokens(&skill.description));
        seen.extend(tokens(&skill.body));
        for token in seen {
            *df.entry(token).or_insert(0) += 1;
        }
    }
    let idf = |token: &str| -> f64 {
        let d = df.get(token).copied().unwrap_or(0) as f64;
        ((n + 1.0) / (d + 1.0)).ln() + 1.0
    };
    let mut scored: Vec<(f64, &Skill)> = skills
        .iter()
        .map(|skill| {
            let mut score = 0.0f64;
            for token in tokens(&skill.name) {
                if task_tokens.contains(&token) {
                    score += 3.0 * idf(&token);
                }
            }
            for token in tokens(&skill.description) {
                if task_tokens.contains(&token) {
                    score += 2.0 * idf(&token);
                }
            }
            for token in tokens(&skill.body) {
                if task_tokens.contains(&token) {
                    score += 1.0 * idf(&token);
                }
            }
            (score, skill)
        })
        .filter(|(score, _)| *score > 0.0)
        .collect();
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    scored.truncate(2);
    scored.into_iter().map(|(_, skill)| skill).collect()
}

/// The text to append to the analysis prompt: the skill index always, and
/// the full text of the skills that fit this task. Empty when there are no
/// skills.
pub fn prompt_block(home: &Path, task: &str) -> String {
    block_for(&load(home), task)
}

fn norm_key(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        out.push(if c.is_alphanumeric() { c } else { '-' });
    }
    out.trim_matches('-').to_string()
}

fn block_for(skills: &[Skill], task: &str) -> String {
    if skills.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "\n\n## User skills\nTeachflow skills live in ~/.teachflow/skills. \
         When a skill fits this task, follow it fully and weave its guidance \
         into the plan; say so in the plan when you do.\n",
    );
    for skill in skills {
        out.push_str(&format!("- {}: {}\n", skill.name, skill.description));
    }
    let primary = relevant(skills, task);
    for skill in &primary {
        out.push_str(&format!("\n### Skill: {}\n{}\n", skill.name, skill.body));
    }
    // Spreading activation, the way association works in memory: skills a
    // primary match links to follow it in — full text while the block
    // stays small enough for a weak local model, a one-line pointer
    // beyond that.
    let mut shown: HashSet<String> = primary.iter().map(|s| norm_key(&s.id)).collect();
    let mut linked_chars = 0usize;
    for skill in &primary {
        for link in &skill.links {
            let key = norm_key(link);
            let Some(other) = skills
                .iter()
                .find(|s| norm_key(&s.id) == key || norm_key(&s.name) == key)
            else {
                continue;
            };
            if !shown.insert(norm_key(&other.id)) {
                continue;
            }
            let body_len = other.body.chars().count();
            if linked_chars + body_len <= 7000 {
                linked_chars += body_len;
                out.push_str(&format!(
                    "\n### Skill (linked): {}\n{}\n",
                    other.name, other.body
                ));
            } else {
                out.push_str(&format!(
                    "- Linked skill available: {}: {}\n",
                    other.name, other.description
                ));
            }
        }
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
    fn linked_skills_spread_after_a_primary_match() {
        let primary = parse(
            "---\nname: Main skill\ndescription: does the main thing\nlinks: helper-skill\n---\nPrimary body text.\n",
            "main-skill",
        );
        assert_eq!(primary.links, vec!["helper-skill".to_string()]);
        assert_eq!(primary.id, "main-skill");
        let helper = parse(
            "---\nname: Helper\ndescription: unrelated other words\n---\nzzz unique helper text\n",
            "helper-skill",
        );
        let block = block_for(&[primary, helper], "do the main thing please");
        assert!(block.contains("Primary body text."), "{block}");
        assert!(block.contains("zzz unique helper text"), "{block}");
    }

    #[test]
    fn relevance_picks_the_matching_skill() {
        let skills = vec![
            Skill {
                id: "compare-products".into(),
                name: "compare-products".into(),
                description: "Compare prices and specifications of products".into(),
                body: "Make a table.".into(),
                links: Vec::new(),
            },
            Skill {
                id: "organize-files".into(),
                name: "organize-files".into(),
                description: "Sort files into folders".into(),
                body: "List first.".into(),
                links: Vec::new(),
            },
        ];
        let picked = relevant(&skills, "compare these laptops and their prices");
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].name, "compare-products");
        assert!(relevant(&skills, "write a poem about the sea").is_empty());
    }

    #[test]
    fn idf_weighting_lets_rare_matches_beat_common_words() {
        // Eighteen filler skills all say "file task": those words are
        // everywhere, so they carry little information. One skill owns
        // the rare word "quuxly". Plain word-counting scores a filler
        // 6 vs the rare skill 3 and picks wrong; TF-IDF weights the
        // rare word ~3.35 and the common ones ~1.05, so the rare-word
        // skill (10.1) beats every filler/common skill (~6.3).
        let mut skills: Vec<Skill> = (0..18)
            .map(|i| Skill {
                id: format!("filler-{i}"),
                name: "Filler".into(),
                description: "file task stuff".into(),
                body: "more file task words".into(),
                links: Vec::new(),
            })
            .collect();
        skills.push(Skill {
            id: "common".into(),
            name: "Common".into(),
            description: "file task".into(),
            body: "file task".into(),
            links: Vec::new(),
        });
        skills.push(Skill {
            id: "rare".into(),
            name: "Rare".into(),
            description: "quuxly".into(),
            body: "quuxly".into(),
            links: Vec::new(),
        });
        let picked = relevant(&skills, "quuxly file task");
        assert_eq!(picked.first().map(|s| s.id.as_str()), Some("rare"));
    }

    #[test]
    fn shipped_probability_skills_teach_the_methods() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills");
        let prob = parse(
            &std::fs::read_to_string(root.join("probabilistic-planning/SKILL.md")).unwrap(),
            "probabilistic-planning",
        );
        assert!(
            prob.body.to_lowercase().contains("expected value"),
            "{}",
            prob.body
        );
        assert!(prob.links.iter().any(|l| l == "bayesian-reasoning"));
        let quantum = parse(
            &std::fs::read_to_string(root.join("quantum-style-reasoning/SKILL.md")).unwrap(),
            "quantum-style-reasoning",
        );
        for concept in ["Superposition", "Interference", "Entanglement", "Measurement"] {
            assert!(quantum.body.contains(concept), "{concept} missing");
        }
        assert!(quantum.description.contains("no quantum hardware"));
        let ev = parse(
            &std::fs::read_to_string(root.join("expected-value/SKILL.md")).unwrap(),
            "expected-value",
        );
        assert!(ev.body.contains("EV ="), "{}", ev.body);
        assert!(ev.body.contains("Information gain"), "{}", ev.body);
    }
}

//! Line diffs, for showing the user what a file change did.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    /// `+` added, `-` removed, ` ` unchanged, `@` lines were left out here.
    pub kind: char,
    /// Line number before the change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<usize>,
    /// Line number after the change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new: Option<usize>,
    #[serde(default)]
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    pub added: usize,
    pub removed: usize,
    pub lines: Vec<DiffLine>,
    /// There is more than `lines` shows.
    pub cut: bool,
}

/// Unchanged lines shown around a change.
const CONTEXT: usize = 3;
const MAX_LINE_CHARS: usize = 400;
/// Above this the middle part is shown as replaced instead of compared.
const MAX_CELLS: usize = 4_000_000;

fn clip(text: &str) -> String {
    match text.char_indices().nth(MAX_LINE_CHARS) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_string(),
    }
}

/// Which lines changed between `before` and `after`. Shows at most `max_lines`.
pub fn diff_lines(before: &str, after: &str, max_lines: usize) -> FileDiff {
    let old: Vec<&str> = before.lines().collect();
    let new: Vec<&str> = after.lines().collect();
    let start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let end = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let old_mid = &old[start..old.len() - end];
    let new_mid = &new[start..new.len() - end];

    let mut all: Vec<DiffLine> = Vec::new();
    let line = |kind: char, o: Option<usize>, n: Option<usize>, text: &str| DiffLine {
        kind,
        old: o.map(|i| i + 1),
        new: n.map(|i| i + 1),
        text: clip(text),
    };
    for (i, text) in old[..start].iter().enumerate() {
        all.push(line(' ', Some(i), Some(i), text));
    }
    let (mut i, mut j) = (0usize, 0usize);
    if old_mid.len().saturating_mul(new_mid.len()) <= MAX_CELLS {
        // common[i][j]: longest common run of lines from here to the end.
        let width = new_mid.len() + 1;
        let mut common = vec![0u32; (old_mid.len() + 1) * width];
        for a in (0..old_mid.len()).rev() {
            for b in (0..new_mid.len()).rev() {
                common[a * width + b] = if old_mid[a] == new_mid[b] {
                    common[(a + 1) * width + b + 1] + 1
                } else {
                    common[(a + 1) * width + b].max(common[a * width + b + 1])
                };
            }
        }
        while i < old_mid.len() && j < new_mid.len() {
            if old_mid[i] == new_mid[j] {
                all.push(line(' ', Some(start + i), Some(start + j), old_mid[i]));
                i += 1;
                j += 1;
            } else if common[(i + 1) * width + j] >= common[i * width + j + 1] {
                all.push(line('-', Some(start + i), None, old_mid[i]));
                i += 1;
            } else {
                all.push(line('+', None, Some(start + j), new_mid[j]));
                j += 1;
            }
        }
    }
    for (k, text) in old_mid.iter().enumerate().skip(i) {
        all.push(line('-', Some(start + k), None, text));
    }
    for (k, text) in new_mid.iter().enumerate().skip(j) {
        all.push(line('+', None, Some(start + k), text));
    }
    for k in 0..end {
        let (o, n) = (old.len() - end + k, new.len() - end + k);
        all.push(line(' ', Some(o), Some(n), old[o]));
    }

    let mut diff = FileDiff {
        added: all.iter().filter(|l| l.kind == '+').count(),
        removed: all.iter().filter(|l| l.kind == '-').count(),
        ..FileDiff::default()
    };
    let mut near = vec![false; all.len()];
    for (at, l) in all.iter().enumerate() {
        if l.kind != ' ' {
            let last = (at + CONTEXT).min(all.len() - 1);
            near[at.saturating_sub(CONTEXT)..=last].fill(true);
        }
    }
    let mut skipped = false;
    for (l, keep) in all.into_iter().zip(near) {
        if !keep {
            skipped = true;
            continue;
        }
        if diff.lines.len() >= max_lines {
            diff.cut = true;
            break;
        }
        if skipped {
            diff.lines.push(DiffLine { kind: '@', old: l.old, new: l.new, text: String::new() });
            skipped = false;
        }
        diff.lines.push(l);
    }
    diff
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(diff: &FileDiff) -> Vec<String> {
        diff.lines.iter().map(|l| format!("{}{}", l.kind, l.text)).collect()
    }

    #[test]
    fn shows_the_change_with_a_little_context_and_real_line_numbers() {
        let before: String = (1..=20).map(|i| format!("line {i}\n")).collect();
        let after = before.replace("line 10\n", "line ten\nand a half\n");
        let diff = diff_lines(&before, &after, 100);
        assert_eq!((diff.added, diff.removed), (2, 1));
        assert_eq!(
            shown(&diff),
            ["@", " line 7", " line 8", " line 9", "-line 10", "+line ten", "+and a half", " line 11", " line 12", " line 13"]
        );
        let removed = diff.lines.iter().find(|l| l.kind == '-').unwrap();
        assert_eq!((removed.old, removed.new), (Some(10), None));
        let after_it = diff.lines.iter().find(|l| l.text == "line 11").unwrap();
        assert_eq!((after_it.old, after_it.new), (Some(11), Some(12)));
    }

    #[test]
    fn new_empty_equal_and_long_files() {
        let new = diff_lines("", "a\nb\n", 100);
        assert_eq!((new.added, new.removed), (2, 0));
        assert_eq!(shown(&new), ["+a", "+b"]);
        let gone = diff_lines("a\nb\n", "", 100);
        assert_eq!((gone.added, gone.removed), (0, 2));
        assert_eq!(diff_lines("a\n", "a\n", 100), FileDiff::default());
        let long: String = (0..500).map(|i| format!("{i}\n")).collect();
        let diff = diff_lines("", &long, 50);
        assert_eq!((diff.added, diff.lines.len(), diff.cut), (500, 50, true));
    }

    #[test]
    fn a_change_at_both_ends_of_a_file() {
        let diff = diff_lines("a\nb\nc\n", "x\nb\ny\n", 100);
        assert_eq!(shown(&diff), ["-a", "+x", " b", "-c", "+y"]);
    }
}

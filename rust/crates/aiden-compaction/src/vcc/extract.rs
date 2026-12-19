//! `vendor/extract/*.ts` and `vendor/core/build-sections.ts`: goals, files, commits, open
//! problems and preferences stated in the transcript.

use std::sync::LazyLock;

use fancy_regex::Regex;
use indexmap::IndexSet;

use super::blocks::{Block, path_of, string_arg};
use super::text::{
    Pattern, captures, clip, clip_sentence, collapse_skill_lines, head, is_match, js_len, non_empty_lines, pattern,
    replace_all, trim,
};

const MAX_GOAL_CHARS: usize = 200;

fn is_goal(text: &str) -> bool {
    static NOISE: Pattern = LazyLock::new(|| {
        pattern(r"(?i)^(ok|yes|no|sure|yeah|yep|go|hi|hey|thx|thanks|ok(?![A-Za-z0-9_]).*|y|n|k)\s*[.!?]*$")
    });
    static NOT_A_GOAL: Pattern = LazyLock::new(|| {
        pattern(
            r"^\s*[\[│├└─╭╰]|```|^\s*(=[A-Z]+\(|function |const |let |var |import |export |class )|^(https?:|file:|/[A-Za-z])|\\n|^\s*For each(?![A-Za-z0-9_])|(?<![A-Za-z0-9_])in full(?![A-Za-z0-9_])[^\n]*(?<![A-Za-z0-9_])(comments|issue|issues|PRs?|linked)(?![A-Za-z0-9_])",
        )
    });
    let len = js_len(text);
    len > 5 && len <= MAX_GOAL_CHARS && !is_match(&NOISE, text) && !is_match(&NOT_A_GOAL, text)
}

/// `extractGoals(blocks)`.
pub(super) fn goals(blocks: &[Block]) -> Vec<String> {
    static TEMPLATE: Pattern = LazyLock::new(|| {
        pattern(
            r"(?i)^\s*(For each(?![A-Za-z0-9_])|Do NOT implement(?![A-Za-z0-9_])|Analyze and propose(?![A-Za-z0-9_])|If Task/context(?![A-Za-z0-9_])|Output:\s*$)",
        )
    });
    static BULLET: Pattern = LazyLock::new(|| pattern(r"^\s*(?:[-*+]|[0-9]+\.)\s+"));
    static SCOPE_CHANGE: Pattern = LazyLock::new(|| {
        pattern(
            r"(?i)(?<![A-Za-z0-9_])(instead|actually|change of plan|forget that|new task|switch to|now I want|pivot|let'?s do|stop .* and)(?![A-Za-z0-9_])",
        )
    });
    static TASK: Pattern = LazyLock::new(|| {
        pattern(
            r"(?i)(?<![A-Za-z0-9_])(fix|implement|add|create|build|refactor|debug|investigate|update|remove|delete|migrate|deploy|test|write|set up)(?![A-Za-z0-9_])",
        )
    });
    let mut goals: Vec<String> = Vec::new();
    let mut latest: Vec<String> = Vec::new();
    for block in blocks {
        let Block::User { text } = block else { continue };
        let candidates: Vec<&str> =
            non_empty_lines(text).take_while(|line| !is_match(&TEMPLATE, line)).filter(|line| is_goal(line)).collect();
        let lines: Vec<String> = collapse_skill_lines(candidates)
            .iter()
            .map(|line| trim(&replace_all(&BULLET, line, "")).to_owned())
            .filter(|line| js_len(line) > 5)
            .collect();
        let Some(first) = lines.first() else { continue };
        if goals.is_empty() {
            goals.extend(lines.into_iter().take(6));
            continue;
        }
        let leading = head(text, 200);
        let keep = if is_match(&SCOPE_CHANGE, leading) {
            3
        } else if is_match(&TASK, leading) && js_len(first) > 15 {
            2
        } else {
            continue;
        };
        latest = lines.iter().take(keep).map(|line| clip(line, MAX_GOAL_CHARS).to_owned()).collect();
    }
    if !latest.is_empty() {
        goals.push("[Scope change]".to_owned());
        goals.extend(latest);
    }
    goals.truncate(8);
    goals
}

/// `extractPreferences(blocks)`, without the ones `goals` already states.
pub(super) fn preferences(blocks: &[Block], goals: &[String]) -> Vec<String> {
    static PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        [
            r"prefer(?:s|red|ring)?\s+[A-Za-z0-9_]",
            r"don'?t want(?![A-Za-z0-9_])",
            r"always (?:use|do|run|prefer|keep|make|format|write|add|set|put|prefix|start|include|append)(?![A-Za-z0-9_])",
            r"never (?:use|do|run|push|commit|write|ignore|add|set|put|remove|delete|include|deploy)(?![A-Za-z0-9_])",
            r"please (?:use|avoid|keep|make|don'?t|do not|format|write)(?![A-Za-z0-9_])",
            r"(?:style|format|language|naming)\s*[:=]\s*\S",
        ]
        .iter()
        .filter_map(|source| pattern(&format!(r"(?i)(?<![A-Za-z0-9_]){source}")))
        .collect()
    });
    let mut found: IndexSet<String> = IndexSet::new();
    let mut out: Vec<String> = Vec::new();
    for block in blocks {
        let Block::User { text } = block else { continue };
        // One per message, so a pasted rule list does not fill the section.
        let stated = non_empty_lines(text).find(|line| {
            (5..=200).contains(&js_len(line))
                && !line.ends_with('?')
                && !line.contains("?...")
                && PATTERNS.iter().any(|re| re.is_match(line).unwrap_or(false))
                && !found.contains(&line.to_lowercase())
        });
        if let Some(line) = stated {
            found.insert(line.to_lowercase());
            out.push(line.to_owned());
        }
    }
    out.truncate(10);
    out.retain(|line| !goals.iter().any(|goal| trim(goal).to_lowercase() == line.to_lowercase()));
    out
}

/// `extractOutstandingContext(blocks)`.
pub(super) fn outstanding(blocks: &[Block]) -> Vec<String> {
    static BLOCKER: Pattern = LazyLock::new(|| {
        pattern(
            r"(?i)(?<![A-Za-z0-9_])(fail(ed|s|ure|ing)?|broken|cannot|can't|won't work|does not work|doesn't work|still (broken|failing|wrong)|blocked|blocker|not (fixed|resolved|working)|crash(es|ed|ing)?)(?![A-Za-z0-9_])",
        )
    });
    static FRAGMENT: Pattern = LazyLock::new(|| pattern(r"^(?:[-*+>]\s|\()"));
    static SENTENCE: Pattern = LazyLock::new(|| pattern(r#"^["'`*_]?[A-Z`]"#));
    let mut out: Vec<String> = Vec::new();
    for block in &blocks[blocks.len().saturating_sub(20)..] {
        let (text, prefix) = match block {
            Block::User { text } => (text, "[user] "),
            Block::Assistant { text, .. } => (text, ""),
            _ => continue,
        };
        let problem = non_empty_lines(text).find(|line| {
            is_match(&BLOCKER, line) && js_len(line) >= 15 && !is_match(&FRAGMENT, line) && is_match(&SENTENCE, line)
        });
        if let Some(line) = problem {
            let item = format!("{prefix}{}", clip_sentence(line, 150));
            if !out.contains(&item) {
                out.push(item);
            }
        }
    }
    out.truncate(5);
    out
}

/// `formatCommits(extractCommits(blocks))`.
pub(super) fn commits(blocks: &[Block]) -> Vec<String> {
    static COMMIT: Pattern = LazyLock::new(|| pattern(r"(?<![A-Za-z0-9_])git\s+commit(?![A-Za-z0-9_])"));
    static MESSAGE: Pattern = LazyLock::new(|| {
        pattern(r#"git\s+commit[^\n]*?-m\s+(?:"((?:[^"\\]|\\.)*)"|'((?:[^'\\]|\\.)*)'|\$?'((?:[^'\\]|\\.)*)')"#)
    });
    static HASHES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        [
            r"\[\S+\s+([0-9a-f]{7,12})\]",
            r"(?<![A-Za-z0-9_])[0-9a-f]{7,12}\.\.([0-9a-f]{7,12})(?![A-Za-z0-9_])",
            r"(?<![A-Za-z0-9_])([0-9a-f]{7,12})(?![A-Za-z0-9_])",
        ]
        .iter()
        .filter_map(|source| pattern(source))
        .collect()
    });
    let mut out: IndexSet<String> = IndexSet::new();
    for (i, block) in blocks.iter().enumerate() {
        let Block::ToolCall { name, args, .. } = block else { continue };
        let Some(command) = string_arg(args, "command").filter(|_| name == "bash") else { continue };
        if !is_match(&COMMIT, command) {
            continue;
        }
        let Some(found) = captures(&MESSAGE, command) else { continue };
        let Some(message) = (1..=3).find_map(|group| found.get(group)) else { continue };
        let message = message.as_str().replace("\\\"", "\"").replace("\\'", "'");
        let message = trim(trim(&message).split('\n').next().unwrap_or_default());
        let message = trim(message.split("\\n").next().unwrap_or_default());
        if message.is_empty() {
            continue;
        }
        let hash = blocks[i + 1..].iter().take(2).find_map(|next| {
            let Block::ToolResult { text, .. } = next else { return None };
            HASHES.iter().find_map(|re| {
                let found = re.captures(text).ok().flatten()?;
                found.get(1).map(|hash| hash.as_str().to_owned())
            })
        });
        out.insert(match hash {
            Some(hash) => format!("{hash}: {message}"),
            None => message.to_owned(),
        });
    }
    let skip = out.len().saturating_sub(8);
    out.into_iter().skip(skip).collect()
}

/// `longestCommonDirPrefix(paths)`: at least `/a/b/`, or empty.
fn common_dir(paths: &[&String]) -> String {
    let split: Vec<Vec<&str>> = paths.iter().filter(|p| p.starts_with('/')).map(|p| p.split('/').collect()).collect();
    if split.len() < 2 {
        return String::new();
    }
    let shortest = split.iter().map(Vec::len).min().unwrap_or(0);
    let shared = (0..shortest.saturating_sub(1)).take_while(|&i| split.iter().all(|s| s[i] == split[0][i])).count();
    if shared < 2 { String::new() } else { format!("{}/", split[0][..shared].join("/")) }
}

/// `formatFileActivity(blocks, fileOps)`.
pub(super) fn files(blocks: &[Block], read: &[String], modified: &[String]) -> Vec<String> {
    let mut read: IndexSet<String> = read.iter().cloned().collect();
    let mut modified: IndexSet<String> = modified.iter().cloned().collect();
    let mut created: IndexSet<String> = IndexSet::new();
    for block in blocks {
        let Block::ToolCall { name, args, .. } = block else { continue };
        let Some(path) = path_of(args).map(str::to_owned) else { continue };
        match name.to_lowercase().as_str() {
            "read" | "read_file" | "view" => {
                read.insert(path);
            }
            "write" | "write_file" => {
                modified.insert(path.clone());
                created.insert(path);
            }
            "edit" | "edit_file" | "multiedit" | "quick_edit" | "target_edit" | "apply_patch" => {
                modified.insert(path);
            }
            _ => {}
        }
    }
    let prefix = common_dir(&read.iter().chain(&modified).chain(&created).collect::<Vec<_>>());
    let trimmed = |set: IndexSet<String>| -> IndexSet<String> {
        set.into_iter().map(|path| path.strip_prefix(&prefix).map_or(path.clone(), str::to_owned)).collect()
    };
    let (read, modified) = (trimmed(read), trimmed(modified));
    // Every created file is also modified, and the section names it once.
    [("Modified", modified), ("Read", read)]
        .into_iter()
        .filter(|(_, paths)| !paths.is_empty())
        .map(|(label, paths)| {
            let shown = paths.iter().take(10).map(String::as_str).collect::<Vec<_>>().join(", ");
            match paths.len().checked_sub(10).filter(|more| *more > 0) {
                Some(more) => format!("{label}: {shown} (+{more} more)"),
                None => format!("{label}: {shown}"),
            }
        })
        .collect()
}

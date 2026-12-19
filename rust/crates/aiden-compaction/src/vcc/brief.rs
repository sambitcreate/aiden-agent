//! `vendor/core/brief.ts`: the rolling brief transcript.

use std::sync::LazyLock;

use super::blocks::{Block, path_of, string_arg};
use super::text::{
    Pattern, captures, clip, collapse_skill_text, head, is_match, js_len, pattern, replace_all, trim, trim_end,
};

const TRUNCATE_USER: usize = 256;
const CLOSING_HEAD_WORDS: usize = 120;
const ASSISTANT_HEAD_WORDS: usize = 80;
const ASSISTANT_TAIL_WORDS: usize = 120;
const TOOL_CALLS_PER_TURN: usize = 8;
const BASH_CAP: usize = 240;
const HEREDOC_BODY_CAP: usize = 80;

/// Words that do not count toward a budget.
const STOP_WORDS: &[&str] = &[
    "a", "an", "the", "is", "are", "was", "were", "be", "been", "being", "have", "has", "had", "do", "does", "did",
    "will", "would", "could", "should", "may", "might", "shall", "can", "need", "must", "to", "of", "in", "for", "on",
    "with", "at", "by", "from", "as", "into", "through", "during", "before", "after", "above", "below", "between",
    "under", "over", "and", "but", "or", "nor", "not", "so", "yet", "both", "either", "neither", "each", "every",
    "all", "any", "few", "more", "most", "other", "some", "such", "no", "that", "this", "these", "those", "it", "its",
    "i", "me", "my", "we", "our", "you", "your", "he", "him", "his", "she", "her", "they", "them", "their", "who",
    "which", "what", "if", "then", "than", "when", "where", "how", "just", "also",
];

/// `normalizeForTokenBudget(text)`.
fn normalize_for_budget(text: &str) -> String {
    static SPACES: Pattern = LazyLock::new(|| pattern(r"[^\S\n]+"));
    static BLANK_LINES: Pattern = LazyLock::new(|| pattern(r"\n{3,}"));
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let text = replace_all(&BLANK_LINES, &replace_all(&SPACES, &text, " "), "\n\n");
    trim(&text).to_owned()
}

/// Scripts written without spaces, where `Intl.Segmenter` splits inside a run of letters.
fn is_unspaced(c: char) -> bool {
    matches!(c, '\u{0e00}'..='\u{0eff}' | '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}')
}

/// The byte spans of the words that count toward a budget. This follows the word boundaries of
/// `Intl.Segmenter` for spaced scripts and counts each character of an unspaced script as a
/// word; only where a long text is cut depends on it.
fn significant_words(text: &str) -> Vec<(usize, usize)> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let end_of = |index: usize| chars.get(index).map_or(text.len(), |(at, _)| *at);
    let word = |index: usize| chars.get(index).is_some_and(|(_, c)| c.is_alphanumeric() || *c == '_');
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if !word(i) {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        if !is_unspaced(chars[start].1) {
            while i < chars.len() && !is_unspaced(chars[i].1) {
                let (before, c) = (chars[i - 1].1, chars[i].1);
                let joins = |test: fn(char) -> bool| {
                    test(before) && chars.get(i + 1).is_some_and(|(_, next)| test(*next) && !is_unspaced(*next))
                };
                let inside = word(i)
                    || matches!(c, '\u{300}'..='\u{36f}' | '\u{200d}')
                    || (matches!(c, '\'' | '\u{2019}' | '.' | ':') && joins(char::is_alphabetic))
                    || (matches!(c, '\'' | '.' | ',' | ';') && joins(char::is_numeric));
                if !inside {
                    break;
                }
                i += 1;
            }
        }
        let span = &text[chars[start].0..end_of(i)];
        if span.contains(char::is_alphanumeric) && !STOP_WORDS.contains(&span.to_lowercase().as_str()) {
            out.push((chars[start].0, end_of(i)));
        }
    }
    out
}

/// `truncateTokens(text, limit)`.
fn truncate_tokens(text: &str, limit: usize) -> String {
    let flat = normalize_for_budget(text);
    match significant_words(&flat).get(limit) {
        Some((start, _)) => format!("{}...(truncated)", trim_end(&flat[..*start])),
        None => flat,
    }
}

/// `truncateTokensHeadTail(text, headLimit, tailLimit)`.
fn truncate_head_tail(text: &str, head_limit: usize, tail_limit: usize) -> String {
    let flat = normalize_for_budget(text);
    let words = significant_words(&flat);
    if words.len() <= head_limit + tail_limit {
        return flat;
    }
    let head = trim_end(&flat[..words[head_limit - 1].1]);
    let tail = &flat[words[words.len() - tail_limit].0..];
    format!("{head}\n...(middle truncated)...\n{tail}")
}

/// `heredocCloseIndex(lines, i)`: the line that ends a heredoc opened on line `i`, when it exists.
pub(super) fn heredoc_close(lines: &[&str], i: usize) -> Option<usize> {
    static OPEN: Pattern = LazyLock::new(|| pattern(r#"(?<![A-Za-z0-9_)])<<-?\s*["']?([A-Za-z_][A-Za-z0-9_]*)["']?"#));
    if !lines[i].contains("<<") {
        return None;
    }
    let found = captures(&OPEN, lines[i])?;
    let terminator = found.get(1)?.as_str();
    (i + 1..lines.len()).find(|&j| trim(lines[j]) == terminator)
}

fn strip_line(line: &str) -> String {
    static CD: Pattern = LazyLock::new(|| pattern(r"^cd\s+\S+\s*&&\s*"));
    static PIPE_TAIL: Pattern = LazyLock::new(|| {
        pattern(r"\s*\|\s*(?:head|tail|sort|wc|column|tr|cut|awk|uniq|python3|node|bun)(?:\s[^|]*)?$")
    });
    let mut out = trim(&replace_all(&CD, line, "")).to_owned();
    for _ in 0..3 {
        let stripped = replace_all(&PIPE_TAIL, &out, "");
        if stripped == out {
            break;
        }
        out = stripped;
    }
    trim(&out).to_owned()
}

/// `compressBash(raw)`: heredoc bodies and preamble lines dropped, the rest joined and capped.
fn compress_bash(raw: &str) -> String {
    static TRIVIAL: Pattern = LazyLock::new(|| {
        pattern(r"^(?:set\s+[-+]|cd\s+\S+$|export\s+[A-Za-z0-9_]+=|(?:source|\.)\s+\S+|pwd$|true$|:$|#)")
    });
    static FILE_WRITER: Pattern = LazyLock::new(|| pattern(r"(?:^|[|&;]\s*)(?:cat|tee|dd)(?![A-Za-z0-9_])"));
    static BODY_NOISE: Pattern = LazyLock::new(|| {
        pattern(
            r#"^(?:import\s|from\s+\S+\s+import|require\(|const\s+[A-Za-z0-9_]+\s*=\s*require|#|//|"""|'''|"use strict"|use\s+strict|<\?php)"#,
        )
    });
    let raw_lines: Vec<&str> = raw.split('\n').collect();
    let mut lines: Vec<String> = Vec::new();
    let mut i = 0;
    while i < raw_lines.len() {
        let line = trim(raw_lines[i]);
        let mut kept = line.to_owned();
        if let Some(close) = heredoc_close(&raw_lines, i) {
            let preview = (!is_match(&FILE_WRITER, raw_lines[i]))
                .then(|| {
                    raw_lines[i + 1..close]
                        .iter()
                        .map(|body| trim(body))
                        .find(|body| !body.is_empty() && !is_match(&BODY_NOISE, body))
                })
                .flatten();
            if let Some(preview) = preview {
                kept = if js_len(preview) > HEREDOC_BODY_CAP {
                    format!("{line} {}\u{2026}", head(preview, HEREDOC_BODY_CAP - 1))
                } else {
                    format!("{line} {preview}")
                };
            }
            i = close;
        }
        if !kept.is_empty() {
            lines.push(kept);
        }
        i += 1;
    }
    let Some(first) = lines.first() else { return trim(raw).to_owned() };
    let mut chosen: Vec<String> = lines
        .iter()
        .filter(|line| !is_match(&TRIVIAL, line))
        .map(|line| strip_line(line))
        .filter(|line| !line.is_empty())
        .collect();
    if chosen.is_empty() {
        chosen = vec![strip_line(first)];
    }
    let command = chosen.join("; ");
    if js_len(&command) > BASH_CAP { format!("{}...", head(&command, BASH_CAP - 3)) } else { command }
}

/// `toolOneLiner(name, args)`.
fn tool_line(name: &str, args: &aiden_json::Object) -> String {
    let field = match name {
        "Read" | "Edit" | "Write" | "read" | "edit" | "write" => Some("file_path"),
        "Glob" | "Grep" => Some("pattern"),
        _ => None,
    };
    if let Some(value) = field.and_then(|field| string_arg(args, field)) {
        return format!("* {name} \"{value}\"");
    }
    if let Some(path) = path_of(args) {
        return format!("* {name} \"{path}\"");
    }
    if matches!(name, "bash" | "Bash") {
        let raw = string_arg(args, "command").or_else(|| string_arg(args, "description")).unwrap_or_default();
        return format!("* {name} \"{}\"", compress_bash(raw));
    }
    match string_arg(args, "query") {
        Some(query) => format!("* {name} \"{}\"", clip(query, 60)),
        None => format!("* {name}"),
    }
}

struct Section {
    user: bool,
    lines: Vec<String>,
}

fn push(sections: &mut Vec<Section>, user: bool, text: &str, reference: &str) {
    let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
    if let Some(last) = lines.last_mut() {
        last.push_str(reference);
    }
    match sections.last_mut() {
        Some(section) if section.user == user => section.lines.extend(lines),
        _ => sections.push(Section { user, lines }),
    }
}

/// `sourceIndex` of a block as its brief reference.
fn reference_of(source: &str) -> String {
    format!(" (ref:{source})")
}

/// `buildBriefSections(blocks)`.
fn sections_of(blocks: &[&Block]) -> Vec<Section> {
    static SELF_TALK: Pattern = LazyLock::new(|| pattern(r"(?i)^\s*(?:hmm|wait|actually|oh|okay|ok|well|so)[,.!\s-]+"));
    let mut sections = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        match block {
            Block::User { text } => {
                let text = truncate_tokens(&collapse_skill_text(text), TRUNCATE_USER);
                if !text.is_empty() {
                    push(&mut sections, true, &text, "");
                }
            }
            Block::Assistant { text, source } => {
                let mut raw = text.clone();
                for _ in 0..2 {
                    raw = replace_all(&SELF_TALK, &raw, "");
                }
                let closing = !matches!(
                    blocks[index + 1..].iter().find(|next| !matches!(next, Block::ToolResult { .. })),
                    Some(Block::Assistant { .. } | Block::ToolCall { .. })
                );
                let head_words = if closing { CLOSING_HEAD_WORDS } else { ASSISTANT_HEAD_WORDS };
                let text = truncate_head_tail(&raw, head_words, ASSISTANT_TAIL_WORDS);
                if !text.is_empty() {
                    push(&mut sections, false, &text, &reference_of(source));
                }
            }
            // Streaming providers can leave a call without a name.
            Block::ToolCall { name, .. } if trim(name).is_empty() => {}
            Block::ToolCall { name, args, source } => {
                let line = format!("{}{}", tool_line(name, args), reference_of(source));
                match sections.last_mut() {
                    Some(Section { user: false, lines }) => lines.push(line),
                    _ => sections.push(Section { user: false, lines: vec![line] }),
                }
            }
            // Result bodies stay out of the brief.
            Block::ToolResult { .. } => {}
        }
    }
    for section in sections.iter_mut().filter(|section| !section.user) {
        let calls = section.lines.iter().filter(|line| line.starts_with("* ")).count();
        let Some(dropped) = calls.checked_sub(TOOL_CALLS_PER_TURN).filter(|dropped| *dropped > 0) else { continue };
        let mut seen = 0;
        let mut lines = Vec::with_capacity(section.lines.len());
        for line in std::mem::take(&mut section.lines) {
            if line.starts_with("* ") {
                seen += 1;
                if seen <= dropped {
                    continue;
                }
                if seen == dropped + 1 {
                    lines.push(format!("* ({dropped} earlier tool-call entries omitted)"));
                }
            }
            lines.push(line);
        }
        section.lines = lines;
    }
    sections
}

/// `compileBrief(blocks)`.
pub(super) fn compile_brief(blocks: &[&Block]) -> String {
    let sections = sections_of(blocks);
    let only_tools = |section: &Section| !section.user && section.lines.iter().all(|line| line.starts_with("* "));
    let mut out: Vec<&str> = Vec::new();
    for (index, section) in sections.iter().enumerate() {
        if index > 0 && !(only_tools(&sections[index - 1]) && only_tools(section)) {
            out.push("");
        }
        out.push(if section.user { "[user]" } else { "[assistant]" });
        out.extend(section.lines.iter().map(String::as_str));
    }
    out.join("\n")
}

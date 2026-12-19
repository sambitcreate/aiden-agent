//! JavaScript string semantics the compiler's limits depend on (UTF-16 lengths and slices),
//! and the shared text helpers of `vendor/core/{content,sanitize,skill-collapse}.ts`.

use std::sync::LazyLock;

use fancy_regex::{Captures, Regex};

/// A pattern compiled on first use. A pattern that fails to compile never matches.
pub(super) type Pattern = LazyLock<Option<Regex>>;

pub(super) fn pattern(source: &str) -> Option<Regex> {
    Regex::new(source).ok()
}

pub(super) fn is_match(pattern: &Pattern, text: &str) -> bool {
    pattern.as_ref().is_some_and(|re| re.is_match(text).unwrap_or(false))
}

pub(super) fn captures<'t>(pattern: &Pattern, text: &'t str) -> Option<Captures<'t, str>> {
    pattern.as_ref().and_then(|re| re.captures(text).ok().flatten())
}

/// `text.replace(/…/g, with)`.
pub(super) fn replace_all(pattern: &Pattern, text: &str, with: &str) -> String {
    let Some(re) = pattern.as_ref() else { return text.to_owned() };
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for found in re.find_iter(text) {
        let Ok(found) = found else { break };
        out.push_str(&text[at..found.start()]);
        out.push_str(with);
        at = found.end();
    }
    out.push_str(&text[at..]);
    out
}

fn is_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

pub(super) fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

pub(super) fn trim_start(text: &str) -> &str {
    text.trim_start_matches(is_space)
}

pub(super) fn trim_end(text: &str) -> &str {
    text.trim_end_matches(is_space)
}

/// `text.length`.
pub(super) fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The byte offset of UTF-16 index `units`. An index inside a surrogate pair moves before it, so
/// a cut never leaves half a character.
pub(super) fn byte_at(text: &str, units: usize) -> usize {
    let mut seen = 0;
    for (byte, c) in text.char_indices() {
        if seen + c.len_utf16() > units {
            return byte;
        }
        seen += c.len_utf16();
    }
    text.len()
}

/// `text.slice(0, units)`.
pub(super) fn head(text: &str, units: usize) -> &str {
    &text[..byte_at(text, units)]
}

/// `text.lastIndexOf(" ", from)`, in UTF-16 units.
fn last_space(text: &str, from: usize) -> Option<usize> {
    let mut seen = 0;
    let mut last = None;
    for c in text.chars() {
        if seen > from {
            break;
        }
        if c == ' ' {
            last = Some(seen);
        }
        seen += c.len_utf16();
    }
    last
}

/// `clip(text, max)`: cut at a word boundary when one is near the limit.
pub(super) fn clip(text: &str, max: usize) -> &str {
    if js_len(text) <= max {
        return text;
    }
    let cut = last_space(text, max).filter(|cut| *cut as f64 > max as f64 * 0.6);
    head(text, cut.unwrap_or(max))
}

/// `clipSentence(text, max)`: cut after the last sentence end in the second half of the limit.
pub(super) fn clip_sentence(text: &str, max: usize) -> &str {
    if js_len(text) <= max {
        return text;
    }
    let mut chars = head(text, max).chars().peekable();
    let (mut seen, mut end) = (0, 0);
    while let Some(c) = chars.next() {
        seen += c.len_utf16();
        if matches!(c, '.' | '!' | '?') && chars.peek().is_none_or(|next| is_space(*next)) {
            end = seen;
        }
    }
    if end > 0 && end as f64 >= max as f64 * 0.5 { head(text, end) } else { clip(text, max) }
}

pub(super) fn non_empty_lines(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n').map(trim).filter(|line| !line.is_empty())
}

/// `sanitize(text)`: `\n` line ends, no ANSI sequences or other control characters.
pub(super) fn sanitize(text: &str) -> String {
    static ANSI: Pattern = LazyLock::new(|| pattern(r"\x1b\[[0-9;]*[A-Za-z]"));
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let text = if text.contains('\u{1b}') { replace_all(&ANSI, &text, "") } else { text };
    text.chars().filter(|c| !matches!(c, '\0'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}')).collect()
}

/// `collapseSkillLines(lines)`: one `[skill: name]` per skill, its body dropped.
pub(super) fn collapse_skill_lines(lines: Vec<&str>) -> Vec<String> {
    static OPEN: Pattern = LazyLock::new(|| pattern(r#"^-?\s*<skill\s+name="([^"]+)""#));
    static CLOSE: Pattern = LazyLock::new(|| pattern(r"^-?\s*</skill>"));
    let mut out: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut inside = false;
    for line in lines {
        if let Some(name) = captures(&OPEN, line).and_then(|found| found.get(1)) {
            inside = true;
            if !seen.iter().any(|known| known == name.as_str()) {
                seen.push(name.as_str().to_owned());
                out.push(format!("[skill: {}]", name.as_str()));
            }
        } else if inside {
            inside = !is_match(&CLOSE, line);
        } else {
            out.push(line.to_owned());
        }
    }
    out
}

/// `collapseSkillText(text)`: `<skill name="X" …>…</skill>` becomes `[skill: X]`.
pub(super) fn collapse_skill_text(text: &str) -> String {
    static OPEN: Pattern = LazyLock::new(|| pattern(r#"<skill\s+name="([^"]+)"[^>]*>"#));
    const CLOSE: &str = "</skill>";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(found) = captures(&OPEN, rest) {
        let (Some(open), Some(name)) = (found.get(0), found.get(1)) else { break };
        out.push_str(&rest[..open.start()]);
        out.push_str(&format!("[skill: {}]", name.as_str()));
        let body = &rest[open.end()..];
        rest = body.find(CLOSE).map_or("", |at| &body[at + CLOSE.len()..]);
    }
    out.push_str(rest);
    out
}

/// `wrapLongLines(text)`: lines of at most 120 characters, list indents kept.
pub(super) fn wrap_long_lines(text: &str) -> String {
    static INDENT: Pattern = LazyLock::new(|| pattern(r"^\s*(?:[-*]\s+|[0-9]+\.\s+)?"));
    const MAX: usize = 120;
    let mut out: Vec<String> = Vec::new();
    for line in text.split('\n') {
        if js_len(line) <= MAX {
            out.push(line.to_owned());
            continue;
        }
        let indent = captures(&INDENT, line).and_then(|found| found.get(0)).map_or(0, |found| js_len(found.as_str()));
        let continuation = " ".repeat(indent.min(8));
        let mut prefix = "";
        let mut remaining = line;
        while prefix.len() + js_len(remaining) > MAX {
            let available = (MAX - prefix.len()).max(20);
            let split = last_space(remaining, available).filter(|at| *at >= available / 2).unwrap_or(available);
            let at = byte_at(remaining, split);
            out.push(format!("{prefix}{}", trim_end(&remaining[..at])));
            remaining = trim_start(&remaining[at..]);
            prefix = &continuation;
        }
        if !remaining.is_empty() {
            out.push(format!("{prefix}{remaining}"));
        }
    }
    out.join("\n")
}

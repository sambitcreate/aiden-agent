//! Editing a page's words in place (`renderer/shared/design-canvas/text-edit.ts`).

use std::sync::LazyLock;

use aiden_core::utf16_len;
use aiden_shared::js::is_js_whitespace;
use regex::Regex;
use serde::{Deserialize, Serialize};

/// One changed text node reported by a page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignTextChange {
    /// Text as originally decoded from the page.
    pub before: String,
    /// Replacement text.
    pub after: String,
}

/// Reason why a text edit plan could not be applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DesignTextEditFailure {
    /// Text node was not found.
    NotFound,
    /// Multiple matching text nodes exist.
    Ambiguous,
    /// No real changes were requested.
    Unchanged,
    /// Too many changes or text exceeds character limit.
    TooLong,
}

/// Result of `plan_design_text_edit`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesignTextEditPlan {
    /// Planned updated HTML source.
    Ok {
        /// Updated source string.
        source: String,
    },
    /// Edit could not be safely applied.
    Err {
        /// Failure reason.
        reason: DesignTextEditFailure,
    },
}

/// Stamp context pointing at an element's `data-aiden-src` and the page's file path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesignTextStamp<'a> {
    /// Nearest `data-aiden-src` stamp on the edited element.
    pub stamp: Option<&'a str>,
    /// Workspace-relative file path of the page.
    pub path: &'a str,
}

/// Limits enforced by `plan_design_text_edit`.
pub struct DesignTextEditLimits;

impl DesignTextEditLimits {
    /// Most text nodes one edit changes.
    pub const CHANGES: usize = 20;
    /// Longest old or new text in one change (in UTF-16 code units).
    pub const CHARS: usize = 4000;
    /// How many lines after a stamp the text may start on.
    pub const STAMP_LINES: usize = 30;
}

const RAW_TEXT_TAGS: [&str; 5] = ["script", "style", "title", "textarea", "template"];
const VOID_TAGS: [&str; 13] =
    ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr"];

static TAG_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)<(/?)([a-z][a-z0-9-]*)\b([^>]*)>").ok());
static SRC_ATTR_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"(?i)\sdata-aiden-src\s*=\s*(?:"([^"]*)"|'([^']*)')"#).ok());

fn entity_alternative(ch: char) -> Option<&'static str> {
    match ch {
        '&' => Some("(?:&amp;|&#0*38;|&#x0*26;|&)"),
        '<' => Some("(?:&lt;|&#0*60;|&#x0*3c;)"),
        '>' => Some("(?:&gt;|&#0*62;|&#x0*3e;|>)"),
        '"' => Some(r#"(?:&quot;|&#0*34;|&#x0*22;|")"#),
        '\'' => Some("(?:&apos;|&#0*39;|&#x0*27;|')"),
        '\u{00a0}' => Some("(?:&nbsp;|&#0*160;|&#x0*a0;|\u{00a0})"),
        _ => None,
    }
}

fn markup_pattern(text: &str) -> String {
    let mut pattern = String::with_capacity(text.len() * 2);
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if is_js_whitespace(ch) && ch != '\u{00a0}' {
            while index < chars.len() && is_js_whitespace(chars[index]) && chars[index] != '\u{00a0}' {
                index += 1;
            }
            // Match one or more JS whitespace chars (including vertical tab / form feed / Unicode spaces).
            pattern.push_str(
                r"[\t\n\x0b\x0c\r \x{a0}\x{1680}\x{2000}-\x{200a}\x{2028}\x{2029}\x{202f}\x{205f}\x{3000}\x{feff}]+",
            );
            continue;
        }
        if let Some(alt) = entity_alternative(ch) {
            pattern.push_str(alt);
        } else {
            let mut buf = [0u8; 4];
            pattern.push_str(&regex::escape(ch.encode_utf8(&mut buf)));
        }
        index += 1;
    }
    pattern
}

/// Text written back into markup: only what has to be escaped is.
pub fn escape_design_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\u{00a0}' => out.push_str("&nbsp;"),
            _ => out.push(ch),
        }
    }
    out
}

fn is_ascii_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn find_raw_close(source: &str, from: usize, tag: &str) -> Option<usize> {
    let bytes = source.as_bytes();
    let tag_bytes = tag.as_bytes();
    let mut pos = from;
    while pos + 2 + tag_bytes.len() < bytes.len() {
        let rel = source[pos..].find("</")?;
        let start = pos + rel;
        let name_start = start + 2;
        let name_end = name_start + tag_bytes.len();
        if name_end <= bytes.len() && bytes[name_start..name_end].eq_ignore_ascii_case(tag_bytes) {
            let mut rest = name_end;
            while rest < bytes.len() {
                if let Some(ch) = source[rest..].chars().next()
                    && is_js_whitespace(ch)
                {
                    rest += ch.len_utf8();
                } else {
                    break;
                }
            }
            if rest < bytes.len() && bytes[rest] == b'>' {
                return Some(rest + 1);
            }
        }
        pos = start + 2;
    }
    None
}

/// Ranges of the file where page text never is: tags, comments, scripts, styles and the title.
fn excluded_ranges(source: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let bytes = source.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let Some(rel) = source[i..].find('<') else {
            break;
        };
        let start = i + rel;
        if source[start..].starts_with("<!--") {
            let end = match source[start + 4..].find("-->") {
                Some(close) => start + 4 + close + 3,
                None => bytes.len(),
            };
            ranges.push((start, end));
            i = end;
            continue;
        }
        // Check raw-text elements: <(script|style|title|textarea|template)\b...
        let mut matched_raw: Option<&str> = None;
        for raw_tag in RAW_TEXT_TAGS {
            let name_start = start + 1;
            let name_end = name_start + raw_tag.len();
            if name_end <= bytes.len() && bytes[name_start..name_end].eq_ignore_ascii_case(raw_tag.as_bytes()) {
                let boundary = name_end == bytes.len() || !is_ascii_word_byte(bytes[name_end]);
                if boundary {
                    matched_raw = Some(raw_tag);
                    break;
                }
            }
        }
        if let Some(raw_tag) = matched_raw {
            let end = find_raw_close(source, start + 1 + raw_tag.len(), raw_tag).unwrap_or(bytes.len());
            ranges.push((start, end));
            i = end;
            continue;
        }
        let end = match source[start + 1..].find('>') {
            Some(gt) => start + 1 + gt + 1,
            None => bytes.len(),
        };
        ranges.push((start, end));
        i = end;
    }
    ranges
}

fn line_at(source: &str, index: usize) -> usize {
    1 + source[..index].bytes().filter(|&b| b == b'\n').count()
}

/// A stamp's line: `design/hero.html:12` is line 12, when it names this file.
pub fn stamp_line(stamp: Option<&str>, path: &str) -> Option<usize> {
    let stamp = stamp?;
    let at = stamp.rfind(':')?;
    if at == 0 || &stamp[..at] != path {
        return None;
    }
    let rest = &stamp[at + 1..];
    if rest.is_empty() {
        return None;
    }
    // JS `Number(rest)` accepts leading/trailing spaces and decimal notation, then checks `Number.isInteger(line) && line > 0`.
    let n: f64 = aiden_shared::js::trim(rest).parse().ok()?;
    if n.is_finite() && n.fract() == 0.0 && n > 0.0 && n <= 9_007_199_254_740_991.0 { Some(n as usize) } else { None }
}

fn stamped_ranges(source: &str, stamp: &str, excluded: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let Some(tag_re) = TAG_RE.as_ref() else {
        return Vec::new();
    };
    let Some(attr_re) = SRC_ATTR_RE.as_ref() else {
        return Vec::new();
    };
    let mut skip = 0usize;
    let mut in_excluded = |index: usize| -> bool {
        while skip < excluded.len() && excluded[skip].1 <= index {
            skip += 1;
        }
        skip < excluded.len() && excluded[skip].0 < index
    };
    let mut open: Vec<(String, Option<String>)> = Vec::new();
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut from: Option<usize> = None;

    let track =
        |at: usize, open: &[(String, Option<String>)], from: &mut Option<usize>, ranges: &mut Vec<(usize, usize)>| {
            let inside = open.last().and_then(|(_, s)| s.as_deref()) == Some(stamp);
            if inside && from.is_none() {
                *from = Some(at);
            }
            if !inside && let Some(start) = *from {
                if at > start {
                    ranges.push((start, at));
                }
                *from = None;
            }
        };

    for caps in tag_re.captures_iter(source) {
        let Some(full) = caps.get(0) else {
            continue;
        };
        if in_excluded(full.start()) {
            continue;
        }
        let slash = caps.get(1).map_or("", |m| m.as_str());
        let name = caps.get(2).map_or("", |m| m.as_str()).to_ascii_lowercase();
        let attrs = caps.get(3).map_or("", |m| m.as_str());
        if RAW_TEXT_TAGS.contains(&name.as_str()) {
            continue;
        }
        if slash == "/" {
            if let Some(idx) = open.iter().rposition(|(n, _)| n == &name) {
                open.truncate(idx);
                track(full.start(), &open, &mut from, &mut ranges);
            }
            continue;
        }
        if VOID_TAGS.contains(&name.as_str()) || attrs.ends_with('/') {
            continue;
        }
        let own = attr_re.captures(attrs).and_then(|c| c.get(1).or_else(|| c.get(2)).map(|m| m.as_str().to_owned()));
        let effective = own.or_else(|| open.last().and_then(|(_, s)| s.clone()));
        open.push((name, effective));
        track(full.end(), &open, &mut from, &mut ranges);
    }
    if let Some(start) = from
        && source.len() > start
    {
        ranges.push((start, source.len()));
    }
    ranges
}

enum Where<'a> {
    Line(usize),
    Stamp(&'a str),
}

enum FindResult {
    Found { start: usize, end: usize },
    NotFound,
    Ambiguous,
}

fn find_once(source: &str, before: &str, where_cond: Option<Where<'_>>) -> FindResult {
    let pattern = markup_pattern(before);
    if pattern.is_empty() {
        return FindResult::NotFound;
    }
    let Ok(search) = Regex::new(&pattern) else {
        return FindResult::NotFound;
    };
    let excluded = excluded_ranges(source);
    let inside = |start: usize, end: usize| excluded.iter().any(|&(from, to)| start < to && end > from);
    let stamped = match where_cond {
        Some(Where::Stamp(stamp)) => {
            let r = stamped_ranges(source, stamp, &excluded);
            if r.is_empty() {
                return FindResult::NotFound;
            }
            Some(r)
        }
        _ => None,
    };
    let mut found: Option<(usize, usize)> = None;
    for m in search.find_iter(source) {
        let start = m.start();
        let end = m.end();
        if inside(start, end) {
            continue;
        }
        if start > 0 && source.as_bytes()[start - 1] != b'>' {
            continue;
        }
        if end < source.len() && source.as_bytes()[end] != b'<' {
            continue;
        }
        if let Some(Where::Line(line)) = where_cond {
            let at = line_at(source, start);
            if at < line || at > line + DesignTextEditLimits::STAMP_LINES {
                continue;
            }
        }
        if let Some(ref ranges) = stamped
            && !ranges.iter().any(|&(from, to)| start >= from && end <= to)
        {
            continue;
        }
        if found.is_some() {
            return FindResult::Ambiguous;
        }
        found = Some((start, end));
    }
    match found {
        Some((start, end)) => FindResult::Found { start, end },
        None => FindResult::NotFound,
    }
}

/// Writes each change into the file's source, in order. Every change must be found exactly once,
/// or nothing is changed.
pub fn plan_design_text_edit(
    source: &str,
    changes: &[DesignTextChange],
    stamp: Option<DesignTextStamp<'_>>,
) -> DesignTextEditPlan {
    let line = stamp.and_then(|s| stamp_line(s.stamp, s.path));
    let real: Vec<&DesignTextChange> = changes.iter().filter(|c| c.before != c.after).collect();
    if real.is_empty() {
        return DesignTextEditPlan::Err { reason: DesignTextEditFailure::Unchanged };
    }
    if real.len() > DesignTextEditLimits::CHANGES
        || real.iter().any(|c| {
            utf16_len(&c.before) > DesignTextEditLimits::CHARS || utf16_len(&c.after) > DesignTextEditLimits::CHARS
        })
    {
        return DesignTextEditPlan::Err { reason: DesignTextEditFailure::TooLong };
    }
    let mut next = source.to_owned();
    for change in real {
        if aiden_shared::js::trim(&change.before).is_empty() {
            return DesignTextEditPlan::Err { reason: DesignTextEditFailure::NotFound };
        }
        let mut at = find_once(&next, &change.before, line.map(Where::Line));
        if matches!(at, FindResult::NotFound)
            && line.is_some()
            && let Some(raw_stamp) = stamp.and_then(|s| s.stamp)
        {
            at = find_once(&next, &change.before, Some(Where::Stamp(raw_stamp)));
        }
        match at {
            FindResult::NotFound => return DesignTextEditPlan::Err { reason: DesignTextEditFailure::NotFound },
            FindResult::Ambiguous => return DesignTextEditPlan::Err { reason: DesignTextEditFailure::Ambiguous },
            FindResult::Found { start, end } => {
                let escaped = escape_design_text(&change.after);
                next = format!("{}{}{}", &next[..start], escaped, &next[end..]);
            }
        }
    }
    DesignTextEditPlan::Ok { source: next }
}

/// The same changes the other way round: what Undo writes.
pub fn reverse_design_text_changes(changes: &[DesignTextChange]) -> Vec<DesignTextChange> {
    changes.iter().rev().map(|c| DesignTextChange { before: c.after.clone(), after: c.before.clone() }).collect()
}

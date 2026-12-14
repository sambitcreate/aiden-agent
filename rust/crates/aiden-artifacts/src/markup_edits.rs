//! Small text edits to a saved page's or visual's markup (`main/services/markup-edits.ts`).

use serde::{Deserialize, Serialize};

/// `MAX_MARKUP_EDITS`.
pub const MAX_MARKUP_EDITS: usize = 32;
const EXCERPT_CHARS: usize = 60;

/// One `{ old, new }` replacement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkupEdit {
    /// Exact text to replace.
    pub old: String,
    /// Replacement text (`""` removes it).
    pub new: String,
}

/// UTF-16 length of a Rust `&str`.
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Maps a UTF-16 code-unit index `at` (clamped) onto a valid UTF-8 byte boundary, stepping back
/// off the low surrogate of a surrogate pair (matching JS `safeCut`).
pub fn safe_cut_byte_index(text: &str, max_utf16: usize) -> usize {
    let mut units = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        let len = ch.len_utf16();
        if units == max_utf16 {
            return byte_idx;
        }
        if units + len > max_utf16 {
            // Would fall inside a surrogate pair -> step back to before this char.
            return byte_idx;
        }
        units += len;
    }
    text.len()
}

/// Slice from the end by UTF-16 code units, moving forward past a surrogate pair if `from` falls inside one.
fn slice_from_utf16_end(text: &str, keep_units: usize) -> &str {
    let total = utf16_len(text);
    if total <= keep_units {
        return text;
    }
    let from = total - keep_units;
    let mut units = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if units >= from {
            return &text[byte_idx..];
        }
        units += ch.len_utf16();
    }
    ""
}

fn excerpt(text: &str, from_end: bool) -> String {
    let mut collapsed = String::with_capacity(text.len());
    let mut in_space = false;
    for ch in text.chars() {
        if ch == ' ' || ch == '\t' {
            if !in_space {
                collapsed.push(' ');
                in_space = true;
            }
        } else {
            in_space = false;
            collapsed.push(ch);
        }
    }
    let display = if utf16_len(&collapsed) <= EXCERPT_CHARS {
        collapsed
    } else if !from_end {
        let end = safe_cut_byte_index(&collapsed, EXCERPT_CHARS - 1);
        format!("{}…", &collapsed[..end])
    } else {
        format!("…{}", slice_from_utf16_end(&collapsed, EXCERPT_CHARS - 1))
    };
    serde_json::to_string(&display).unwrap_or_else(|_| "\"\"".to_owned())
}

/// `parseMarkupEdits(value)`: reads `edits` from a tool call or returns an error string.
pub fn parse_markup_edits(value: Option<&serde_json::Value>) -> Result<Vec<MarkupEdit>, String> {
    let Some(arr) = value.and_then(serde_json::Value::as_array) else {
        return Err("edits must be a list of one or more { old, new } replacements.".to_owned());
    };
    if arr.is_empty() {
        return Err("edits must be a list of one or more { old, new } replacements.".to_owned());
    }
    if arr.len() > MAX_MARKUP_EDITS {
        return Err(format!("edits can hold at most {MAX_MARKUP_EDITS} replacements; send the whole markup instead."));
    }
    let mut out = Vec::with_capacity(arr.len());
    for (index, entry) in arr.iter().enumerate() {
        let obj = entry.as_object();
        let old = obj.and_then(|o| o.get("old")).and_then(serde_json::Value::as_str);
        if old.is_none_or(str::is_empty) {
            return Err(format!("edits[{index}] needs old: the exact text to replace, copied from the markup."));
        }
        let new = obj.and_then(|o| o.get("new")).and_then(serde_json::Value::as_str);
        let Some(new) = new else {
            return Err(format!("edits[{index}] needs new: the text to put in its place (\"\" removes it)."));
        };
        out.push(MarkupEdit { old: old.unwrap_or_default().to_owned(), new: new.to_owned() });
    }
    Ok(out)
}

/// Convert UTF-16 code units of a string (for matching JS `edits` that may contain unpaired surrogates
/// or CRLF boundaries) — on valid Rust UTF-8 strings, every char is either 1 or 2 UTF-16 units.
/// Normalizes CRLF and lone CR to LF, recording the byte offset in `text` for each byte of `out`.
fn lf_only(text: &str) -> (String, Vec<usize>) {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut from = Vec::with_capacity(text.len() + 1);
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            from.push(i);
            out.push('\n');
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
            } else {
                i += 1;
            }
        } else {
            let ch = text[i..].chars().next().unwrap_or('\0');
            let len = ch.len_utf8();
            for offset in 0..len {
                from.push(i + offset);
            }
            out.push(ch);
            i += len;
        }
    }
    from.push(bytes.len());
    (out, from)
}

fn has_line_break(text: &str) -> bool {
    text.as_bytes().iter().any(|&b| b == b'\r' || b == b'\n')
}

fn inside_line_break(text: &str, at: usize) -> bool {
    let b = text.as_bytes();
    at > 0 && at < b.len() && b[at - 1] == b'\r' && b[at] == b'\n'
}

fn exact_matches(haystack: &str, needle: &str) -> Vec<usize> {
    if needle.is_empty() {
        return Vec::new();
    }
    let mut starts = Vec::new();
    let mut pos = 0usize;
    while pos <= haystack.len() {
        let Some(found) = haystack[pos..].find(needle) else { break };
        let at = pos + found;
        starts.push(at);
        // Advance by one char to find overlapping occurrences (matches JS `indexOf(text, at + 1)`).
        if let Some(ch) = haystack[at..].chars().next() {
            pos = at + ch.len_utf8();
        } else {
            break;
        }
    }
    starts
}

fn only_crlf(text: &str) -> bool {
    if !text.contains("\r\n") {
        return false;
    }
    let b = text.as_bytes();
    for (i, &byte) in b.iter().enumerate() {
        if byte == b'\r' && b.get(i + 1) != Some(&b'\n') {
            return false;
        }
        if byte == b'\n' && (i == 0 || b[i - 1] != b'\r') {
            return false;
        }
    }
    true
}

fn replace_line_breaks(text: &str, eol: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            out.push_str(eol);
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
            } else {
                i += 1;
            }
        } else if bytes[i] == b'\n' {
            out.push_str(eol);
            i += 1;
        } else {
            let ch = text[i..].chars().next().unwrap_or('\0');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn first_line_break(text: &str) -> Option<&'static str> {
    let b = text.as_bytes();
    for (i, &byte) in b.iter().enumerate() {
        if byte == b'\r' {
            return Some(if b.get(i + 1) == Some(&b'\n') { "\r\n" } else { "\r" });
        }
        if byte == b'\n' {
            return Some("\n");
        }
    }
    None
}

struct Located {
    count: usize,
    alike: bool,
    start: usize,
    end: usize,
    text: String,
    half_line_break: bool,
}

fn locate(markup: &str, old: &str, replacement: &str) -> Located {
    let breaks = has_line_break(markup) && has_line_break(old);
    let page = breaks.then(|| lf_only(markup));
    let wanted = if breaks { lf_only(old).0 } else { String::new() };
    let count = page.as_ref().map_or(0, |(text, _)| exact_matches(text, &wanted).len());
    let exact = exact_matches(markup, old);
    let whole: Vec<usize> = exact
        .iter()
        .copied()
        .filter(|&at| !inside_line_break(markup, at) && !inside_line_break(markup, at + old.len()))
        .collect();
    if !whole.is_empty() || page.is_none() {
        let start = whole.first().copied().unwrap_or(0);
        let text = if only_crlf(markup) { replace_line_breaks(replacement, "\r\n") } else { replacement.to_owned() };
        if whole.len() == 1 && count > 1 {
            return Located { count, alike: true, start, end: start + old.len(), text, half_line_break: false };
        }
        return Located {
            count: whole.len(),
            alike: false,
            start,
            end: if whole.is_empty() { 0 } else { start + old.len() },
            text,
            half_line_break: false,
        };
    }
    if let Some(&half) = exact.iter().find(|&&at| inside_line_break(markup, at + old.len())) {
        return Located {
            count: 1,
            alike: false,
            start: half,
            end: half + old.len(),
            text: replacement.to_owned(),
            half_line_break: true,
        };
    }
    let (page_text, page_from) = page.unwrap_or_default();
    let Some(at) = page_text.find(&wanted) else {
        return Located {
            count: 0,
            alike: true,
            start: 0,
            end: 0,
            text: replacement.to_owned(),
            half_line_break: false,
        };
    };
    let start = page_from.get(at).copied().unwrap_or(0);
    let end = page_from.get(at + wanted.len()).copied().unwrap_or(markup.len());
    let eol = first_line_break(&markup[start..end]).or_else(|| first_line_break(markup)).unwrap_or("\n");
    Located { count, alike: true, start, end, text: replace_line_breaks(replacement, eol), half_line_break: false }
}

/// `applyMarkupEdits(markup, edits, retry)`.
pub fn apply_markup_edits(markup: &str, edits: &[MarkupEdit], retry: &str) -> Result<String, String> {
    let mut next = markup.to_owned();
    for (index, edit) in edits.iter().enumerate() {
        let found = locate(&next, &edit.old, &edit.new);
        let after = if index > 0 { " (as the edits before it left it)" } else { "" };
        if found.count != 1 {
            let why = if found.count == 0 {
                "was not found".to_owned()
            } else {
                let alike = if found.alike { " with its line breaks and the markup's read alike" } else { "" };
                format!("was found {} times{alike}; add surrounding text to old so it matches one place", found.count)
            };
            return Err(format!(
                "edits[{index}] old {} {why} in the markup{after}. Nothing was changed. {retry}",
                excerpt(&edit.old, false)
            ));
        }
        if found.half_line_break {
            return Err(format!(
                "edits[{index}] old {} ends between the \\r and \\n of a line break in the markup{after}; include the whole line break in old, or leave it out. Nothing was changed. {retry}",
                excerpt(&edit.old, true)
            ));
        }
        let mut updated = String::with_capacity(next.len() - (found.end - found.start) + found.text.len());
        updated.push_str(&next[..found.start]);
        updated.push_str(&found.text);
        updated.push_str(&next[found.end..]);
        next = updated;
    }
    Ok(next)
}

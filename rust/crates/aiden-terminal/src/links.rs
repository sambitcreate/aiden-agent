//! Terminal URL and file-path link detection (`renderer/lib/ghostty-terminal/terminal-links.ts`
//! and `surface.ts` link resolution across wrapped lines and wide characters).

use crate::vt::{CellPoint, ScreenLine, WIDE_CONTINUATION, char_width};

/// Kind of link detected in terminal output (`TerminalLinkKind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalLinkKind {
    Url,
    Path,
}

/// One detected link match within a logical line (`TerminalLinkMatch`), using char indices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalLinkMatch {
    pub kind: TerminalLinkKind,
    pub text: String,
    pub start: usize,
    pub end: usize,
}

/// Inclusive cell range covering a link in visible grid coordinates (`TerminalLinkRange`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalLinkRange {
    pub start: CellPoint,
    pub end: CellPoint,
}

/// A resolved link at a specific grid position (`TerminalLinkWithRange`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalLinkWithRange {
    pub kind: TerminalLinkKind,
    pub text: String,
    pub range: TerminalLinkRange,
}

/// Returns `true` when `value` starts with `http://` or `https://` (case-insensitive).
pub fn is_terminal_url(value: &str) -> bool {
    let bytes = value.as_bytes();
    (bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://"))
        || (bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://"))
}

/// Returns `true` when the host navigation predicate allows activating `text` (`isTerminalLinkActivatable`).
pub fn is_terminal_link_activatable(text: &str, can_activate: impl Fn(&str) -> bool) -> bool {
    can_activate(text)
}

/// Returns `true` when the pointer click modifiers match the platform link-activation gesture:
/// `Cmd+Click` on macOS, `Ctrl+Click` elsewhere (`isTerminalLinkPointerGesture`). `meta` is the
/// Command or Super key itself, never the platform's primary modifier.
pub fn is_terminal_link_pointer_gesture(mac: bool, meta: bool, ctrl: bool) -> bool {
    if mac { meta && !ctrl } else { ctrl && !meta }
}

fn is_token_delimiter(c: char) -> bool {
    c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '<' | '>')
}

fn trim_closing_delimiters(value: &str) -> &str {
    let mut out = value.trim_end_matches(['.', ',', ';', '!', '?']);
    if out.is_empty() {
        return out;
    }
    for (open, close) in [('(', ')'), ('[', ']'), ('{', '}')] {
        while out.ends_with(close) {
            let opens = out.chars().filter(|&c| c == open).count();
            let closes = out.chars().filter(|&c| c == close).count();
            if opens >= closes {
                break;
            }
            out = &out[..out.len() - close.len_utf8()];
        }
    }
    out
}

fn overlaps(a_start: usize, a_end: usize, b_start: usize, b_end: usize) -> bool {
    a_start < b_end && b_start < a_end
}

fn is_path_segment_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')
}

/// Finds all `http://` / `https://` URLs and file paths in `line`, matching TS `extractTerminalLinks`.
/// `start` and `end` are Unicode scalar (`char`) indices in `line`.
pub fn extract_terminal_links(line: &str) -> Vec<TerminalLinkMatch> {
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let mut url_matches: Vec<TerminalLinkMatch> = Vec::new();

    // 1. Collect http:// and https:// URLs.
    let mut i = 0;
    while i < chars.len() {
        let byte_start = chars[i].0;
        let rest = &line[byte_start..];
        if is_terminal_url(rest) {
            let mut j = i;
            while j < chars.len() && !is_token_delimiter(chars[j].1) {
                j += 1;
            }
            let byte_end = if j < chars.len() { chars[j].0 } else { line.len() };
            let raw = &line[byte_start..byte_end];
            let trimmed = trim_closing_delimiters(raw);
            let min_len =
                if trimmed.len() >= 8 && trimmed.as_bytes()[..8].eq_ignore_ascii_case(b"https://") { 8 } else { 7 };
            if trimmed.len() > min_len {
                let end = i + trimmed.chars().count();
                if !url_matches.iter().any(|m| overlaps(i, end, m.start, m.end)) {
                    url_matches.push(TerminalLinkMatch {
                        kind: TerminalLinkKind::Url,
                        text: trimmed.to_owned(),
                        start: i,
                        end,
                    });
                }
            }
            i = j;
            continue;
        }
        i += 1;
    }

    // 2. Collect file paths:
    //    - Prefixed: `~/...`, `./...`, `../...`, `/...`, `C:\...`, `C:/...`, `\\...`
    //    - Relative with slash: `a/b` with optional `:line[:col]`
    let mut path_matches: Vec<TerminalLinkMatch> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let byte_start = chars[i].0;
        let rest = &line[byte_start..];

        let prefixed_len = match_prefixed_path(rest);
        let rel_len = if prefixed_len.is_none() { match_relative_path(rest) } else { None };
        let Some(raw_bytes) = prefixed_len.or(rel_len) else {
            i += 1;
            continue;
        };

        let raw = &rest[..raw_bytes];
        let trimmed = trim_closing_delimiters(raw);
        let raw_chars = raw.chars().count();
        if !trimmed.is_empty() && !is_terminal_url(trimmed) {
            let end = i + trimmed.chars().count();
            let collides = url_matches.iter().chain(path_matches.iter()).any(|m| overlaps(i, end, m.start, m.end));
            if !collides {
                path_matches.push(TerminalLinkMatch {
                    kind: TerminalLinkKind::Path,
                    text: trimmed.to_owned(),
                    start: i,
                    end,
                });
            }
        }
        i += raw_chars.max(1);
    }

    let mut all = url_matches;
    all.extend(path_matches);
    all.sort_by_key(|m| m.start);
    all
}

fn match_prefixed_path(rest: &str) -> Option<usize> {
    let prefix_len = if rest.starts_with("~/") || rest.starts_with("./") || rest.starts_with("\\\\") {
        2
    } else if rest.starts_with("../") {
        3
    } else if rest.starts_with('/') {
        1
    } else if rest.len() >= 3
        && rest.as_bytes()[0].is_ascii_alphabetic()
        && rest.as_bytes()[1] == b':'
        && matches!(rest.as_bytes()[2], b'/' | b'\\')
    {
        3
    } else {
        return None;
    };
    let mut end = prefix_len;
    for (off, ch) in rest[prefix_len..].char_indices() {
        if is_token_delimiter(ch) {
            break;
        }
        end = prefix_len + off + ch.len_utf8();
    }
    (end > prefix_len).then_some(end)
}

fn match_relative_path(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() && is_path_segment_char(bytes[pos] as char) {
        pos += 1;
    }
    if pos == 0 {
        return None;
    }
    let mut slashes = 0usize;
    while pos < bytes.len() && bytes[pos] == b'/' {
        let seg_start = pos + 1;
        let mut seg_end = seg_start;
        while seg_end < bytes.len() && is_path_segment_char(bytes[seg_end] as char) {
            seg_end += 1;
        }
        if seg_end == seg_start {
            break;
        }
        slashes += 1;
        pos = seg_end;
    }
    if slashes == 0 {
        return None;
    }
    // Optional `:line` or `:line:col` suffix.
    for _ in 0..2 {
        if pos < bytes.len() && bytes[pos] == b':' {
            let d_start = pos + 1;
            let mut d_end = d_start;
            while d_end < bytes.len() && bytes[d_end].is_ascii_digit() {
                d_end += 1;
            }
            if d_end > d_start {
                pos = d_end;
            } else {
                break;
            }
        }
    }
    Some(pos)
}

/// One visual row participating in a wrapped logical line, mapping logical char indices to grid columns.
struct WrappedSegment {
    row_index: usize,
    /// For each character in this segment's text: `(col_start, col_end_inclusive)`.
    char_cols: Vec<(usize, usize)>,
    start_char: usize,
    end_char: usize,
}

fn row_text_and_cols(line: &ScreenLine, trim_right: bool) -> (String, Vec<(usize, usize)>) {
    let mut text = String::new();
    let mut char_cols = Vec::new();
    let mut col = 0usize;
    while col < line.cells.len() {
        let ch = line.cells[col].ch;
        if ch == WIDE_CONTINUATION {
            col += 1;
            continue;
        }
        let width = char_width(ch).max(1);
        let col_end = (col + width - 1).min(line.cells.len().saturating_sub(1));
        text.push(ch);
        char_cols.push((col, col_end));
        col += width;
    }
    if trim_right {
        while text.ends_with(' ') {
            text.pop();
            char_cols.pop();
        }
    }
    (text, char_cols)
}

/// Resolves an explicit OSC 8 hyperlink or detected URL/path at `(row_index, col)` in `lines`,
/// handling wrapped logical lines and wide characters (`terminalLinkAtPositionWithRange`).
/// `lines` are taken as the whole logical text: use [`terminal_link_at_viewport_position`] when
/// they are a viewport whose first row may continue a line scrolled above it.
pub fn terminal_link_at_position(
    lines: &[ScreenLine],
    row_index: usize,
    col: usize,
    can_activate: impl Fn(&str) -> bool,
) -> Option<TerminalLinkWithRange> {
    terminal_link_at_viewport_position(lines, false, row_index, col, can_activate)
}

/// [`terminal_link_at_position`] over viewport rows. `head_continues_above` says the first row
/// continues a soft-wrapped line whose head is above the viewport. As `surface.ts`, a link whose
/// head or tail lies outside the viewport never resolves, so a truncated match cannot activate as
/// a different, complete link.
pub fn terminal_link_at_viewport_position(
    lines: &[ScreenLine],
    head_continues_above: bool,
    row_index: usize,
    col: usize,
    can_activate: impl Fn(&str) -> bool,
) -> Option<TerminalLinkWithRange> {
    let anchor = lines.get(row_index)?;
    if col >= anchor.cells.len() {
        return None;
    }

    // 1. Explicit OSC 8 hyperlink at this cell takes priority.
    if let Some(uri) = anchor.hyperlink_at(col) {
        if !is_terminal_link_activatable(uri, &can_activate) {
            return None;
        }
        let mut start_col = col;
        while start_col > 0 && anchor.hyperlink_at(start_col - 1) == Some(uri) {
            start_col -= 1;
        }
        let mut end_col = col;
        while end_col + 1 < anchor.cells.len() && anchor.hyperlink_at(end_col + 1) == Some(uri) {
            end_col += 1;
        }
        let kind = if is_terminal_url(uri) { TerminalLinkKind::Url } else { TerminalLinkKind::Path };
        return Some(TerminalLinkWithRange {
            kind,
            text: uri.to_owned(),
            range: TerminalLinkRange {
                start: CellPoint { row: row_index, col: start_col },
                end: CellPoint { row: row_index, col: end_col },
            },
        });
    }

    // 2. Collect the wrapped logical line containing `row_index`.
    // In `VtScreen`, `lines[r].wrapped == true` means row `r` soft-wrapped onto row `r + 1`.
    let mut start_row = row_index;
    while start_row > 0 && lines[start_row - 1].wrapped {
        start_row -= 1;
    }

    // Only viewport rows are available: a wrapped line whose head scrolled above the viewport
    // would resolve a truncated match into a wrong link.
    if start_row == 0 && head_continues_above {
        return None;
    }

    let mut segments: Vec<WrappedSegment> = Vec::new();
    let mut full_text = String::new();
    let mut next_char = 0usize;
    let mut continues_below_viewport = false;
    let mut r = start_row;
    while r < lines.len() {
        let has_continuation = lines[r].wrapped && r + 1 < lines.len();
        continues_below_viewport = lines[r].wrapped && r + 1 == lines.len();
        let (seg_text, char_cols) = row_text_and_cols(&lines[r], !has_continuation);
        let len = char_cols.len();
        full_text.push_str(&seg_text);
        segments.push(WrappedSegment { row_index: r, char_cols, start_char: next_char, end_char: next_char + len });
        next_char += len;
        if !has_continuation {
            break;
        }
        r += 1;
    }

    let anchor_seg = segments.iter().find(|s| s.row_index == row_index)?;
    let local_char_idx = anchor_seg.char_cols.iter().position(|&(c_start, c_end)| col >= c_start && col <= c_end)?;
    let logical_char = anchor_seg.start_char + local_char_idx;

    let full_len = next_char;
    for m in extract_terminal_links(&full_text) {
        if logical_char < m.start || logical_char >= m.end {
            continue;
        }
        // A truncated tail must not activate as a complete link.
        if m.end == full_len && continues_below_viewport {
            return None;
        }
        if !is_terminal_link_activatable(&m.text, &can_activate) {
            return None;
        }
        let start_seg = segments.iter().find(|s| m.start >= s.start_char && m.start < s.end_char)?;
        let end_char = m.end.saturating_sub(1);
        let end_seg = segments.iter().find(|s| end_char >= s.start_char && end_char < s.end_char)?;
        let start_col = start_seg.char_cols[m.start - start_seg.start_char].0;
        let end_col = end_seg.char_cols[end_char - end_seg.start_char].1;
        return Some(TerminalLinkWithRange {
            kind: m.kind,
            text: m.text,
            range: TerminalLinkRange {
                start: CellPoint { row: start_seg.row_index, col: start_col },
                end: CellPoint { row: end_seg.row_index, col: end_col },
            },
        });
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_urls_and_trims_punctuation() {
        let links = extract_terminal_links("Visit (https://example.com/docs?a=1), or src/main.rs:42.");
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].kind, TerminalLinkKind::Url);
        assert_eq!(links[0].text, "https://example.com/docs?a=1");
        assert_eq!(links[1].kind, TerminalLinkKind::Path);
        assert_eq!(links[1].text, "src/main.rs:42");
    }

    #[test]
    fn preserves_balanced_parentheses_in_urls() {
        let links = extract_terminal_links("See https://en.wikipedia.org/wiki/Rust_(programming_language).");
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].text, "https://en.wikipedia.org/wiki/Rust_(programming_language)");
    }
}

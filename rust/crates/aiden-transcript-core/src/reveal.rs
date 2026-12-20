//! `renderer/lib/streaming-reveal.ts`: the streaming reveal parser (prefix-stable reveal units)
//! and the release gate (whole blocks at most every 300 ms, a boundaryless tail after 1 s).
//!
//! Offsets here are byte offsets into the Rust string, where TS reports UTF-16 units. Unit
//! ids only serve as stable keys, so they differ from TS for non-ASCII text without any
//! visible effect; every length rule that decides *where* text breaks (the 72-unit prose
//! group) still counts UTF-16 units.

use std::sync::LazyLock;

use regex::Regex;

use crate::js::{is_space, len16, trim, trim_start};

/// How long the settled reply waits before it hands over to the settled row.
pub const STREAMING_REVEAL_HANDOFF_MS: f64 = 200.0;
/// The fallback for a handoff that never reports its end.
pub const STREAMING_REVEAL_FALLBACK_MS: f64 = 2_000.0;
/// How long newly released text takes to fade in.
pub const STREAMING_REVEAL_FADE_MS: f64 = 450.0;
/// The shortest gap between two releases of new text into the transcript.
pub const STREAMING_REVEAL_RELEASE_MS: f64 = 300.0;
/// The longest a pending tail with no block boundary waits.
pub const STREAMING_REVEAL_MAX_WAIT_MS: f64 = 1_000.0;

const PROSE_WORD_GROUP_MIN: usize = 72;
const SENTENCE_ENDERS: [char; 4] = ['.', '!', '?', '…'];
const TRAILING_CLOSERS: [char; 6] = ['"', '\'', ')', ']', '”', '’'];

/// `StreamingRevealBlockKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RevealBlockKind {
    /// Prose revealed sentence by sentence.
    Prose,
    /// An atomic Markdown block (list, table, heading, quote, code).
    Markdown,
}

/// A fenced code block's code and language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevealFence {
    /// The code lines.
    pub code: String,
    /// The fence's language, when its info string names one.
    pub lang: Option<String>,
}

/// `StreamingRevealUnit`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevealUnit {
    /// Stable key.
    pub id: String,
    /// The unit's Markdown source.
    pub text: String,
    /// Where this unit's source ends in the response (byte offset).
    pub end: usize,
    /// Set only while a fenced code block is still open (render plain, unhighlighted).
    pub open_code: Option<RevealFence>,
    /// Set once a top-level fence has closed.
    pub fence: Option<RevealFence>,
}

/// `StreamingRevealBlock`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevealBlock {
    /// Stable key.
    pub id: String,
    /// Kind.
    pub kind: RevealBlockKind,
    /// Units in source order.
    pub units: Vec<RevealUnit>,
}

/// `StreamingRevealUnitParts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevealUnitParts<'a> {
    /// Whitespace before the Markdown.
    pub leading_whitespace: &'a str,
    /// The balanced Markdown.
    pub markdown: &'a str,
    /// Whitespace after it.
    pub trailing_whitespace: &'a str,
}

/// `splitStreamingRevealUnit`: keep boundary whitespace as sibling text so adjacent units keep
/// the exact source spacing while each unit's Markdown parses on its own.
pub fn split_streaming_reveal_unit(text: &str) -> RevealUnitParts<'_> {
    let rest = trim_start(text);
    let leading = &text[..text.len() - rest.len()];
    if rest.is_empty() {
        return RevealUnitParts { leading_whitespace: leading, markdown: "", trailing_whitespace: "" };
    }
    let markdown = rest.trim_end_matches(is_space);
    RevealUnitParts { leading_whitespace: leading, markdown, trailing_whitespace: &rest[markdown.len()..] }
}

#[derive(Debug, Clone, Copy)]
struct SourceLine<'a> {
    start: usize,
    text: &'a str,
    body: &'a str,
    closed: bool,
}

fn source_lines(text: &str, is_complete: bool, base: usize) -> Vec<SourceLine<'_>> {
    let mut lines = Vec::new();
    let mut start = 0;
    while start < text.len() {
        if let Some(rel) = text[start..].find('\n') {
            let value = &text[start..start + rel + 1];
            lines.push(SourceLine { start: base + start, text: value, body: &value[..value.len() - 1], closed: true });
            start += rel + 1;
            continue;
        }
        let value = &text[start..];
        lines.push(SourceLine { start: base + start, text: value, body: value, closed: is_complete });
        break;
    }
    lines
}

fn leading_digits(s: &str) -> usize {
    s.bytes().take_while(u8::is_ascii_digit).count()
}

fn starts_with_space(s: &str) -> bool {
    s.chars().next().is_some_and(is_space)
}

fn unambiguous_open_prose(line: &str) -> bool {
    if trim(line).is_empty() {
        return false;
    }
    let trimmed = trim_start(line);
    if trimmed.starts_with(['#', '>', '-', '*', '+', '`', '|', '=']) {
        return false;
    }
    let digits = leading_digits(trimmed);
    if digits > 0 {
        let after = &trimmed[digits..];
        let after_mark = after.strip_prefix(['.', ')']).unwrap_or(after);
        let ordered_start = after_mark.is_empty() || starts_with_space(after_mark);
        if ordered_start {
            if after.is_empty() || after == "." || after == ")" {
                return false;
            }
            if after.starts_with(['.', ')']) && starts_with_space(&after[1..]) {
                return false;
            }
        }
    }
    true
}

fn strip_protected_inline_markdown(value: &str) -> (String, bool) {
    let chars: Vec<char> = value.chars().collect();
    let mut candidate = String::with_capacity(value.len());
    let mut index = 0;
    let find = |marker: &[char], from: usize| -> Option<usize> {
        (from..chars.len().saturating_sub(marker.len() - 1)).find(|&i| chars[i..].starts_with(marker))
    };
    while index < chars.len() {
        let character = chars[index];
        if character == '\\' {
            candidate.push_str("  ");
            index += 2.min(chars.len() - index);
            continue;
        }
        if character == '`' {
            let mut run = 1;
            while chars.get(index + run) == Some(&'`') {
                run += 1;
            }
            let marker = vec!['`'; run];
            let Some(closing) = find(&marker, index + run) else { return (candidate, false) };
            candidate.extend(std::iter::repeat_n(' ', closing + run - index));
            index = closing + run;
            continue;
        }
        if character == '$' {
            let run = if chars.get(index + 1) == Some(&'$') { 2 } else { 1 };
            let marker = vec!['$'; run];
            if let Some(closing) = find(&marker, index + run) {
                candidate.extend(std::iter::repeat_n(' ', closing + run - index));
                index = closing + run;
                continue;
            }
            if run == 2 {
                return (candidate, false);
            }
        }
        candidate.push(character);
        index += 1;
    }
    (candidate, true)
}

static LETTER_OR_NUMBER: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[\p{L}\p{N}]$").ok());

fn is_letter_or_number(c: char) -> bool {
    let mut buf = [0u8; 4];
    match LETTER_OR_NUMBER.as_ref() {
        Some(re) => re.is_match(c.encode_utf8(&mut buf)),
        None => c.is_alphanumeric(),
    }
}

fn inline_markup_balanced(value: &str) -> bool {
    let (protected, balanced) = strip_protected_inline_markdown(value);
    if !balanced {
        return false;
    }
    let chars: Vec<char> = protected.chars().collect();
    let mut candidate: String = chars
        .iter()
        .enumerate()
        .filter(|&(i, c)| {
            !(matches!(c, '*' | '_')
                && i > 0
                && is_letter_or_number(chars[i - 1])
                && chars.get(i + 1).is_some_and(|n| is_letter_or_number(*n)))
        })
        .map(|(_, c)| *c)
        .collect();
    for token in ["**", "__", "~~"] {
        if candidate.matches(token).count() % 2 != 0 {
            return false;
        }
        candidate = candidate.replace(token, "");
    }
    for token in ['*', '_'] {
        if candidate.matches(token).count() % 2 != 0 {
            return false;
        }
    }
    if candidate.matches('[').count() != candidate.matches(']').count() {
        return false;
    }
    if candidate.contains("](") && candidate.matches('(').count() != candidate.matches(')').count() {
        return false;
    }
    true
}

fn prose_units(text: &str, start: usize, closed: bool, force_final_remainder: bool) -> Vec<RevealUnit> {
    struct Cursor {
        byte: usize,
        unit16: usize,
    }
    let mut units = Vec::new();
    let mut current = Cursor { byte: 0, unit16: 0 };
    let mut pending_sentence_end = false;
    let mut emit = |end: usize, end16: usize, force: bool, current: &mut Cursor, pending: &mut bool| {
        if end <= current.byte {
            return;
        }
        let value = &text[current.byte..end];
        if !force && !inline_markup_balanced(value) {
            return;
        }
        units.push(RevealUnit {
            id: format!("prose-{}-{}", start + current.byte, start + end),
            text: value.to_owned(),
            end: start + end,
            open_code: None,
            fence: None,
        });
        *current = Cursor { byte: end, unit16: end16 };
        *pending = false;
    };
    let mut unit16 = 0usize;
    for (byte, character) in text.char_indices() {
        let next_byte = byte + character.len_utf8();
        let next16 = unit16 + character.len_utf16();
        if character == '\n'
            || (is_space(character) && (next16 - current.unit16 >= PROSE_WORD_GROUP_MIN || pending_sentence_end))
        {
            emit(next_byte, next16, false, &mut current, &mut pending_sentence_end);
        } else if SENTENCE_ENDERS.contains(&character) {
            pending_sentence_end = true;
        } else if !(pending_sentence_end && TRAILING_CLOSERS.contains(&character)) {
            pending_sentence_end = false;
        }
        unit16 = next16;
    }
    if closed && current.byte < text.len() {
        emit(text.len(), unit16, force_final_remainder, &mut current, &mut pending_sentence_end);
    }
    units
}

fn atomic_markdown_block(lines: &[SourceLine<'_>], text: String, code: Option<Code>) -> RevealBlock {
    let start = lines.first().map_or(0, |l| l.start);
    let end = lines.last().map_or(start, |l| l.start + l.text.len());
    let (open_code, fence) = match code {
        Some(Code::Open(f)) => (Some(f), None),
        Some(Code::Closed(f)) => (None, Some(f)),
        None => (None, None),
    };
    RevealBlock {
        id: format!("markdown-{start}"),
        kind: RevealBlockKind::Markdown,
        units: vec![RevealUnit { id: format!("markdown-{start}"), text, end, open_code, fence }],
    }
}

enum Code {
    Open(RevealFence),
    Closed(RevealFence),
}

/// The language CodeBlock reads from a fence's info string (`^\w+` of its first word).
fn fence_language(info: &str) -> Option<String> {
    let first = trim(info).split(is_space).next().unwrap_or("");
    let word: String = first.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    (!word.is_empty()).then_some(word)
}

/// A run of three or more backticks or tildes at the start of `s`.
fn fence_run(s: &str) -> Option<&str> {
    let first = s.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let run = s.chars().take_while(|c| *c == first).count();
    (run >= 3).then(|| &s[..run])
}

fn all_fence_chars(candidate: &str, marker: &str) -> bool {
    let Some(fence_char) = marker.chars().next() else { return false };
    candidate.len() >= marker.len() && candidate.chars().all(|c| c == fence_char)
}

fn closing_fence_index(lines: &[SourceLine<'_>], start: usize, marker: &str) -> usize {
    (start..lines.len()).find(|&i| all_fence_chars(trim(lines[i].body), marker)).unwrap_or(lines.len())
}

/// `TABLE_SEPARATOR`: `^[\s]*\|?[\s:]*-{3,}`.
fn is_table_separator(body: &str) -> bool {
    let s = trim_start(body);
    let s = s.strip_prefix('|').unwrap_or(s);
    s.trim_start_matches(|c| is_space(c) || c == ':').starts_with("---")
}

/// `POSSIBLE_TABLE_SEPARATOR`: `^[\s]*\|?[\s:|-]*$`.
fn is_possible_table_separator(body: &str) -> bool {
    body.chars().all(|c| is_space(c) || matches!(c, ':' | '|' | '-'))
}

/// `LIST_LINE`: `^[\s]*(?:[-*+]|\d+[.)])\s+`; returns the byte length of the marker and space.
fn list_marker_len(line: &str) -> Option<usize> {
    let s = trim_start(line);
    let rest = if let Some(rest) = s.strip_prefix(['-', '*', '+']) {
        rest
    } else {
        let digits = leading_digits(s);
        if digits == 0 {
            return None;
        }
        s[digits..].strip_prefix(['.', ')'])?
    };
    let after = rest.trim_start_matches(is_space);
    (after.len() < rest.len()).then(|| line.len() - after.len())
}

fn is_list_line(line: &str) -> bool {
    list_marker_len(line).is_some()
}

fn run_then_space_only(s: &str, c: char) -> bool {
    let run = s.chars().take_while(|x| *x == c).count();
    run >= 3 && s[run..].chars().all(is_space)
}

/// `HEADING_OR_QUOTE`: `^[\s]*(?:#{1,6}\s|>|-{3,}\s*$|\*{3,}\s*$|_{3,}\s*$)`.
fn is_heading_or_quote(body: &str) -> bool {
    let s = trim_start(body);
    let hashes = s.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&hashes) && starts_with_space(&s[hashes..]) {
        return true;
    }
    s.starts_with('>') || run_then_space_only(s, '-') || run_then_space_only(s, '*') || run_then_space_only(s, '_')
}

/// `parseStreamingReveal`: a prefix-stable sequence of reveal units.
pub fn parse_streaming_reveal(text: &str, is_complete: bool) -> Vec<RevealBlock> {
    parse_range(text, is_complete, 0).blocks
}

struct RevealRange {
    blocks: Vec<RevealBlock>,
    stable_length: usize,
    stable_block_count: usize,
}

fn parse_range(text: &str, is_complete: bool, base: usize) -> RevealRange {
    let mut blocks: Vec<RevealBlock> = Vec::new();
    let mut stable_length = 0;
    let mut stable_block_count = 0;
    if text.is_empty() {
        return RevealRange { blocks, stable_length, stable_block_count };
    }
    let lines = source_lines(text, is_complete, base);
    let mut paragraph_start: Option<usize> = None;
    let mut paragraph = String::new();

    let flush = |blocks: &mut Vec<RevealBlock>,
                 paragraph_start: &mut Option<usize>,
                 paragraph: &mut String,
                 closed: bool,
                 force: bool| {
        if let Some(start) = paragraph_start.take()
            && !trim(paragraph).is_empty()
        {
            let units = prose_units(paragraph, start, closed, force);
            if !units.is_empty() {
                blocks.push(RevealBlock { id: format!("prose-{start}"), kind: RevealBlockKind::Prose, units });
            }
        }
        paragraph.clear();
    };

    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        let trimmed = trim(line.body);

        if let Some(marker) = fence_run(trimmed) {
            flush(&mut blocks, &mut paragraph_start, &mut paragraph, true, false);
            if !line.closed && !is_complete {
                break;
            }
            let end = closing_fence_index(&lines, index + 1, marker);
            let closed_fence = end < lines.len();
            let stable = closed_fence && (lines[end].closed || is_complete);
            let source_end = if stable { end + 1 } else { lines.len() };
            let shown_end = if stable {
                source_end
            } else if closed_fence {
                end
            } else {
                source_end
            };
            let shown = &lines[index..shown_end];
            let mut source: String = shown.iter().map(|l| l.text).collect();
            if !stable {
                if !source.ends_with('\n') {
                    source.push('\n');
                }
                source.push_str(marker);
                source.push('\n');
            }
            let code = line.body.starts_with(marker).then(|| {
                let body_end = if closed_fence { end } else { source_end };
                let code: String = lines[index + 1..body_end].iter().map(|l| l.text).collect();
                let fence = RevealFence { code, lang: fence_language(&trimmed[marker.len()..]) };
                if stable { Code::Closed(fence) } else { Code::Open(fence) }
            });
            blocks.push(atomic_markdown_block(shown, source, code));
            index = source_end;
            continue;
        }

        if trimmed.is_empty() {
            flush(&mut blocks, &mut paragraph_start, &mut paragraph, true, false);
            if line.closed {
                stable_length = line.start - base + line.text.len();
                stable_block_count = blocks.len();
            }
            index += 1;
            continue;
        }

        let next = lines.get(index + 1);
        let prose_committed_before_pipe = match line.body.find('|') {
            Some(pipe) if pipe > 0 => !prose_units(&line.body[..pipe], line.start, false, false).is_empty(),
            _ => false,
        };
        let has_pipe = trimmed.contains('|');
        let awaiting_table_lookahead = has_pipe
            && !prose_committed_before_pipe
            && !is_complete
            && next.is_none_or(|n| !n.closed && is_possible_table_separator(n.body));
        if awaiting_table_lookahead {
            flush(&mut blocks, &mut paragraph_start, &mut paragraph, true, false);
            break;
        }
        let starts_table = has_pipe
            && !prose_committed_before_pipe
            && next.is_some_and(|n| n.closed && is_table_separator(n.body) && n.body.contains('|'));
        if starts_table {
            flush(&mut blocks, &mut paragraph_start, &mut paragraph, true, false);
            let mut end = index + 2;
            while end < lines.len() && lines[end].body.contains('|') && !trim(lines[end].body).is_empty() {
                end += 1;
            }
            let table = &lines[index..end];
            blocks.push(atomic_markdown_block(table, table.iter().map(|l| l.text).collect(), None));
            index = end;
            continue;
        }

        if is_list_line(line.body) {
            flush(&mut blocks, &mut paragraph_start, &mut paragraph, true, false);
            let mut end = index + 1;
            while end < lines.len() && !trim(lines[end].body).is_empty() {
                end += 1;
            }
            let list = &lines[index..end];
            blocks.push(atomic_markdown_block(list, list.iter().map(|l| l.text).collect(), None));
            index = end;
            continue;
        }

        if is_heading_or_quote(line.body) {
            if !line.closed {
                break;
            }
            flush(&mut blocks, &mut paragraph_start, &mut paragraph, true, false);
            blocks.push(atomic_markdown_block(&[line], line.text.to_owned(), None));
            index += 1;
            continue;
        }

        if !line.closed && !is_complete && !unambiguous_open_prose(line.body) {
            flush(&mut blocks, &mut paragraph_start, &mut paragraph, true, false);
            break;
        }

        if paragraph_start.is_none() {
            paragraph_start = Some(line.start);
        }
        paragraph.push_str(line.text);
        index += 1;
    }

    flush(&mut blocks, &mut paragraph_start, &mut paragraph, is_complete, is_complete);
    RevealRange { blocks, stable_length, stable_block_count }
}

/// `StreamingRevealParser`: incremental parsing for an append-only stream. Blocks before the
/// last top-level blank line are kept; only the text after it is reparsed.
#[derive(Debug, Clone, Default)]
pub struct StreamingRevealParser {
    stable_prefix: String,
    stable_blocks: Vec<RevealBlock>,
}

impl StreamingRevealParser {
    /// A parser with nothing parsed.
    pub fn new() -> Self {
        Self::default()
    }

    /// Parse `text`, reusing the stable prefix when `text` extends it.
    pub fn parse(&mut self, text: &str, is_complete: bool) -> Vec<RevealBlock> {
        if !text.starts_with(&self.stable_prefix) {
            self.stable_prefix.clear();
            self.stable_blocks.clear();
        }
        let base = self.stable_prefix.len();
        let tail = parse_range(&text[base..], is_complete, base);
        let mut blocks = self.stable_blocks.clone();
        blocks.extend(tail.blocks);
        if tail.stable_length > 0 {
            self.stable_prefix = text[..base + tail.stable_length].to_owned();
            self.stable_blocks = blocks[..self.stable_blocks.len() + tail.stable_block_count].to_vec();
        }
        blocks
    }

    /// [`streaming_reveal_visible_end`] of [`Self::parse`]`(text, is_complete)` with no `count`
    /// limit (where the last unit ends), without copying the kept blocks: an append re-parses only
    /// the text after the last top-level blank line.
    pub fn visible_end(&mut self, text: &str, is_complete: bool) -> usize {
        if !text.starts_with(&self.stable_prefix) {
            self.stable_prefix.clear();
            self.stable_blocks.clear();
        }
        let base = self.stable_prefix.len();
        let tail = parse_range(&text[base..], is_complete, base);
        let last_end = |blocks: &[RevealBlock]| blocks.iter().rev().find_map(|b| b.units.last()).map(|u| u.end);
        let end = last_end(&tail.blocks).or_else(|| last_end(&self.stable_blocks)).unwrap_or(0);
        if tail.stable_length > 0 {
            self.stable_prefix.push_str(&text[base..base + tail.stable_length]);
            self.stable_blocks.extend(tail.blocks.into_iter().take(tail.stable_block_count));
        }
        end
    }

    /// The text kept parsed: the prefix a later call reuses when its text extends it.
    pub fn stable_prefix(&self) -> &str {
        &self.stable_prefix
    }
}

/// `streamingRevealVisibleEnd`: where the first `count` units end in the response.
pub fn streaming_reveal_visible_end(blocks: &[RevealBlock], count: usize) -> usize {
    blocks.iter().flat_map(|b| &b.units).take(count).last().map_or(0, |u| u.end)
}

/// `FENCE_OPENER`: `^ {0,3}(`{3,}|~{3,})`; returns the run.
fn fence_opener(line: &str) -> Option<&str> {
    let spaces = line.bytes().take(4).take_while(|b| *b == b' ').count();
    if spaces > 3 {
        return None;
    }
    fence_run(&line[spaces..])
}

/// `HEADING_LINE`: `^ {0,3}#{1,6}(?:\s|$)`.
fn is_heading_line(line: &str) -> bool {
    let spaces = line.bytes().take(4).take_while(|b| *b == b' ').count();
    if spaces > 3 {
        return false;
    }
    let s = &line[spaces..];
    let hashes = s.bytes().take_while(|b| *b == b'#').count();
    (1..=6).contains(&hashes) && (s.len() == hashes || starts_with_space(&s[hashes..]))
}

fn closes_fence(line: &str, marker: &str) -> bool {
    all_fence_chars(trim(line), marker)
}

/// `StreamingRevealBoundaryScan`: where a boundary scan stopped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RevealBoundaryScan {
    /// The scanned prefix, ending after its last finished line.
    pub text: String,
    /// The boundary found so far (byte offset).
    pub boundary: usize,
    /// The open fence's marker.
    pub fence: Option<String>,
    /// The previous non-blank line, trimmed.
    pub previous: String,
    /// The previous line was a table row.
    pub previous_table_row: bool,
    /// A table header and separator have been read.
    pub table_header: bool,
}

/// `scanStreamingRevealBoundary`: continue `scan` over the lines that finished since it stopped.
pub fn scan_streaming_reveal_boundary(scan: &RevealBoundaryScan, text: &str) -> (RevealBoundaryScan, usize) {
    let initial = RevealBoundaryScan::default();
    let start = if text.starts_with(&scan.text) { scan } else { &initial };
    let mut boundary = start.boundary;
    let mut fence = start.fence.clone();
    let mut previous = start.previous.clone();
    let mut previous_table_row = start.previous_table_row;
    let mut table_header = start.table_header;
    let mut offset = start.text.len();
    while let Some(rel) = text[offset..].find('\n') {
        let newline = offset + rel;
        let line = &text[offset..newline];
        let end = newline + 1;
        let trimmed = trim(line);
        if let Some(marker) = fence.as_deref() {
            if closes_fence(line, marker) {
                fence = None;
            }
            boundary = end;
            previous = trimmed.to_owned();
        } else if let Some(run) = fence_opener(line) {
            fence = Some(run.to_owned());
            previous = trimmed.to_owned();
        } else if trimmed.is_empty() {
            if !previous.is_empty() && !is_heading_line(&previous) {
                boundary = end;
            }
            previous_table_row = false;
            table_header = false;
        } else {
            if is_list_line(line) && !previous.is_empty() && !is_heading_line(&previous) {
                boundary = offset;
            }
            let table_row = trimmed.contains('|');
            if table_row && previous_table_row && table_header {
                boundary = end;
            }
            if table_row && previous_table_row && is_table_separator(line) {
                table_header = true;
            }
            if !table_row {
                table_header = false;
            }
            previous_table_row = table_row;
            previous = trimmed.to_owned();
        }
        offset = end;
    }
    let next = if offset == start.text.len() {
        start.clone()
    } else {
        RevealBoundaryScan {
            text: text[..offset].to_owned(),
            boundary,
            fence: fence.clone(),
            previous: previous.clone(),
            previous_table_row,
            table_header,
        }
    };
    let partial = &text[offset..];
    let next_item = fence.is_none()
        && list_marker_len(partial).is_some_and(|len| {
            partial[len..].chars().next().is_some_and(|c| !is_space(c) && !matches!(c, '*' | '_' | '-'))
        });
    let found = if next_item && !previous.is_empty() && !is_heading_line(&previous) { offset } else { boundary };
    (next, found)
}

/// `lastStreamingRevealBoundary`: the end of the last place a whole block has arrived.
pub fn last_streaming_reveal_boundary(text: &str) -> usize {
    scan_streaming_reveal_boundary(&RevealBoundaryScan::default(), text).1
}

/// `StreamingRevealGate`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RevealGate {
    /// The released prefix; the parser sees only this.
    pub text: String,
    /// When text was last released.
    pub released_at: Option<f64>,
    /// When the oldest unreleased text arrived.
    pub waiting_since: Option<f64>,
    /// Where the boundary scan stopped.
    pub scan: RevealBoundaryScan,
    /// The end of the text the deadline released without a boundary.
    pub flushed: usize,
}

/// `StreamingRevealGateInput`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RevealGateInput<'a> {
    /// The streamed text so far.
    pub content: &'a str,
    /// The turn ended: everything shows now.
    pub complete: bool,
    /// A tool step closed the text; its end counts as a boundary.
    pub closed: bool,
    /// Reduce Motion is on.
    pub reduced_motion: bool,
}

/// `advanceStreamingRevealGate`: one step of the release gate. Returns the next gate and when
/// calling again can release more (`None` when nothing waits).
pub fn advance_streaming_reveal_gate(
    gate: &RevealGate,
    input: RevealGateInput<'_>,
    now: f64,
) -> (RevealGate, Option<f64>) {
    let content = input.content;
    let current = if content.starts_with(&gate.text) {
        gate.clone()
    } else {
        RevealGate { scan: gate.scan.clone(), ..RevealGate::default() }
    };
    let released = current.text.len();
    if released == content.len() {
        return (RevealGate { waiting_since: None, ..current }, None);
    }
    if input.complete {
        return (RevealGate { text: content.to_owned(), released_at: Some(now), waiting_since: None, ..current }, None);
    }
    let waiting_since = current.waiting_since.unwrap_or(now);
    let earliest = current.released_at.map_or(now, |at| at + STREAMING_REVEAL_RELEASE_MS);
    if input.reduced_motion && now >= earliest {
        return (RevealGate { text: content.to_owned(), released_at: Some(now), waiting_since: None, ..current }, None);
    }
    if now < earliest {
        return (RevealGate { waiting_since: Some(waiting_since), ..current }, Some(earliest));
    }
    let (scan, found) = if input.closed {
        (current.scan.clone(), content.len())
    } else {
        scan_streaming_reveal_boundary(&current.scan, content)
    };
    let due = waiting_since + STREAMING_REVEAL_MAX_WAIT_MS;
    let flush = found <= released && now >= due;
    let boundary = if found > released {
        found
    } else if flush {
        content.len()
    } else {
        released
    };
    if boundary == released {
        return (RevealGate { waiting_since: Some(waiting_since), scan, ..current }, Some(earliest.max(due)));
    }
    let tail = (boundary < content.len()).then_some(now);
    (
        RevealGate {
            text: content[..boundary].to_owned(),
            released_at: Some(now),
            waiting_since: tail,
            scan,
            flushed: if flush { boundary } else { current.flushed },
        },
        tail.map(|_| now + STREAMING_REVEAL_MAX_WAIT_MS),
    )
}

/// `streamingRevealHandoffDelay`.
pub fn streaming_reveal_handoff_delay(reduce_motion: bool) -> f64 {
    if reduce_motion { 0.0 } else { STREAMING_REVEAL_HANDOFF_MS }
}

/// UTF-16 length of a unit's text (for callers that report TS-compatible offsets).
pub fn unit_utf16_len(unit: &RevealUnit) -> usize {
    len16(&unit.text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Replies mixing every block the reveal parse treats specially: headings, prose, nested
    /// lists, a GFM table, open and closed fences (backtick and tilde, longer closers, blank lines
    /// inside), quotes, display math, multi-byte text and CRLF line ends.
    const REPLIES: [&str; 3] = [
        "# Plan\n\nFirst paragraph with `code` and **bold**.\n\n- one\n  - nested\n    - deeper\n- two\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n| 3 | 4 |\n\n```rust\nfn main() {\n\n    println!(\"hi\");\n}\n```\n\nAfter the fence.\n\n~~~~\ntilde block\n~~~\nstill inside\n~~~~\n\n> quoted\n> lines\n\n$$\nx^2\n$$\n\nTail words",
        "Straight into a fence:\n```ts\nconst a = 1;\n```\nRight after, no blank line.\n\n1. first\n2. second\n\nÜnïcödé — ✓ text 漢字 and emoji 🚀.\n\n```\nunclosed until the very end",
        "CRLF reply.\r\n\r\n- item\r\n- item two\r\n\r\n```\r\ncode\r\n```\r\n\r\nDone.",
    ];

    fn fresh_end(text: &str, complete: bool) -> usize {
        streaming_reveal_visible_end(&parse_streaming_reveal(text, complete), usize::MAX)
    }

    fn char_prefixes(text: &str) -> impl Iterator<Item = &str> {
        text.char_indices().map(|(i, c)| &text[..i + c.len_utf8()])
    }

    #[test]
    fn visible_end_matches_a_fresh_parse_at_every_streamed_prefix() {
        for reply in REPLIES {
            for complete in [false, true] {
                let mut parser = StreamingRevealParser::new();
                for prefix in char_prefixes(reply) {
                    assert_eq!(
                        parser.visible_end(prefix, complete),
                        fresh_end(prefix, complete),
                        "complete={complete} prefix={prefix:?}"
                    );
                    assert!(prefix.starts_with(parser.stable_prefix()), "kept prefix must be a prefix of the text");
                }
            }
        }
    }

    #[test]
    fn visible_end_keeps_only_text_before_a_top_level_blank_line() {
        let mut parser = StreamingRevealParser::new();
        parser.visible_end("First paragraph.\n\nSecond", false);
        assert_eq!(parser.stable_prefix(), "First paragraph.\n\n");
        // A fence holding a blank line is not a top-level boundary.
        let mut parser = StreamingRevealParser::new();
        parser.visible_end("```\na\n\nb", false);
        assert_eq!(parser.stable_prefix(), "", "an open fence keeps nothing stable");
    }

    #[test]
    fn visible_end_and_parse_agree_and_share_kept_state() {
        let reply = REPLIES[0];
        let mut by_end = StreamingRevealParser::new();
        let mut by_parse = StreamingRevealParser::new();
        for prefix in char_prefixes(reply) {
            let blocks = by_parse.parse(prefix, false);
            assert_eq!(by_end.visible_end(prefix, false), streaming_reveal_visible_end(&blocks, usize::MAX));
            assert_eq!(by_end.stable_prefix(), by_parse.stable_prefix(), "prefix {prefix:?}");
        }
    }

    #[test]
    fn visible_end_starts_over_when_the_text_is_not_an_append() {
        let mut parser = StreamingRevealParser::new();
        parser.visible_end("First paragraph.\n\nSecond paragraph.\n\nThird", false);
        for replaced in
            ["Different start.\n\nThen more.", "First paragraph.", "", "First paragraph.\n\nSecond edited.\n\n"]
        {
            assert_eq!(parser.visible_end(replaced, false), fresh_end(replaced, false), "{replaced:?}");
        }
    }
}

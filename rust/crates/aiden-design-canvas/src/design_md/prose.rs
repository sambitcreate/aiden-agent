//! Linear-time `DESIGN.md` guidance prose extractor (`main/services/design-canvas/design-md/prose.ts`).

use serde::{Deserialize, Serialize};

use crate::design_md::sections::canonical_section;
use crate::design_md::support::strip_bom;

/// Maximum UTF-8 bytes per prose section (cut with `…`).
pub const DESIGN_MD_PROSE_MAX_BYTES: usize = 4_096;
/// Maximum blocks per prose section.
pub const DESIGN_MD_PROSE_MAX_BLOCKS: usize = 60;

const MAX_LINK_TARGET: usize = 2_048;
const ELLIPSIS: &str = "…";

/// Block type (`p` or `li`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProseBlockType {
    /// Paragraph.
    P,
    /// List item.
    Li,
}

/// One plain prose block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProseBlock {
    /// Paragraph or list item.
    #[serde(rename = "type")]
    pub block_type: ProseBlockType,
    /// Bounded plain text.
    pub text: String,
}

/// Extracted `Overview` and `Do's and Don'ts` prose sections.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignMdProse {
    /// Overview / Brand & Style blocks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overview: Option<Vec<ProseBlock>>,
    /// Do's and Don'ts blocks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dos_and_donts: Option<Vec<ProseBlock>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SectionKey {
    Overview,
    DosAndDonts,
}

fn section_key(name: &str) -> Option<SectionKey> {
    let folded = canonical_section(name.trim());
    if folded == "Overview" {
        return Some(SectionKey::Overview);
    }
    let plain: String = folded
        .chars()
        .map(|c| match c {
            '\u{2019}' | '\u{2018}' => '\'',
            other => other,
        })
        .collect::<String>()
        .to_lowercase();
    let is_dos = matches!(
        plain.as_str(),
        "do's and don'ts"
            | "dos and don'ts"
            | "do's and donts"
            | "dos and donts"
            | "do's & don'ts"
            | "dos & don'ts"
            | "do's & donts"
            | "dos & donts"
    );
    is_dos.then_some(SectionKey::DosAndDonts)
}

fn is_blank(ch: char) -> bool {
    ch == ' ' || ch == '\t'
}

fn heading_text(raw: &str) -> String {
    let text = raw.trim();
    let trimmed_hashes = text.trim_end_matches('#');
    if trimmed_hashes.len() == text.len() {
        return text.to_owned();
    }
    if trimmed_hashes.is_empty() || trimmed_hashes.chars().next_back().is_some_and(is_blank) {
        return trimmed_hashes.trim().to_owned();
    }
    text.to_owned()
}

fn parse_fence(line: &str) -> Option<(char, usize, &str)> {
    let mut chars = line.char_indices().peekable();
    let mut spaces = 0usize;
    while let Some(&(_, ch)) = chars.peek() {
        if ch == ' ' && spaces < 3 {
            spaces += 1;
            chars.next();
        } else {
            break;
        }
    }
    let &(_, first) = chars.peek()?;
    if first != '`' && first != '~' {
        return None;
    }
    let mut len = 0usize;
    let mut rest_idx = line.len();
    while let Some(&(idx, ch)) = chars.peek() {
        if ch == first {
            len += 1;
            rest_idx = idx + ch.len_utf8();
            chars.next();
        } else {
            rest_idx = idx;
            break;
        }
    }
    if len < 3 {
        return None;
    }
    Some((first, len, &line[rest_idx..]))
}

fn parse_heading(line: &str) -> Option<(usize, String)> {
    let mut chars = line.char_indices().peekable();
    let mut spaces = 0usize;
    while let Some(&(_, ch)) = chars.peek() {
        if ch == ' ' && spaces < 3 {
            spaces += 1;
            chars.next();
        } else {
            break;
        }
    }
    let mut level = 0usize;
    let mut rest_idx = line.len();
    while let Some(&(idx, ch)) = chars.peek() {
        if ch == '#' && level < 7 {
            level += 1;
            rest_idx = idx + 1;
            chars.next();
        } else {
            rest_idx = idx;
            break;
        }
    }
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &line[rest_idx..];
    if !rest.is_empty() {
        let first = rest.chars().next()?;
        if !is_blank(first) {
            return None;
        }
    }
    Some((level, heading_text(rest)))
}

fn is_thematic_break(line: &str) -> bool {
    let mut chars = line.chars().peekable();
    let mut spaces = 0usize;
    while let Some(&ch) = chars.peek() {
        if ch == ' ' && spaces < 3 {
            spaces += 1;
            chars.next();
        } else {
            break;
        }
    }
    let Some(&marker) = chars.peek() else {
        return false;
    };
    if marker != '-' && marker != '*' && marker != '_' {
        return false;
    }
    let mut count = 0usize;
    for ch in chars {
        if ch == marker {
            count += 1;
        } else if !is_blank(ch) {
            return false;
        }
    }
    count >= 3
}

fn strip_blockquote_prefix(raw: &str) -> &str {
    let mut s = raw;
    let mut leading = 0usize;
    while leading < 3 && s.starts_with(' ') {
        leading += 1;
        s = &s[1..];
    }
    if !s.starts_with('>') {
        return raw;
    }
    while let Some(rest) = s.strip_prefix('>') {
        s = rest.strip_prefix(' ').or_else(|| rest.strip_prefix('\t')).unwrap_or(rest);
    }
    s
}

fn parse_list_item(line: &str) -> Option<&str> {
    let s = line.trim_start_matches([' ', '\t']);
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let after_marker = if matches!(bytes[0], b'-' | b'*' | b'+') {
        &s[1..]
    } else if bytes[0].is_ascii_digit() {
        let mut digits = 0usize;
        while digits < bytes.len() && bytes[digits].is_ascii_digit() {
            digits += 1;
        }
        if digits == 0 || digits > 9 {
            return None;
        }
        if !matches!(bytes.get(digits), Some(b'.' | b')')) {
            return None;
        }
        &s[digits + 1..]
    } else {
        return None;
    };
    let trimmed = after_marker.trim_start_matches([' ', '\t']);
    if trimmed.len() == after_marker.len() {
        return None;
    }
    Some(trimmed)
}

fn drop_links(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut next_close = vec![None::<usize>; n + 1];
    for idx in (0..n).rev() {
        next_close[idx] = if chars[idx] == ']' { Some(idx) } else { next_close[idx + 1] };
    }
    let mut matching_paren = vec![None::<usize>; n];
    let mut opens: Vec<usize> = Vec::new();
    for (idx, &ch) in chars.iter().enumerate() {
        if ch == '(' {
            opens.push(idx);
        } else if ch == ')'
            && let Some(open) = opens.pop()
        {
            matching_paren[open] = Some(idx);
        }
    }

    let mut out = String::with_capacity(text.len());
    let mut idx = 0usize;
    while idx < n {
        let ch = chars[idx];
        if ch == '\\' && idx + 1 < n {
            out.push(ch);
            out.push(chars[idx + 1]);
            idx += 2;
            continue;
        }
        if ch == '[' || (ch == '!' && chars.get(idx + 1) == Some(&'[')) {
            let open = if ch == '[' { idx } else { idx + 1 };
            if let Some(close) = next_close[open + 1]
                && close > open
                && chars.get(close + 1) == Some(&'(')
                && let Some(end) = matching_paren[close + 1]
                && end > close
                && end - close <= MAX_LINK_TARGET
            {
                for &c in &chars[open + 1..close] {
                    out.push(c);
                }
                idx = end + 1;
                continue;
            }
        }
        out.push(ch);
        idx += 1;
    }
    out
}

fn is_word_at(chars: &[char], idx: Option<usize>) -> bool {
    idx.and_then(|i| chars.get(i)).is_some_and(|c| c.is_alphabetic() || c.is_numeric())
}

fn is_space_at(chars: &[char], idx: Option<usize>) -> bool {
    match idx.and_then(|i| chars.get(i)) {
        None => true,
        Some(c) => c.is_whitespace(),
    }
}

fn drop_emphasis(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut out = String::with_capacity(text.len());
    let mut idx = 0usize;
    while idx < n {
        let ch = chars[idx];
        if ch == '\\' && idx + 1 < n && chars[idx + 1].is_ascii_punctuation() {
            out.push(chars[idx + 1]);
            idx += 2;
            continue;
        }
        if ch == '`' {
            idx += 1;
            continue;
        }
        if ch == '*' || ch == '_' {
            let mut end = idx;
            while end < n && chars[end] == ch {
                end += 1;
            }
            let before = idx.checked_sub(1);
            let after = (end < n).then_some(end);
            let keep = if ch == '*' {
                is_space_at(&chars, before) && is_space_at(&chars, after)
            } else {
                is_word_at(&chars, before) == is_word_at(&chars, after)
            };
            if keep {
                for &c in &chars[idx..end] {
                    out.push(c);
                }
            }
            idx = end;
            continue;
        }
        out.push(ch);
        idx += 1;
    }
    out
}

fn inline_plain(text: &str) -> String {
    let cleaned = drop_emphasis(&drop_links(text));
    let mut out = String::with_capacity(cleaned.len());
    let mut in_space = true;
    for ch in cleaned.chars() {
        if ch.is_whitespace() {
            if !in_space {
                out.push(' ');
                in_space = true;
            }
        } else {
            out.push(ch);
            in_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn cut_to_bytes(text: &str, max_bytes: usize) -> String {
    let ellipsis_bytes = ELLIPSIS.len();
    if max_bytes <= ellipsis_bytes {
        return String::new();
    }
    let room = max_bytes - ellipsis_bytes;
    let mut used = 0usize;
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let size = ch.len_utf8();
        if used + size > room {
            break;
        }
        used += size;
        end = idx + size;
    }
    format!("{}{ELLIPSIS}", &text[..end])
}

struct SectionBody {
    blocks: Vec<ProseBlock>,
    bytes: usize,
    full: bool,
    pending: Option<(ProseBlockType, Vec<String>)>,
}

impl SectionBody {
    fn new() -> Self {
        Self { blocks: Vec::new(), bytes: 0, full: false, pending: None }
    }

    fn flush(&mut self) {
        let Some((block_type, lines)) = self.pending.take() else {
            return;
        };
        if self.full {
            return;
        }
        let text = inline_plain(&lines.join(" "));
        if text.is_empty() {
            return;
        }
        if self.blocks.len() >= DESIGN_MD_PROSE_MAX_BLOCKS {
            self.full = true;
            return;
        }
        let size = text.len();
        if self.bytes + size <= DESIGN_MD_PROSE_MAX_BYTES {
            self.blocks.push(ProseBlock { block_type, text });
            self.bytes += size;
            return;
        }
        let cut = cut_to_bytes(&text, DESIGN_MD_PROSE_MAX_BYTES.saturating_sub(self.bytes));
        if !cut.is_empty() {
            self.blocks.push(ProseBlock { block_type, text: cut });
        }
        self.full = true;
    }

    fn line(&mut self, raw: &str) {
        if self.full {
            return;
        }
        let line = strip_blockquote_prefix(raw);
        if line.trim().is_empty() || is_thematic_break(line) {
            self.flush();
            return;
        }
        if let Some(item) = parse_list_item(line) {
            self.flush();
            self.pending = Some((ProseBlockType::Li, vec![item.to_owned()]));
            return;
        }
        let (_, lines) = self.pending.get_or_insert_with(|| (ProseBlockType::P, Vec::new()));
        lines.push(line.to_owned());
    }

    fn heading(&mut self, text: String) {
        self.flush();
        self.pending = Some((ProseBlockType::P, vec![text]));
        self.flush();
    }
}

fn split_lines(content: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let bytes = content.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            lines.push(&content[start..i]);
            if bytes.get(i + 1) == Some(&b'\n') {
                i += 2;
            } else {
                i += 1;
            }
            start = i;
        } else if bytes[i] == b'\n' {
            lines.push(&content[start..i]);
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    lines.push(&content[start..]);
    lines
}

/// Extract plain, bounded `Overview` and `Do's and Don'ts` guidance prose from `DESIGN.md` text.
pub fn prose_sections(content: &str) -> DesignMdProse {
    let lines = split_lines(strip_bom(content));
    let mut index = 0usize;
    if lines.first().is_some_and(|l| l.trim_end() == "---") {
        if let Some(rel_end) = lines[1..].iter().position(|l| l.trim_end() == "---" || l.trim_end() == "...") {
            index = rel_end + 2;
        } else {
            index = lines.len();
        }
    }

    let mut overview_captured: Option<Vec<ProseBlock>> = None;
    let mut dos_captured: Option<Vec<ProseBlock>> = None;
    let mut current: Option<(SectionKey, usize, SectionBody)> = None;
    let mut fence: Option<(char, usize)> = None;

    let finish = |cur: &mut Option<(SectionKey, usize, SectionBody)>,
                  ov: &mut Option<Vec<ProseBlock>>,
                  dd: &mut Option<Vec<ProseBlock>>| {
        if let Some((key, _, mut body)) = cur.take() {
            body.flush();
            match key {
                SectionKey::Overview => *ov = Some(body.blocks),
                SectionKey::DosAndDonts => *dd = Some(body.blocks),
            }
        }
    };

    while index < lines.len() {
        let line = lines[index];
        index += 1;
        if let Some((fch, flen)) = fence {
            if let Some((cch, clen, rest)) = parse_fence(line)
                && cch == fch
                && clen >= flen
                && rest.trim().is_empty()
            {
                fence = None;
            }
            continue;
        }
        if let Some((och, olen, rest)) = parse_fence(line)
            && !(och == '`' && rest.contains('`'))
        {
            if let Some((_, _, ref mut body)) = current {
                body.flush();
            }
            fence = Some((och, olen));
            continue;
        }
        if let Some((level, text)) = parse_heading(line) {
            if let Some((_, cur_level, ref mut body)) = current
                && level > cur_level
            {
                body.heading(text);
                continue;
            }
            finish(&mut current, &mut overview_captured, &mut dos_captured);
            if level <= 3
                && let Some(key) = section_key(&text)
            {
                let already = match key {
                    SectionKey::Overview => overview_captured.is_some(),
                    SectionKey::DosAndDonts => dos_captured.is_some(),
                };
                if !already {
                    current = Some((key, level, SectionBody::new()));
                }
            }
            continue;
        }
        if let Some((_, _, ref mut body)) = current {
            body.line(line);
        }
    }
    finish(&mut current, &mut overview_captured, &mut dos_captured);

    DesignMdProse {
        overview: overview_captured.filter(|b| !b.is_empty()),
        dos_and_donts: dos_captured.filter(|b| !b.is_empty()),
    }
}

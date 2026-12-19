//! The words in a note or a text item: a small Markdown subset
//! (`renderer/shared/design-canvas/rich-text.ts`).

use std::sync::LazyLock;

use aiden_shared::js::is_js_whitespace;
use regex::Regex;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::unicode_prefix::encode_uri_component;

/// Inline formatting marks on a span.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RichMarks {
    /// Bold (`**...**`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    /// Italic (`*...*` or `_..._`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    /// Underline (`<u>...</u>`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub underline: Option<bool>,
    /// Safe link URL (`http:`, `https:`, or `mailto:`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
}

/// One run of text sharing formatting marks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RichSpan {
    /// Span text.
    pub text: String,
    /// Active inline marks.
    pub marks: RichMarks,
}

/// One line of rich text spans.
pub type RichLine = Vec<RichSpan>;

/// A block of rich text: paragraph, bullet list, or numbered list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum RichBlock {
    /// Single paragraph line.
    Paragraph {
        /// Spans in the paragraph.
        spans: RichLine,
    },
    /// Bulleted list (`- ` or `* `).
    Bullets {
        /// Items in the list.
        items: Vec<RichLine>,
    },
    /// Numbered list (`1. ` or `1) `).
    Numbers {
        /// Items in the list.
        items: Vec<RichLine>,
    },
}

static BULLET_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[-*] (.*)$").ok());
static NUMBER_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[0-9]{1,3}[.)] (.*)$").ok());
static SCHEME_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)^[a-z][a-z0-9+.-]*:").ok());
static EMAIL_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[^\s@]+@[^\s@]+\.[^\s@]+$").ok());
static LINK_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^\[((?:\\.|[^\]\\])+)\]\(([^)\s]+)\)").ok());
static NUMBER_LEAD_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^([0-9]{1,3})([.)] )").ok());
static BULLET_LEAD_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^([-*]) ").ok());

/// An address a link may keep: `http:`, `https:` or `mailto:`, and nothing that could run.
pub fn safe_link_href(value: &str) -> Option<String> {
    let trimmed = aiden_shared::js::trim(value);
    if trimmed.is_empty() || trimmed.chars().any(is_js_whitespace) {
        return None;
    }
    let url = Url::parse(trimmed).ok()?;
    match url.scheme() {
        "http" | "https" | "mailto" => Some(url.as_str().to_owned()),
        _ => None,
    }
}

/// An address a person typed, with `https://` added when it has no scheme.
pub fn link_from_input(value: &str) -> Option<String> {
    let trimmed = aiden_shared::js::trim(value);
    if trimmed.is_empty() {
        return None;
    }
    if SCHEME_RE.as_ref().is_some_and(|r| r.is_match(trimmed)) {
        return safe_link_href(trimmed);
    }
    if EMAIL_RE.as_ref().is_some_and(|r| r.is_match(trimmed)) {
        return safe_link_href(&format!("mailto:{trimmed}"));
    }
    safe_link_href(&format!("https://{trimmed}"))
}

fn push_span(line: &mut RichLine, text: &str, marks: &RichMarks) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = line.last_mut()
        && &last.marks == marks
    {
        last.text.push_str(text);
    } else {
        line.push(RichSpan { text: text.to_owned(), marks: marks.clone() });
    }
}

fn unescaped_stars(text: &str) -> usize {
    let mut count = 0usize;
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            let _ = chars.next();
        } else if ch == '*' {
            count += 1;
        }
    }
    count
}

fn find_close(text: &str, from: usize, marker: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut index = from;
    while index < bytes.len() {
        if bytes[index] == b'\\' {
            let next_len = text[index + 1..].chars().next().map_or(0, char::len_utf8);
            index += 1 + next_len;
            continue;
        }
        if text[index..].starts_with(marker) {
            if marker.len() == 1 {
                let m_byte = marker.as_bytes()[0];
                let mut run = 1usize;
                while index + run < bytes.len() && bytes[index + run] == m_byte {
                    run += 1;
                }
                if run == 2 {
                    let doubled = format!("{marker}{marker}");
                    if let Some(inner) = find_close(text, index + 2, &doubled) {
                        index = inner + 2;
                        continue;
                    }
                }
                return Some(index);
            }
            if marker != "**" {
                return Some(index);
            }
            let mut last = index;
            while last + 2 < bytes.len() && bytes[last + 2] == b'*' {
                last += 1;
            }
            for close in index..=last {
                if unescaped_stars(&text[from..close]).is_multiple_of(2) {
                    return Some(close);
                }
            }
            return Some(index);
        }
        let step = text[index..].chars().next().map_or(1, char::len_utf8);
        index += step;
    }
    None
}

fn walk_inline(text: &str, marks: &RichMarks, line: &mut RichLine) {
    let mut plain = String::new();
    let mut index = 0usize;
    while index < text.len() {
        let rest = &text[index..];
        let Some(ch) = rest.chars().next() else {
            break;
        };
        if ch == '\\'
            && let Some(next_ch) = rest[1..].chars().next()
            && matches!(next_ch, '\\' | '*' | '_' | '[' | ']' | '(' | ')' | '<' | '>' | '`')
        {
            plain.push(next_ch);
            index += 1 + next_ch.len_utf8();
            continue;
        }
        if rest.starts_with("**")
            && let Some(close) = find_close(text, index + 2, "**")
            && close > index + 2
        {
            push_span(line, &plain, marks);
            plain.clear();
            let mut next_marks = marks.clone();
            next_marks.bold = Some(true);
            walk_inline(&text[index + 2..close], &next_marks, line);
            index = close + 2;
            continue;
        }
        let word_start =
            ch == '*' || index == 0 || text[..index].chars().next_back().is_none_or(|prev| !prev.is_alphanumeric());
        if (ch == '*' || ch == '_') && word_start && !rest.starts_with("**") {
            let mut buf = [0u8; 4];
            let marker = ch.encode_utf8(&mut buf);
            if let Some(close) = find_close(text, index + 1, marker)
                && close > index + 1
                && text.as_bytes()[index + 1] != b' '
            {
                push_span(line, &plain, marks);
                plain.clear();
                let mut next_marks = marks.clone();
                next_marks.italic = Some(true);
                walk_inline(&text[index + 1..close], &next_marks, line);
                index = close + 1;
                continue;
            }
        }
        if rest.starts_with("<u>")
            && let Some(rel) = text[index + 3..].find("</u>")
            && rel > 0
        {
            let close = index + 3 + rel;
            push_span(line, &plain, marks);
            plain.clear();
            let mut next_marks = marks.clone();
            next_marks.underline = Some(true);
            walk_inline(&text[index + 3..close], &next_marks, line);
            index = close + 4;
            continue;
        }
        if ch == '['
            && marks.href.is_none()
            && let Some(caps) = LINK_RE.as_ref().and_then(|r| r.captures(rest))
            && let (Some(full), Some(label), Some(raw_href)) = (caps.get(0), caps.get(1), caps.get(2))
        {
            push_span(line, &plain, marks);
            plain.clear();
            let mut next_marks = marks.clone();
            if let Some(href) = safe_link_href(raw_href.as_str()) {
                next_marks.href = Some(href);
            }
            walk_inline(label.as_str(), &next_marks, line);
            index += full.len();
            continue;
        }
        plain.push(ch);
        index += ch.len_utf8();
    }
    push_span(line, &plain, marks);
}

/// One line of Markdown as runs of text that share their marks.
pub fn parse_inline(source: &str) -> RichLine {
    let mut line = Vec::new();
    walk_inline(source, &RichMarks::default(), &mut line);
    line
}

/// A note's or text item's Markdown as paragraphs and lists.
pub fn parse_rich_text(source: &str) -> Vec<RichBlock> {
    let normalized = source.replace("\r\n", "\n").replace('\r', "\n");
    let mut blocks: Vec<RichBlock> = Vec::new();
    for raw in normalized.split('\n') {
        if let Some(caps) = BULLET_RE.as_ref().and_then(|r| r.captures(raw)) {
            let item = parse_inline(caps.get(1).map_or("", |m| m.as_str()));
            if let Some(RichBlock::Bullets { items }) = blocks.last_mut() {
                items.push(item);
            } else {
                blocks.push(RichBlock::Bullets { items: vec![item] });
            }
        } else if let Some(caps) = NUMBER_RE.as_ref().and_then(|r| r.captures(raw)) {
            let item = parse_inline(caps.get(1).map_or("", |m| m.as_str()));
            if let Some(RichBlock::Numbers { items }) = blocks.last_mut() {
                items.push(item);
            } else {
                blocks.push(RichBlock::Numbers { items: vec![item] });
            }
        } else {
            blocks.push(RichBlock::Paragraph { spans: parse_inline(raw) });
        }
    }
    blocks
}

fn escape_text(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(ch, '\\' | '*' | '_' | '[' | ']' | '<' | '>' | '`') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    let step2 =
        if let Some(re) = NUMBER_LEAD_RE.as_ref() { re.replace(&escaped, r"$1\$2").into_owned() } else { escaped };
    if let Some(re) = BULLET_LEAD_RE.as_ref() { re.replace(&step2, r"\$1 ").into_owned() } else { step2 }
}

fn serialize_marks(spans: &[RichSpan], level: usize) -> String {
    let (open, close, has_mark): (&str, &str, fn(&RichMarks) -> bool) = match level {
        0 => ("**", "**", |m| m.bold == Some(true)),
        1 => ("*", "*", |m| m.italic == Some(true)),
        2 => ("<u>", "</u>", |m| m.underline == Some(true)),
        _ => return spans.iter().map(|s| escape_text(&s.text)).collect(),
    };
    let mut out = String::new();
    let mut index = 0;
    while index < spans.len() {
        let on = has_mark(&spans[index].marks);
        let mut end = index;
        while end < spans.len() && has_mark(&spans[end].marks) == on {
            end += 1;
        }
        let inner = serialize_marks(&spans[index..end], level + 1);
        if !on {
            out.push_str(&inner);
        } else {
            let trimmed_start = inner.trim_start_matches(is_js_whitespace);
            let lead = &inner[..inner.len() - trimmed_start.len()];
            let after_lead = &inner[lead.len()..];
            let trimmed_end = after_lead.trim_end_matches(is_js_whitespace);
            let trail = &after_lead[trimmed_end.len()..];
            let core = trimmed_end;
            if core.is_empty() {
                out.push_str(&inner);
            } else {
                out.push_str(lead);
                out.push_str(open);
                out.push_str(core);
                out.push_str(close);
                out.push_str(trail);
            }
        }
        index = end;
    }
    out
}

fn encode_href_parens_ws(href: &str) -> String {
    let mut out = String::with_capacity(href.len());
    for ch in href.chars() {
        if ch == '(' || ch == ')' || is_js_whitespace(ch) {
            let mut buf = [0u8; 4];
            out.push_str(&encode_uri_component(ch.encode_utf8(&mut buf)));
        } else {
            out.push(ch);
        }
    }
    out
}

fn serialize_line(line: &[RichSpan]) -> String {
    let mut out = String::new();
    let mut index = 0;
    while index < line.len() {
        if let Some(ref href) = line[index].marks.href {
            let mut end = index;
            while end < line.len() && line[end].marks.href.as_deref() == Some(href.as_str()) {
                end += 1;
            }
            let inner: Vec<RichSpan> = line[index..end]
                .iter()
                .map(|s| {
                    let mut m = s.marks.clone();
                    m.href = None;
                    RichSpan { text: s.text.clone(), marks: m }
                })
                .collect();
            out.push('[');
            out.push_str(&serialize_marks(&inner, 0));
            out.push_str("](");
            out.push_str(&encode_href_parens_ws(href));
            out.push(')');
            index = end;
        } else {
            let mut end = index;
            while end < line.len() && line[end].marks.href.is_none() {
                end += 1;
            }
            out.push_str(&serialize_marks(&line[index..end], 0));
            index = end;
        }
    }
    out
}

/// Paragraphs and lists back as Markdown.
pub fn serialize_rich_text(blocks: &[RichBlock]) -> String {
    let mut lines = Vec::new();
    for block in blocks {
        match block {
            RichBlock::Paragraph { spans } => lines.push(serialize_line(spans)),
            RichBlock::Bullets { items } => {
                for item in items {
                    lines.push(format!("- {}", serialize_line(item)));
                }
            }
            RichBlock::Numbers { items } => {
                for (index, item) in items.iter().enumerate() {
                    lines.push(format!("{}. {}", index + 1, serialize_line(item)));
                }
            }
        }
    }
    lines.join("\n")
}

fn line_text(line: &[RichSpan]) -> String {
    line.iter().map(|s| s.text.as_str()).collect()
}

/// The words alone, one line per paragraph or item, for labels and search.
pub fn rich_text_plain(source: &str) -> String {
    let mut lines = Vec::new();
    for block in parse_rich_text(source) {
        match block {
            RichBlock::Paragraph { spans } => lines.push(line_text(&spans)),
            RichBlock::Bullets { items } | RichBlock::Numbers { items } => {
                for item in items {
                    lines.push(line_text(&item));
                }
            }
        }
    }
    lines.join("\n")
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

fn line_html(line: &[RichSpan]) -> String {
    if line.is_empty() {
        return "<br>".to_owned();
    }
    let mut out = String::new();
    for span in line {
        let mut html = escape_html(&span.text);
        if span.marks.underline == Some(true) {
            html = format!("<u>{html}</u>");
        }
        if span.marks.italic == Some(true) {
            html = format!("<i>{html}</i>");
        }
        if span.marks.bold == Some(true) {
            html = format!("<b>{html}</b>");
        }
        if let Some(ref href) = span.marks.href {
            html = format!("<a href=\"{}\">{html}</a>", escape_html(href));
        }
        out.push_str(&html);
    }
    out
}

/// The HTML an editor starts from: a div per paragraph, lists as lists, and every word escaped.
pub fn rich_text_html(source: &str) -> String {
    let mut out = String::new();
    for block in parse_rich_text(source) {
        match block {
            RichBlock::Paragraph { spans } => {
                out.push_str("<div>");
                out.push_str(&line_html(&spans));
                out.push_str("</div>");
            }
            RichBlock::Bullets { items } => {
                out.push_str("<ul>");
                for item in items {
                    out.push_str("<li>");
                    out.push_str(&line_html(&item));
                    out.push_str("</li>");
                }
                out.push_str("</ul>");
            }
            RichBlock::Numbers { items } => {
                out.push_str("<ol>");
                for item in items {
                    out.push_str("<li>");
                    out.push_str(&line_html(&item));
                    out.push_str("</li>");
                }
                out.push_str("</ol>");
            }
        }
    }
    out
}

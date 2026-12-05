//! A fetched page as plain text lines for `web_fetch` (port of `main/services/web-page-text.ts`).
//!
//! HTML becomes one line per block (headings marked with `#`, list items with `- `, table cells
//! joined by ` | `), without scripts, styles, navigation, footers or hidden elements, and without
//! link addresses.

use crate::html::{Document, NodeKind, parse};
use crate::is_js_whitespace;

/// `WebPageText`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebPageText {
    /// The `<title>`, whitespace collapsed.
    pub title: String,
    /// The text lines.
    pub text: String,
}

const SKIPPED: [&str; 17] = [
    "head", "script", "style", "noscript", "template", "svg", "math", "canvas", "iframe", "object", "embed", "nav",
    "footer", "aside", "dialog", "select", "option",
];
const BLOCKS: [&str; 38] = [
    "address",
    "article",
    "blockquote",
    "body",
    "caption",
    "dd",
    "details",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "html",
    "li",
    "main",
    "ol",
    "p",
    "pre",
    "section",
    "summary",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
];

fn is_block(tag: &str) -> bool {
    BLOCKS.contains(&tag)
}

fn is_cell(tag: &str) -> bool {
    tag == "td" || tag == "th"
}

/// `\s+` to one space.
fn collapse(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut in_space = false;
    for c in value.chars() {
        if is_js_whitespace(c) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

fn trim(s: &str) -> &str {
    s.trim_matches(is_js_whitespace)
}

#[derive(Default)]
struct LineWriter {
    lines: Vec<String>,
    current: String,
    prefix: String,
    cell_count: usize,
}

impl LineWriter {
    fn text(&mut self, value: &str) {
        let collapsed = collapse(value);
        if trim(&collapsed).is_empty() {
            if !self.current.is_empty() && !self.current.ends_with(' ') {
                self.current.push(' ');
            }
            return;
        }
        if self.current.is_empty() {
            self.current = format!("{}{}", self.prefix, collapsed.trim_start_matches(is_js_whitespace));
        } else if self.current.ends_with(' ') {
            self.current.push_str(collapsed.trim_start_matches(is_js_whitespace));
        } else {
            self.current.push_str(&collapsed);
        }
    }

    fn preformatted(&mut self, value: &str) {
        self.flush();
        let normalized = value.replace("\r\n", "\n").replace('\r', "\n");
        for line in normalized.split('\n') {
            self.lines.push(line.trim_end_matches(is_js_whitespace).to_owned());
        }
    }

    fn cell(&mut self) {
        if self.cell_count > 0 && !trim(&self.current).is_empty() {
            self.current = format!("{} | ", self.current.trim_end_matches(is_js_whitespace));
        }
        self.cell_count += 1;
    }

    fn start_block(&mut self, prefix: &str) {
        // A block that opens before any text keeps the pending marker: <li><p>.
        let pending = if trim(&self.current).is_empty() { self.prefix.clone() } else { String::new() };
        self.flush();
        // One blank line before a heading keeps sections apart; nothing else adds lines.
        if prefix.starts_with('#') && self.lines.last().is_some_and(|l| !l.is_empty()) {
            self.lines.push(String::new());
        }
        self.prefix = if prefix.is_empty() { pending } else { prefix.to_owned() };
    }

    fn flush(&mut self) {
        let line = trim(&self.current).to_owned();
        if !line.is_empty() && line != trim(&self.prefix) {
            self.lines.push(strip_trailing_bar(&line));
        }
        self.current.clear();
        self.prefix.clear();
    }

    fn end_row(&mut self) {
        self.flush();
        self.cell_count = 0;
    }

    fn result(mut self) -> String {
        self.flush();
        trim(&self.lines.join("\n")).to_owned()
    }
}

/// `/\s*\|\s*$/` removed.
fn strip_trailing_bar(line: &str) -> String {
    let t = line.trim_end_matches(is_js_whitespace);
    match t.strip_suffix('|') {
        Some(rest) => rest.trim_end_matches(is_js_whitespace).to_owned(),
        None => line.to_owned(),
    }
}

fn hidden(doc: &Document, id: usize) -> bool {
    if doc.attribute(id, "hidden").is_some() {
        return true;
    }
    if doc.attribute(id, "aria-hidden") == Some("true") {
        return true;
    }
    doc.attribute(id, "style").is_some_and(|style| {
        let s: String = style.chars().filter(|c| !is_js_whitespace(*c)).collect::<String>().to_lowercase();
        s.contains("display:none") || s.contains("visibility:hidden")
    })
}

fn title_of(doc: &Document, head: usize) -> String {
    let Some(title) = doc.nodes[head].children.iter().copied().find(|&c| doc.tag(c) == Some("title")) else {
        return String::new();
    };
    let joined: String = doc.nodes[title]
        .children
        .iter()
        .filter_map(|&c| match &doc.nodes[c].kind {
            NodeKind::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    trim(&collapse(&joined)).to_owned()
}

fn heading_level(tag: &str) -> usize {
    match tag.as_bytes() {
        [b'h', d @ b'1'..=b'6'] => usize::from(d - b'0'),
        _ => 0,
    }
}

enum Frame {
    Enter(usize),
    Exit(String),
}

/// `htmlToPageText`.
pub fn html_to_page_text(html: &str) -> WebPageText {
    let doc = parse(html);
    let mut writer = LineWriter::default();
    let mut title = String::new();
    let mut cell_depth = 0usize;
    // Explicit stack: a deeply nested page must not overflow the call stack.
    let mut stack = vec![Frame::Enter(0)];
    while let Some(frame) = stack.pop() {
        let id = match frame {
            Frame::Exit(tag) => {
                if is_cell(&tag) {
                    cell_depth = cell_depth.saturating_sub(1);
                }
                if tag == "tr" {
                    writer.end_row();
                } else if is_block(&tag) && !is_cell(&tag) {
                    // Blocks inside a table cell stay on the row's line.
                    if cell_depth > 0 {
                        writer.text(" ");
                    } else {
                        writer.flush();
                    }
                }
                continue;
            }
            Frame::Enter(id) => id,
        };
        match &doc.nodes[id].kind {
            NodeKind::Text(value) => {
                writer.text(value);
                continue;
            }
            NodeKind::Comment => continue,
            NodeKind::Document => {}
            NodeKind::Element { tag, .. } => {
                let tag = tag.as_str();
                if tag == "head" && title.is_empty() {
                    title = title_of(&doc, id);
                }
                if SKIPPED.contains(&tag) || hidden(&doc, id) {
                    continue;
                }
                if tag == "br" {
                    writer.flush();
                    continue;
                }
                if tag == "pre" {
                    let mut text = String::new();
                    let mut inner: Vec<usize> = doc.nodes[id].children.iter().rev().copied().collect();
                    while let Some(child) = inner.pop() {
                        match &doc.nodes[child].kind {
                            NodeKind::Text(t) => text.push_str(t),
                            NodeKind::Element { .. } => inner.extend(doc.nodes[child].children.iter().rev()),
                            _ => {}
                        }
                    }
                    writer.preformatted(&text);
                    continue;
                }
                if is_cell(tag) {
                    writer.cell();
                    cell_depth += 1;
                } else if cell_depth > 0 && is_block(tag) && tag != "tr" && tag != "table" {
                    writer.text(" ");
                } else if is_block(tag) {
                    let level = heading_level(tag);
                    let prefix = if level > 0 {
                        format!("{} ", "#".repeat(level))
                    } else if tag == "li" {
                        "- ".to_owned()
                    } else {
                        String::new()
                    };
                    writer.start_block(&prefix);
                }
                stack.push(Frame::Exit(tag.to_owned()));
            }
        }
        for &child in doc.nodes[id].children.iter().rev() {
            stack.push(Frame::Enter(child));
        }
    }
    WebPageText { title, text: writer.result() }
}

/// `plainPageText`: non-HTML bodies keep their lines, with line endings made plain.
pub fn plain_page_text(body: &str) -> WebPageText {
    let normalized = body.replace("\r\n", "\n").replace('\r', "\n");
    WebPageText { title: String::new(), text: trim(&normalized).to_owned() }
}

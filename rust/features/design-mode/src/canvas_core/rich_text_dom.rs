//! Reads rich-text editor DOM trees back into `aiden_design_core::rich_text` blocks
//! (`renderer/design/rich-text-dom.ts`).

use std::collections::HashMap;

use aiden_design_core::rich_text::{RichBlock, RichLine, RichMarks, RichSpan, safe_link_href};

const BLOCK_TAGS: [&str; 12] =
    ["DIV", "P", "H1", "H2", "H3", "H4", "H5", "H6", "BLOCKQUOTE", "PRE", "SECTION", "ARTICLE"];
const LIST_TAGS: [&str; 2] = ["UL", "OL"];
const SKIPPED_TAGS: [&str; 3] = ["SCRIPT", "STYLE", "TEMPLATE"];
const VOID_TAGS: [&str; 14] =
    ["AREA", "BASE", "BR", "COL", "EMBED", "HR", "IMG", "INPUT", "LINK", "META", "PARAM", "SOURCE", "TRACK", "WBR"];

/// An element node in a parsed HTML fragment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomElement {
    /// Uppercase HTML tag name (e.g. `"DIV"`, `"STRONG"`, `"BR"`).
    pub tag_name: String,
    /// Lowercase attribute name -> decoded value.
    pub attributes: HashMap<String, String>,
    /// Child nodes.
    pub children: Vec<DomNode>,
}

impl DomElement {
    /// Creates an empty element with the given tag name (uppercased).
    pub fn new(tag_name: &str) -> Self {
        Self { tag_name: tag_name.to_ascii_uppercase(), attributes: HashMap::new(), children: Vec::new() }
    }

    /// Reads an attribute case-insensitively.
    pub fn get_attribute(&self, name: &str) -> Option<&str> {
        self.attributes.get(&name.to_ascii_lowercase()).map(String::as_str)
    }
}

/// A DOM node (text or element) passed to [`read_rich_dom`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomNode {
    /// Text node (`nodeType === 3`).
    Text(String),
    /// Element node (`nodeType === 1`).
    Element(DomElement),
}

fn is_block_tag(tag: &str) -> bool {
    BLOCK_TAGS.contains(&tag)
}

fn is_list_tag(tag: &str) -> bool {
    LIST_TAGS.contains(&tag)
}

fn is_skipped_tag(tag: &str) -> bool {
    SKIPPED_TAGS.contains(&tag)
}

fn is_void_tag(tag: &str) -> bool {
    VOID_TAGS.contains(&tag)
}

fn parse_inline_styles(style: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for decl in style.split(';') {
        if let Some((prop, val)) = decl.split_once(':') {
            let key = prop.trim().to_ascii_lowercase();
            let value = val.trim().to_owned();
            if !key.is_empty() {
                map.insert(key, value);
            }
        }
    }
    map
}

fn marks_of(element: &DomElement, marks: &RichMarks) -> RichMarks {
    let mut next = marks.clone();
    match element.tag_name.as_str() {
        "B" | "STRONG" => next.bold = Some(true),
        "I" | "EM" => next.italic = Some(true),
        "U" | "INS" => next.underline = Some(true),
        "A" => {
            if let Some(href) = element.get_attribute("href").and_then(safe_link_href) {
                next.href = Some(href);
            }
        }
        _ => {}
    }
    if let Some(style_attr) = element.get_attribute("style") {
        let styles = parse_inline_styles(style_attr);
        if let Some(weight) = styles.get("font-weight") {
            let trimmed = weight.trim();
            if trimmed.eq_ignore_ascii_case("bold")
                || trimmed.eq_ignore_ascii_case("bolder")
                || trimmed.parse::<f64>().is_ok_and(|n| n >= 600.0)
            {
                next.bold = Some(true);
            }
        }
        if styles.get("font-style").is_some_and(|s| s.trim().eq_ignore_ascii_case("italic")) {
            next.italic = Some(true);
        }
        let dec = styles.get("text-decoration").map(String::as_str).unwrap_or("");
        let dec_line = styles.get("text-decoration-line").map(String::as_str).unwrap_or("");
        if dec.to_ascii_lowercase().contains("underline") || dec_line.to_ascii_lowercase().contains("underline") {
            next.underline = Some(true);
        }
    }
    next
}

fn push_text(line: &mut RichLine, text: &str, marks: &RichMarks) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = line.last_mut()
        && last.marks == *marks
    {
        last.text.push_str(text);
        return;
    }
    line.push(RichSpan { text: text.to_owned(), marks: marks.clone() });
}

fn add_block(blocks: &mut Vec<RichBlock>, block: RichBlock) {
    match (blocks.last_mut(), block) {
        (Some(RichBlock::Bullets { items: existing }), RichBlock::Bullets { items }) => existing.extend(items),
        (Some(RichBlock::Numbers { items: existing }), RichBlock::Numbers { items }) => existing.extend(items),
        (_, other) => blocks.push(other),
    }
}

fn read_container(children: &[DomNode], marks: &RichMarks) -> Vec<RichBlock> {
    let mut blocks: Vec<RichBlock> = Vec::new();
    let mut line: Option<RichLine> = None;
    let mut after_break = false;

    fn end_line(blocks: &mut Vec<RichBlock>, line: &mut Option<RichLine>, after_break: &mut bool) {
        if let Some(spans) = line.take() {
            blocks.push(RichBlock::Paragraph { spans });
        }
        *after_break = false;
    }

    fn visit_inline(
        child: &DomNode,
        current: &RichMarks,
        blocks: &mut Vec<RichBlock>,
        line: &mut Option<RichLine>,
        after_break: &mut bool,
    ) {
        match child {
            DomNode::Text(raw) => {
                let text = raw.replace(['\u{00a0}', '\n'], " ");
                if text.is_empty() {
                    return;
                }
                let active_line = line.get_or_insert_with(Vec::new);
                push_text(active_line, &text, current);
                *after_break = false;
            }
            DomNode::Element(element) => {
                let tag = element.tag_name.as_str();
                if is_skipped_tag(tag) {
                    return;
                }
                if tag == "BR" {
                    blocks.push(RichBlock::Paragraph { spans: line.take().unwrap_or_default() });
                    *line = Some(Vec::new());
                    *after_break = true;
                    return;
                }
                if is_block_tag(tag) || is_list_tag(tag) || tag == "LI" {
                    if !(*after_break && line.as_ref().is_some_and(Vec::is_empty)) {
                        end_line(blocks, line, after_break);
                    }
                    *line = None;
                    *after_break = false;
                    let inner = marks_of(element, current);
                    if is_list_tag(tag) {
                        let mut items: Vec<RichLine> = Vec::new();
                        for item in &element.children {
                            let sub_blocks = match item {
                                DomNode::Element(el) => read_container(&el.children, &marks_of(el, &inner)),
                                DomNode::Text(_) => read_container(std::slice::from_ref(item), &inner),
                            };
                            for block in sub_blocks {
                                match block {
                                    RichBlock::Paragraph { spans } => items.push(spans),
                                    RichBlock::Bullets { items: sub } | RichBlock::Numbers { items: sub } => {
                                        items.extend(sub);
                                    }
                                }
                            }
                        }
                        if !items.is_empty() {
                            let list_block =
                                if tag == "UL" { RichBlock::Bullets { items } } else { RichBlock::Numbers { items } };
                            add_block(blocks, list_block);
                        }
                    } else {
                        for block in read_container(&element.children, &inner) {
                            add_block(blocks, block);
                        }
                    }
                    return;
                }
                let inner = marks_of(element, current);
                for grandchild in &element.children {
                    visit_inline(grandchild, &inner, blocks, line, after_break);
                }
            }
        }
    }

    for child in children {
        visit_inline(child, marks, &mut blocks, &mut line, &mut after_break);
    }
    if line.is_some() && !(after_break && line.as_ref().is_some_and(Vec::is_empty)) {
        end_line(&mut blocks, &mut line, &mut after_break);
    }
    blocks
}

/// Reads an editor root element's contents as paragraphs and lists (`readRichDom`).
pub fn read_rich_dom(root: &DomElement) -> Vec<RichBlock> {
    read_container(&root.children, &RichMarks::default())
}

/// Decodes common HTML character references (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&#39;`, `&apos;`,
/// `&nbsp;`, numeric `&#...;` and `&#x...;`).
fn decode_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';') {
            let entity = &after[..semi];
            let decoded = match entity {
                "amp" => Some("&".to_owned()),
                "lt" => Some("<".to_owned()),
                "gt" => Some(">".to_owned()),
                "quot" => Some("\"".to_owned()),
                "apos" => Some("'".to_owned()),
                "nbsp" => Some("\u{00a0}".to_owned()),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16).ok().and_then(char::from_u32).map(|c| c.to_string())
                }
                _ if entity.starts_with('#') => {
                    entity[1..].parse::<u32>().ok().and_then(char::from_u32).map(|c| c.to_string())
                }
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push_str(&ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Parses an HTML fragment (such as a `contenteditable` div's `innerHTML`) into a root
/// [`DomElement`].
pub fn parse_html_fragment(html: &str) -> DomElement {
    let mut stack: Vec<DomElement> = vec![DomElement::new("DIV")];
    let bytes = html.as_bytes();
    let mut pos = 0usize;

    while pos < bytes.len() {
        let Some(slice) = html.get(pos..) else {
            break;
        };
        let Some(lt_rel) = slice.find('<') else {
            let text = decode_entities(slice);
            if !text.is_empty()
                && let Some(top) = stack.last_mut()
            {
                top.children.push(DomNode::Text(text));
            }
            break;
        };
        if lt_rel > 0 {
            let text = decode_entities(&slice[..lt_rel]);
            if !text.is_empty()
                && let Some(top) = stack.last_mut()
            {
                top.children.push(DomNode::Text(text));
            }
            pos += lt_rel;
            continue;
        }

        // Comment `<!-- ... -->`
        if let Some(comment_rest) = slice.strip_prefix("<!--") {
            if let Some(end_rel) = comment_rest.find("-->") {
                pos += 4 + end_rel + 3;
            } else {
                break;
            }
            continue;
        }

        // Find tag end `>` respecting quoted attributes.
        let mut quote: Option<u8> = None;
        let mut gt_rel = None;
        for (idx, &b) in slice.as_bytes().iter().enumerate().skip(1) {
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                }
            } else if b == b'"' || b == b'\'' {
                quote = Some(b);
            } else if b == b'>' {
                gt_rel = Some(idx);
                break;
            }
        }
        let Some(gt_rel) = gt_rel else {
            // Unterminated `<`: treat rest as text.
            let text = decode_entities(slice);
            if !text.is_empty()
                && let Some(top) = stack.last_mut()
            {
                top.children.push(DomNode::Text(text));
            }
            break;
        };

        let inner = slice[1..gt_rel].trim();
        pos += gt_rel + 1;

        if inner.is_empty() || inner.starts_with('!') || inner.starts_with('?') {
            continue;
        }

        if let Some(closing) = inner.strip_prefix('/') {
            let tag = closing.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
            if stack.len() > 1
                && let Some(match_idx) = stack[1..].iter().rposition(|el| el.tag_name == tag).map(|i| i + 1)
            {
                while stack.len() > match_idx {
                    if let Some(closed) = stack.pop()
                        && let Some(parent) = stack.last_mut()
                    {
                        parent.children.push(DomNode::Element(closed));
                    }
                }
            }
            continue;
        }

        let self_closing = inner.ends_with('/');
        let tag_body = inner.strip_suffix('/').unwrap_or(inner).trim();
        let name_end = tag_body.find(|c: char| c.is_ascii_whitespace() || c == '/').unwrap_or(tag_body.len());
        let tag_name = tag_body[..name_end].to_ascii_uppercase();
        if tag_name.is_empty() {
            continue;
        }
        let attrs_raw = tag_body[name_end..].trim();
        let mut el = DomElement::new(&tag_name);
        parse_attributes(attrs_raw, &mut el.attributes);

        // Raw-text skipped elements (`<script>`, `<style>`): consume until closing tag.
        if matches!(tag_name.as_str(), "SCRIPT" | "STYLE") && !self_closing {
            let close_needle = format!("</{tag_name}>");
            if let Some(rest) = html.get(pos..) {
                let lower_rest = rest.to_ascii_uppercase();
                if let Some(found) = lower_rest.find(&close_needle) {
                    el.children.push(DomNode::Text(rest[..found].to_owned()));
                    pos += found + close_needle.len();
                } else {
                    pos = html.len();
                }
            }
            if let Some(parent) = stack.last_mut() {
                parent.children.push(DomNode::Element(el));
            }
            continue;
        }

        if self_closing || is_void_tag(&tag_name) {
            if let Some(parent) = stack.last_mut() {
                parent.children.push(DomNode::Element(el));
            }
        } else {
            stack.push(el);
        }
    }

    while stack.len() > 1 {
        if let Some(closed) = stack.pop()
            && let Some(parent) = stack.last_mut()
        {
            parent.children.push(DomNode::Element(closed));
        }
    }
    stack.into_iter().next().unwrap_or_else(|| DomElement::new("DIV"))
}

fn parse_attributes(input: &str, out: &mut HashMap<String, String>) {
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let name = input[name_start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let value = if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let val_start = i;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                let raw = &input[val_start..i];
                if i < bytes.len() {
                    i += 1;
                }
                decode_entities(raw)
            } else {
                let val_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                decode_entities(&input[val_start..i])
            }
        } else {
            String::new()
        };
        if !name.is_empty() {
            out.insert(name, value);
        }
    }
}

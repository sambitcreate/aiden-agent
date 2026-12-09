//! Tolerant parser for Aiden UI Markup (AUM) (`renderer/shared/aiden-ui/parse.ts`).

use crate::aiden_ui::types::{AidenUiDiagnostic, AidenUiDiagnosticCode};

/// Parsed attribute value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AumAttrValue {
    /// Quoted string.
    String(String),
    /// Braced `{...}` expression source.
    Expr(String),
    /// Bare boolean attribute.
    Bare,
}

/// Parsed attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AumAttr {
    /// Attribute name.
    pub name: String,
    /// Attribute value.
    pub value: AumAttrValue,
}

/// Parsed element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AumElement {
    /// Tag name.
    pub name: String,
    /// Attributes.
    pub attrs: Vec<AumAttr>,
    /// Children.
    pub children: Vec<AumNode>,
    /// False if still open at EOF.
    pub closed: bool,
}

/// Parsed AUM node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AumNode {
    /// Element node.
    Element(AumElement),
    /// Plain text node.
    Text(String),
    /// Inline `{expr}` node.
    Expr(String),
}

const MAX_OPEN_ELEMENTS: usize = 64;
const MAX_DIAGNOSTICS: usize = 200;

fn is_name_start(b: u8) -> bool {
    b.is_ascii_alphabetic()
}

fn is_name_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')
}

fn is_raw_text_element(name: &str) -> bool {
    matches!(name, "Data" | "Code" | "Math" | "Markdown")
}

struct Frame {
    element: Option<AumElement>,
    children: Vec<AumNode>,
}

/// `parseAum`.
pub fn parse_aum(markup: &str) -> (Vec<AumNode>, Vec<AidenUiDiagnostic>) {
    let bytes = markup.as_bytes();
    let mut diagnostics = Vec::new();
    let mut stack = vec![Frame { element: None, children: Vec::new() }];
    let mut index = 0usize;
    let mut text = String::new();

    let flush_text = |stack: &mut Vec<Frame>, text: &mut String| {
        if !text.is_empty() {
            if let Some(top) = stack.last_mut() {
                top.children.push(AumNode::Text(std::mem::take(text)));
            } else {
                text.clear();
            }
        }
    };

    let mut recovered = |message: String, at: Option<&str>| {
        if diagnostics.len() < MAX_DIAGNOSTICS {
            diagnostics.push(AidenUiDiagnostic {
                code: AidenUiDiagnosticCode::Recovered,
                message,
                at: at.map(str::to_owned),
            });
        }
    };

    let read_braced = |start: usize| -> Option<(String, usize)> {
        let mut depth = 0usize;
        let mut quote: Option<u8> = None;
        let mut cursor = start;
        while cursor < bytes.len() {
            let b = bytes[cursor];
            if let Some(q) = quote {
                if b == b'\\' {
                    cursor += 2;
                    continue;
                }
                if b == q {
                    quote = None;
                }
                cursor += 1;
                continue;
            }
            if b == b'"' || b == b'\'' {
                quote = Some(b);
            } else if b == b'{' {
                depth += 1;
            } else if b == b'}' {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some((markup[start + 1..cursor].to_owned(), cursor + 1));
                }
            }
            cursor += 1;
        }
        None
    };

    let read_name = |start: usize| -> (&str, usize) {
        let mut end = start;
        while end < bytes.len() && is_name_char(bytes[end]) {
            end += 1;
        }
        (&markup[start..end], end)
    };

    let skip_space = |start: usize| -> usize {
        let mut cursor = start;
        while cursor < markup.len() {
            let Some(ch) = markup[cursor..].chars().next() else { break };
            if ch.is_whitespace() {
                cursor += ch.len_utf8();
            } else {
                break;
            }
        }
        cursor
    };

    let close_to = |stack: &mut Vec<Frame>, name: &str| -> bool {
        let mut found = None;
        for depth in (1..stack.len()).rev() {
            if stack[depth].element.as_ref().is_some_and(|e| e.name == name) {
                found = Some(depth);
                break;
            }
        }
        let Some(target) = found else { return false };
        while stack.len() > target {
            if let Some(mut frame) = stack.pop()
                && let Some(mut el) = frame.element
            {
                el.children = std::mem::take(&mut frame.children);
                el.closed = true;
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(AumNode::Element(el));
                }
            }
        }
        true
    };

    while index < markup.len() {
        let b = bytes[index];
        if b == b'<' {
            if markup[index..].starts_with("<!--") {
                flush_text(&mut stack, &mut text);
                if let Some(rel) = markup[index + 4..].find("-->") {
                    index = index + 4 + rel + 3;
                } else {
                    index = markup.len();
                }
                continue;
            }
            if index + 1 < bytes.len() && bytes[index + 1] == b'/' {
                let (name, end) = read_name(index + 2);
                flush_text(&mut stack, &mut text);
                let Some(rel_gt) = markup[end..].find('>') else {
                    index = markup.len();
                    continue;
                };
                if !close_to(&mut stack, name) {
                    recovered(format!("Stray </{name}>"), Some(name));
                }
                index = end + rel_gt + 1;
                continue;
            }
            if index + 1 < bytes.len() && is_name_start(bytes[index + 1]) {
                flush_text(&mut stack, &mut text);
                let (name, name_end) = read_name(index + 1);
                if name_end >= bytes.len() {
                    index = markup.len();
                    continue;
                }
                let mut element =
                    AumElement { name: name.to_owned(), attrs: Vec::new(), children: Vec::new(), closed: false };
                let mut cursor = name_end;
                let mut self_closing = false;
                loop {
                    cursor = skip_space(cursor);
                    if cursor >= bytes.len() {
                        break;
                    }
                    let c = bytes[cursor];
                    if c == b'>' {
                        cursor += 1;
                        break;
                    }
                    if c == b'/' && cursor + 1 < bytes.len() && bytes[cursor + 1] == b'>' {
                        cursor += 2;
                        self_closing = true;
                        break;
                    }
                    if c == b'/' && cursor + 1 >= bytes.len() {
                        cursor += 1;
                        break;
                    }
                    if !is_name_start(c) {
                        let ch = markup[cursor..].chars().next().unwrap_or('?');
                        recovered(format!("Unexpected \"{ch}\" in <{name}>"), Some(name));
                        cursor += ch.len_utf8();
                        continue;
                    }
                    let (attr_name, attr_end) = read_name(cursor);
                    cursor = skip_space(attr_end);
                    if attr_end >= bytes.len() {
                        cursor = bytes.len();
                        break;
                    }
                    if cursor >= bytes.len() || bytes[cursor] != b'=' {
                        element.attrs.push(AumAttr { name: attr_name.to_owned(), value: AumAttrValue::Bare });
                        continue;
                    }
                    cursor = skip_space(cursor + 1);
                    if cursor >= bytes.len() {
                        cursor = bytes.len();
                        break;
                    }
                    let opener = bytes[cursor];
                    if opener == b'"' || opener == b'\'' {
                        let opener_ch = opener as char;
                        if let Some(rel_close) = markup[cursor + 1..].find(opener_ch) {
                            let close = cursor + 1 + rel_close;
                            element.attrs.push(AumAttr {
                                name: attr_name.to_owned(),
                                value: AumAttrValue::String(markup[cursor + 1..close].to_owned()),
                            });
                            cursor = close + 1;
                        } else {
                            recovered(format!("Unterminated value for {attr_name}"), Some(name));
                            cursor = bytes.len();
                            break;
                        }
                    } else if opener == b'{' {
                        if let Some((src, end_brace)) = read_braced(cursor) {
                            element.attrs.push(AumAttr {
                                name: attr_name.to_owned(),
                                value: AumAttrValue::Expr(src.trim().to_owned()),
                            });
                            cursor = end_brace;
                        } else {
                            recovered(format!("Unterminated expression for {attr_name}"), Some(name));
                            cursor = bytes.len();
                            break;
                        }
                    } else {
                        recovered(format!("Unquoted value for {attr_name}"), Some(name));
                        let (val, val_end) = read_name(cursor);
                        element
                            .attrs
                            .push(AumAttr { name: attr_name.to_owned(), value: AumAttrValue::String(val.to_owned()) });
                        cursor = val_end.max(cursor + 1);
                    }
                }
                index = cursor;
                if self_closing {
                    element.closed = true;
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(AumNode::Element(element));
                    }
                    continue;
                }
                if index >= bytes.len() {
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(AumNode::Element(element));
                    }
                    continue;
                }
                if stack.len() > MAX_OPEN_ELEMENTS {
                    element.closed = true;
                    let el_name = element.name.clone();
                    recovered(format!("Elements nest more than {MAX_OPEN_ELEMENTS} deep"), Some(&el_name));
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(AumNode::Element(element));
                    }
                    continue;
                }
                if is_raw_text_element(&element.name) {
                    let closer = format!("</{}>", element.name);
                    if let Some(rel) = markup[index..].find(&closer) {
                        let body = markup[index..index + rel].trim();
                        if !body.is_empty() {
                            element.children.push(AumNode::Text(body.to_owned()));
                        }
                        element.closed = true;
                        index = index + rel + closer.len();
                    } else {
                        let body = markup[index..].trim();
                        if !body.is_empty() {
                            element.children.push(AumNode::Text(body.to_owned()));
                        }
                        element.closed = false;
                        index = markup.len();
                    }
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(AumNode::Element(element));
                    }
                    continue;
                }
                stack.push(Frame { element: Some(element), children: Vec::new() });
                continue;
            }
            if index + 1 >= bytes.len() {
                index += 1;
                continue;
            }
            text.push('<');
            index += 1;
            continue;
        }
        if b == b'{' {
            flush_text(&mut stack, &mut text);
            if let Some((src, end_brace)) = read_braced(index) {
                let trimmed = src.trim();
                if !trimmed.is_empty()
                    && let Some(top) = stack.last_mut()
                {
                    top.children.push(AumNode::Expr(trimmed.to_owned()));
                }
                index = end_brace;
            } else {
                recovered("Unterminated expression".to_owned(), None);
                index = markup.len();
            }
            continue;
        }
        if let Some(ch) = markup[index..].chars().next() {
            text.push(ch);
            index += ch.len_utf8();
        } else {
            break;
        }
    }

    flush_text(&mut stack, &mut text);
    let open_count = stack.len().saturating_sub(1);
    while stack.len() > 1 {
        if let Some(mut frame) = stack.pop()
            && let Some(mut el) = frame.element
        {
            el.children = std::mem::take(&mut frame.children);
            el.closed = false;
            if let Some(parent) = stack.last_mut() {
                parent.children.push(AumNode::Element(el));
            }
        }
    }
    if open_count > 0 {
        recovered(format!("Auto-closed {open_count} open element(s)"), None);
    }
    let nodes = stack.pop().map_or_else(Vec::new, |f| f.children);
    (nodes, diagnostics)
}

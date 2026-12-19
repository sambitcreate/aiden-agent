//! Human-readable names for items on the design canvas (`renderer/design/item-names.ts`).

use aiden_core::{utf16_len, utf16_prefix};
use aiden_design_core::schema::{DesignFrame, DesignFrameKind, DesignShapeKind};

/// What a person calls each kind of item (`designKindName`).
pub fn design_kind_name(frame: &DesignFrame) -> &'static str {
    match frame.kind {
        DesignFrameKind::File => "Page",
        DesignFrameKind::Artifact => "Artifact",
        DesignFrameKind::Image => "Image",
        DesignFrameKind::Note => "Note",
        DesignFrameKind::Group => "Group",
        DesignFrameKind::Text => "Text",
        DesignFrameKind::Shape => {
            if frame.shape == Some(DesignShapeKind::Oval) {
                "Oval"
            } else {
                "Rectangle"
            }
        }
        DesignFrameKind::Connector => {
            if frame.arrow.is_some() {
                "Arrow"
            } else {
                "Line"
            }
        }
        DesignFrameKind::Stroke => "Drawing",
        DesignFrameKind::Frame => "Artboard",
        DesignFrameKind::App => "App page",
        DesignFrameKind::Styles => "Styles",
        DesignFrameKind::Component => "Component",
    }
}

fn strip_list_prefix(line: &str) -> &str {
    let trimmed = line.trim_start();
    if let Some(rest) = trimmed.strip_prefix('-').or_else(|| trimmed.strip_prefix('*')) {
        if rest.starts_with(char::is_whitespace) {
            return rest.trim_start();
        }
        return line;
    }
    let digit_end = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digit_end > 0
        && let Some(after_digits) = trimmed.get(digit_end..)
        && let Some(after_dot) = after_digits.strip_prefix('.')
        && after_dot.starts_with(char::is_whitespace)
    {
        return after_dot.trim_start();
    }
    line
}

fn strip_inline_markup(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(rest) = line.get(i..) {
            if rest.starts_with("<u>") {
                i += 3;
                continue;
            }
            if rest.starts_with("</u>") {
                i += 4;
                continue;
            }
            if rest.starts_with("**") {
                i += 2;
                continue;
            }
            if rest.starts_with('*') || rest.starts_with('[') {
                i += 1;
                continue;
            }
            if rest.starts_with("](")
                && let Some(close) = rest[2..].find(')')
            {
                i += 2 + close + 1;
                continue;
            }
            if let Some(ch) = rest.chars().next() {
                out.push(ch);
                i += ch.len_utf8();
                continue;
            }
        }
        break;
    }
    out
}

/// An item's name in the panel: its title, or what it is (`designItemName`).
///
/// A note or text item that was never renamed goes by its first words (UTF-16 clipped to 40).
pub fn design_item_name(frame: &DesignFrame) -> String {
    let title = frame.title.trim();
    let kind_name = design_kind_name(frame);
    if matches!(frame.kind, DesignFrameKind::Note | DesignFrameKind::Text) && (title.is_empty() || title == kind_name) {
        let first_line = frame.text.as_deref().unwrap_or("").split('\n').find_map(|raw| {
            let cleaned = strip_inline_markup(strip_list_prefix(raw));
            let trimmed = cleaned.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        });
        if let Some(words) = first_line {
            return if utf16_len(&words) > 40 { format!("{}…", utf16_prefix(&words, 39)) } else { words };
        }
    }
    if title.is_empty() { kind_name.to_owned() } else { title.to_owned() }
}

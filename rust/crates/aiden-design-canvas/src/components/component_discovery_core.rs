//! JSX-safe O(n) static top-level-export scanner for `*.canvas.{tsx,jsx}` files
//! (`main/services/design-canvas/components/component-discovery-core.ts`).

use std::collections::HashSet;

use aiden_design_core::component_frame::{ComponentFrameLimits, is_component_export_name};
use aiden_design_core::page_text::page_text_str;
use serde::{Deserialize, Serialize};

/// Discovery bounds matching `COMPONENT_DISCOVERY_LIMITS`.
pub struct ComponentDiscoveryLimits;

impl ComponentDiscoveryLimits {
    /// Maximum directory walk depth.
    pub const MAX_DEPTH: usize = 10;
    /// Maximum directory entries inspected.
    pub const MAX_ENTRIES: usize = 2000;
    /// Maximum canvas files collected.
    pub const MAX_FILES: usize = 100;
    /// Maximum size of one canvas file in bytes (256 KiB).
    pub const MAX_FILE_BYTES: u64 = 256 * 1024;
    /// Maximum exported cards recorded per file.
    pub const MAX_EXPORTS_PER_FILE: usize = 40;
    /// Maximum total cards across all discovered files.
    pub const MAX_TOTAL_CARDS: usize = 500;
    /// Maximum size of `.aiden/canvas/setup.*` in bytes (512 KiB).
    pub const MAX_SETUP_BYTES: u64 = 512 * 1024;
    /// Discovery cache TTL in ms.
    pub const CACHE_TTL_MS: u64 = 5000;
    /// Maximum display title characters.
    pub const TITLE_CHARS: usize = 120;
}

/// Directory names skipped during component discovery (lowercase).
pub const COMPONENT_DISCOVERY_SKIP_DIRS: [&str; 6] =
    ["node_modules", "dist", "build", "out", "coverage", "storybook-static"];

/// Ordered setup file candidates checked inside `<appRoot>` and `<workspaceRoot>`.
pub const CANVAS_SETUP_CANDIDATES: [&str; 4] =
    [".aiden/canvas/setup.tsx", ".aiden/canvas/setup.ts", ".aiden/canvas/setup.jsx", ".aiden/canvas/setup.js"];

/// Optional static metadata from `export const meta = { width?, height?, title? }`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanvasCardMeta {
    /// Clamped card width (`120..=4000`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    /// Clamped card height (`80..=4000`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,
    /// Cleaned static title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// One scanned component card export from a `*.canvas.{tsx,jsx}` file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScannedCanvasCard {
    /// Uppercase export identifier.
    pub export_name: String,
    /// Optional width from file `meta`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    /// Optional height from file `meta`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,
    /// Optional card title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// Result of scanning one `*.canvas.{tsx,jsx}` source string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanCanvasFileResult {
    /// Parsed cleanly.
    Ok {
        /// Optional static file `meta`.
        meta: Option<CanvasCardMeta>,
        /// Extracted component card exports.
        cards: Vec<ScannedCanvasCard>,
    },
    /// Unclosed string/comment/template/JSX, excessive nesting, or malformed export syntax.
    Unreadable,
}

/// Result of [`scan_canvas_file_with_stats`] with deterministic step count for linear-time tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanCanvasFileWithStats {
    /// Scan outcome.
    pub result: ScanCanvasFileResult,
    /// Deterministic lexer + token-scan step count.
    pub steps: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    Ident,
    String,
    Number,
    Punct,
    Newline,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    value: String,
    start: usize,
    end: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrevKind {
    Start,
    Op,
    PunctOpen,
    Ident,
    Literal,
    PunctClose,
    KeywordExpr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JsxTagMode {
    CodeEntry,
    JsxChild,
}

#[derive(Debug, Clone)]
enum StackFrame {
    Code { braces: usize, parens: usize, brackets: usize, stop_on_brace: bool, prev: PrevKind },
    Template,
    JsxText { tag_depth: usize },
    JsxTag { mode: JsxTagMode, angle_depth: usize, saw_generic_marker: bool },
}

const MAX_LEXER_STACK_DEPTH: usize = 256;

fn is_expr_prefix_keyword(word: &str) -> bool {
    matches!(
        word,
        "return"
            | "yield"
            | "await"
            | "throw"
            | "case"
            | "typeof"
            | "void"
            | "delete"
            | "in"
            | "instanceof"
            | "of"
            | "new"
            | "else"
            | "do"
            | "default"
            | "export"
    )
}

fn is_ident_start_byte(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$' || b > 127
}

fn is_ident_part_byte(b: u8) -> bool {
    is_ident_start_byte(b) || b.is_ascii_digit()
}

fn is_ws_byte(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | 11 | 12 | b'\r' | b'\n')
}

fn next_char_end(s: &str, byte_idx: usize) -> usize {
    if byte_idx >= s.len() {
        return s.len();
    }
    s[byte_idx..].chars().next().map(|c| byte_idx + c.len_utf8()).unwrap_or(s.len())
}

fn is_all_caps_constant(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_uppercase()
        && bytes[1..].iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
}

fn is_plain_data_initializer(tok: Option<&Token>) -> bool {
    let Some(t) = tok else {
        return false;
    };
    match t.kind {
        TokenKind::String | TokenKind::Number => true,
        TokenKind::Punct => t.value == "{" || t.value == "[",
        TokenKind::Ident => matches!(t.value.as_str(), "true" | "false" | "null" | "undefined"),
        TokenKind::Newline => false,
    }
}

fn skip_string(source: &str, start: usize, quote: u8) -> Option<usize> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut p = start + 1;
    while p < len {
        let c = bytes[p];
        if c == b'\\' {
            p = next_char_end(source, p + 1);
            continue;
        }
        if c == quote {
            return Some(p + 1);
        }
        if c == b'\n' || c == b'\r' {
            return None;
        }
        p = next_char_end(source, p);
    }
    None
}

fn skip_regex(source: &str, start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut p = start + 1;
    let mut in_class = false;
    while p < len {
        let c = bytes[p];
        if c == b'\\' {
            p = next_char_end(source, p + 1);
            continue;
        }
        if c == b'\n' || c == b'\r' {
            return None;
        }
        if c == b'[' {
            in_class = true;
        } else if c == b']' {
            in_class = false;
        } else if c == b'/' && !in_class {
            p += 1;
            while p < len && is_ident_part_byte(bytes[p]) {
                p = next_char_end(source, p);
            }
            return Some(p);
        }
        p = next_char_end(source, p);
    }
    None
}

fn push_frame(stack: &mut Vec<StackFrame>, frame: StackFrame) -> bool {
    if stack.len() >= MAX_LEXER_STACK_DEPTH {
        return false;
    }
    stack.push(frame);
    true
}

fn enter_jsx_tag(source: &str, start: usize, mode: JsxTagMode, stack: &mut Vec<StackFrame>) -> Option<usize> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut p = start + 1;
    if p < len && bytes[p] == b'>' {
        // Fragment `<>`
        match mode {
            JsxTagMode::CodeEntry => {
                if !push_frame(stack, StackFrame::JsxText { tag_depth: 1 }) {
                    return None;
                }
            }
            JsxTagMode::JsxChild => {
                let Some(StackFrame::JsxText { tag_depth }) = stack.last_mut() else {
                    return None;
                };
                *tag_depth += 1;
            }
        }
        return Some(p + 1);
    }
    if p >= len || !is_ident_start_byte(bytes[p]) {
        return None;
    }
    while p < len {
        let c = bytes[p];
        if is_ident_part_byte(c) || c == b'.' || c == b'-' || c == b':' {
            p = next_char_end(source, p);
        } else {
            break;
        }
    }
    if !push_frame(stack, StackFrame::JsxTag { mode, angle_depth: 0, saw_generic_marker: false }) {
        return None;
    }
    Some(p)
}

fn is_at_top_level(stack: &[StackFrame]) -> bool {
    matches!(stack, [StackFrame::Code { braces: 0, parens: 0, brackets: 0, .. }])
}

fn set_parent_code_prev(stack: &mut [StackFrame], prev: PrevKind) {
    if let Some(StackFrame::Code { prev: p, .. }) = stack.last_mut() {
        *p = prev;
    }
}

fn tokenize_top_level(source: &str, metrics: Option<&mut usize>) -> Option<Vec<Token>> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut tokens: Vec<Token> = Vec::new();
    let mut stack: Vec<StackFrame> =
        vec![StackFrame::Code { braces: 0, parens: 0, brackets: 0, stop_on_brace: false, prev: PrevKind::Start }];
    let mut i = 0usize;
    let mut steps_local = 0usize;

    while i < len {
        steps_local += 1;
        let top_kind = stack.last()?;

        match top_kind {
            StackFrame::Template => {
                let c = bytes[i];
                if c == b'\\' {
                    i = next_char_end(source, i + 1);
                    continue;
                }
                if c == b'`' {
                    stack.pop();
                    i += 1;
                    set_parent_code_prev(&mut stack, PrevKind::Literal);
                    continue;
                }
                if c == b'$' && i + 1 < len && bytes[i + 1] == b'{' {
                    if !push_frame(
                        &mut stack,
                        StackFrame::Code {
                            braces: 0,
                            parens: 0,
                            brackets: 0,
                            stop_on_brace: true,
                            prev: PrevKind::Start,
                        },
                    ) {
                        return None;
                    }
                    i += 2;
                    continue;
                }
                i = next_char_end(source, i);
                continue;
            }
            StackFrame::JsxTag { .. } => {
                let c = bytes[i];
                if is_ws_byte(c) {
                    i += 1;
                    continue;
                }
                let (mode, angle_depth, saw_generic) = match stack.last() {
                    Some(StackFrame::JsxTag { mode, angle_depth, saw_generic_marker }) => {
                        (*mode, *angle_depth, *saw_generic_marker)
                    }
                    _ => return None,
                };
                if c == b'/' && i + 1 < len && bytes[i + 1] == b'>' && angle_depth == 0 {
                    stack.pop();
                    i += 2;
                    if mode == JsxTagMode::CodeEntry {
                        set_parent_code_prev(&mut stack, PrevKind::Literal);
                    }
                    continue;
                }
                if c == b'>' {
                    if angle_depth > 0 {
                        if let Some(StackFrame::JsxTag { angle_depth: ad, .. }) = stack.last_mut() {
                            *ad -= 1;
                        }
                        i += 1;
                        continue;
                    }
                    stack.pop();
                    i += 1;
                    if mode == JsxTagMode::CodeEntry {
                        if saw_generic {
                            set_parent_code_prev(&mut stack, PrevKind::Op);
                        } else if !push_frame(&mut stack, StackFrame::JsxText { tag_depth: 1 }) {
                            return None;
                        }
                    } else if let Some(StackFrame::JsxText { tag_depth }) = stack.last_mut() {
                        *tag_depth += 1;
                    }
                    continue;
                }
                if c == b'<' {
                    if let Some(StackFrame::JsxTag { angle_depth: ad, .. }) = stack.last_mut() {
                        *ad += 1;
                    }
                    i += 1;
                    continue;
                }
                if c == b',' && angle_depth == 0 {
                    if let Some(StackFrame::JsxTag { saw_generic_marker, .. }) = stack.last_mut() {
                        *saw_generic_marker = true;
                    }
                    i += 1;
                    continue;
                }
                if c == b'"' || c == b'\'' {
                    let mut q = i + 1;
                    while q < len && bytes[q] != c {
                        q = next_char_end(source, q);
                    }
                    if q >= len {
                        return None;
                    }
                    i = q + 1;
                    continue;
                }
                if c == b'{' {
                    if !push_frame(
                        &mut stack,
                        StackFrame::Code {
                            braces: 0,
                            parens: 0,
                            brackets: 0,
                            stop_on_brace: true,
                            prev: PrevKind::Start,
                        },
                    ) {
                        return None;
                    }
                    i += 1;
                    continue;
                }
                if c == b'/' && i + 1 < len {
                    let n = bytes[i + 1];
                    if n == b'/' {
                        i += 2;
                        while i < len && bytes[i] != b'\n' {
                            i += 1;
                        }
                        continue;
                    }
                    if n == b'*' {
                        let close = source[i + 2..].find("*/")?;
                        i = i + 2 + close + 2;
                        continue;
                    }
                }
                if is_ident_start_byte(c) {
                    let word_start = i;
                    i = next_char_end(source, i);
                    while i < len && (is_ident_part_byte(bytes[i]) || bytes[i] == b'-') {
                        i = next_char_end(source, i);
                    }
                    let word = &source[word_start..i];
                    if word == "extends" && angle_depth == 0 {
                        let mut look = i;
                        while look < len && is_ws_byte(bytes[look]) {
                            look += 1;
                        }
                        if look < len
                            && bytes[look] != b'='
                            && let Some(StackFrame::JsxTag { saw_generic_marker, .. }) = stack.last_mut()
                        {
                            *saw_generic_marker = true;
                        }
                    }
                    continue;
                }
                i = next_char_end(source, i);
                continue;
            }
            StackFrame::JsxText { .. } => {
                let c = bytes[i];
                if c == b'{' {
                    if !push_frame(
                        &mut stack,
                        StackFrame::Code {
                            braces: 0,
                            parens: 0,
                            brackets: 0,
                            stop_on_brace: true,
                            prev: PrevKind::Start,
                        },
                    ) {
                        return None;
                    }
                    i += 1;
                    continue;
                }
                if c == b'<' {
                    if i + 1 < len && bytes[i + 1] == b'/' {
                        let close = source[i + 2..].find('>')?;
                        i = i + 2 + close + 1;
                        let done = if let Some(StackFrame::JsxText { tag_depth }) = stack.last_mut() {
                            *tag_depth = tag_depth.saturating_sub(1);
                            *tag_depth == 0
                        } else {
                            false
                        };
                        if done {
                            stack.pop();
                            set_parent_code_prev(&mut stack, PrevKind::Literal);
                        }
                        continue;
                    }
                    if i + 1 < len && (bytes[i + 1] == b'>' || is_ident_start_byte(bytes[i + 1])) {
                        i = enter_jsx_tag(source, i, JsxTagMode::JsxChild, &mut stack)?;
                        continue;
                    }
                }
                i = next_char_end(source, i);
                continue;
            }
            StackFrame::Code { .. } => {
                let c = bytes[i];
                let prev = match stack.last() {
                    Some(StackFrame::Code { prev, .. }) => *prev,
                    _ => return None,
                };

                if is_ws_byte(c) {
                    if (c == b'\n' || c == b'\r')
                        && is_at_top_level(&stack)
                        && tokens.last().is_some_and(|t| t.kind != TokenKind::Newline)
                    {
                        tokens.push(Token { kind: TokenKind::Newline, value: "\n".to_owned(), start: i, end: i + 1 });
                    }
                    i += 1;
                    continue;
                }

                // Comments, regex, or `/`
                if c == b'/' {
                    if i + 1 < len && bytes[i + 1] == b'/' {
                        i += 2;
                        while i < len && bytes[i] != b'\n' {
                            i += 1;
                        }
                        continue;
                    }
                    if i + 1 < len && bytes[i + 1] == b'*' {
                        let close = source[i + 2..].find("*/")?;
                        i = i + 2 + close + 2;
                        continue;
                    }
                    if matches!(prev, PrevKind::Start | PrevKind::Op | PrevKind::PunctOpen | PrevKind::KeywordExpr) {
                        let after = skip_regex(source, i)?;
                        i = after;
                        set_parent_code_prev(&mut stack, PrevKind::Literal);
                        continue;
                    }
                    if is_at_top_level(&stack) {
                        tokens.push(Token { kind: TokenKind::Punct, value: "/".to_owned(), start: i, end: i + 1 });
                    }
                    set_parent_code_prev(&mut stack, PrevKind::Op);
                    i += 1;
                    continue;
                }

                // Strings
                if c == b'"' || c == b'\'' {
                    let after = skip_string(source, i, c)?;
                    if is_at_top_level(&stack) {
                        tokens.push(Token {
                            kind: TokenKind::String,
                            value: source[i..after].to_owned(),
                            start: i,
                            end: after,
                        });
                    }
                    set_parent_code_prev(&mut stack, PrevKind::Literal);
                    i = after;
                    continue;
                }

                // Template literal
                if c == b'`' {
                    if !push_frame(&mut stack, StackFrame::Template) {
                        return None;
                    }
                    i += 1;
                    continue;
                }

                // JSX opening tag or TS generic in expression position
                if c == b'<'
                    && matches!(prev, PrevKind::Start | PrevKind::Op | PrevKind::PunctOpen | PrevKind::KeywordExpr)
                    && i + 1 < len
                    && (bytes[i + 1] == b'>' || is_ident_start_byte(bytes[i + 1]))
                {
                    i = enter_jsx_tag(source, i, JsxTagMode::CodeEntry, &mut stack)?;
                    continue;
                }

                // Braces
                if c == b'{' {
                    if is_at_top_level(&stack) {
                        tokens.push(Token { kind: TokenKind::Punct, value: "{".to_owned(), start: i, end: i + 1 });
                    }
                    if let Some(StackFrame::Code { braces, prev: p, .. }) = stack.last_mut() {
                        *braces += 1;
                        *p = PrevKind::PunctOpen;
                    }
                    i += 1;
                    continue;
                }
                if c == b'}' {
                    let (braces_zero, stop_on_brace) = match stack.last() {
                        Some(StackFrame::Code { braces, stop_on_brace, .. }) => (*braces == 0, *stop_on_brace),
                        _ => return None,
                    };
                    if braces_zero {
                        if stop_on_brace {
                            stack.pop();
                            i += 1;
                            continue;
                        }
                        return None;
                    }
                    if let Some(StackFrame::Code { braces, prev: p, .. }) = stack.last_mut() {
                        *braces -= 1;
                        *p = PrevKind::PunctClose;
                    }
                    if is_at_top_level(&stack) {
                        tokens.push(Token { kind: TokenKind::Punct, value: "}".to_owned(), start: i, end: i + 1 });
                    }
                    i += 1;
                    continue;
                }

                // Parens
                if c == b'(' {
                    if is_at_top_level(&stack) {
                        tokens.push(Token { kind: TokenKind::Punct, value: "(".to_owned(), start: i, end: i + 1 });
                    }
                    if let Some(StackFrame::Code { parens, prev: p, .. }) = stack.last_mut() {
                        *parens += 1;
                        *p = PrevKind::PunctOpen;
                    }
                    i += 1;
                    continue;
                }
                if c == b')' {
                    let zero = matches!(stack.last(), Some(StackFrame::Code { parens: 0, .. }));
                    if zero {
                        return None;
                    }
                    if let Some(StackFrame::Code { parens, prev: p, .. }) = stack.last_mut() {
                        *parens -= 1;
                        *p = PrevKind::PunctClose;
                    }
                    if is_at_top_level(&stack) {
                        tokens.push(Token { kind: TokenKind::Punct, value: ")".to_owned(), start: i, end: i + 1 });
                    }
                    i += 1;
                    continue;
                }

                // Brackets
                if c == b'[' {
                    if is_at_top_level(&stack) {
                        tokens.push(Token { kind: TokenKind::Punct, value: "[".to_owned(), start: i, end: i + 1 });
                    }
                    if let Some(StackFrame::Code { brackets, prev: p, .. }) = stack.last_mut() {
                        *brackets += 1;
                        *p = PrevKind::PunctOpen;
                    }
                    i += 1;
                    continue;
                }
                if c == b']' {
                    let zero = matches!(stack.last(), Some(StackFrame::Code { brackets: 0, .. }));
                    if zero {
                        return None;
                    }
                    if let Some(StackFrame::Code { brackets, prev: p, .. }) = stack.last_mut() {
                        *brackets -= 1;
                        *p = PrevKind::PunctClose;
                    }
                    if is_at_top_level(&stack) {
                        tokens.push(Token { kind: TokenKind::Punct, value: "]".to_owned(), start: i, end: i + 1 });
                    }
                    i += 1;
                    continue;
                }

                // Identifiers & keywords
                if is_ident_start_byte(c) {
                    let start_pos = i;
                    i = next_char_end(source, i);
                    while i < len && is_ident_part_byte(bytes[i]) {
                        i = next_char_end(source, i);
                    }
                    let word = &source[start_pos..i];
                    if is_at_top_level(&stack) {
                        tokens.push(Token { kind: TokenKind::Ident, value: word.to_owned(), start: start_pos, end: i });
                    }
                    let next_prev = if is_expr_prefix_keyword(word) { PrevKind::KeywordExpr } else { PrevKind::Ident };
                    set_parent_code_prev(&mut stack, next_prev);
                    continue;
                }

                // Numbers
                if c.is_ascii_digit() {
                    let start_pos = i;
                    i += 1;
                    while i < len {
                        let ch = bytes[i];
                        if is_ident_part_byte(ch) || ch == b'.' {
                            i = next_char_end(source, i);
                        } else {
                            break;
                        }
                    }
                    if is_at_top_level(&stack) {
                        tokens.push(Token {
                            kind: TokenKind::Number,
                            value: source[start_pos..i].to_owned(),
                            start: start_pos,
                            end: i,
                        });
                    }
                    set_parent_code_prev(&mut stack, PrevKind::Literal);
                    continue;
                }

                // Arrow `=>`
                if c == b'=' && i + 1 < len && bytes[i + 1] == b'>' {
                    if is_at_top_level(&stack) {
                        tokens.push(Token { kind: TokenKind::Punct, value: "=>".to_owned(), start: i, end: i + 2 });
                    }
                    set_parent_code_prev(&mut stack, PrevKind::Op);
                    i += 2;
                    continue;
                }

                // Other single punctuation
                let next_i = next_char_end(source, i);
                let ch_str = &source[i..next_i];
                if is_at_top_level(&stack) {
                    tokens.push(Token { kind: TokenKind::Punct, value: ch_str.to_owned(), start: i, end: next_i });
                }
                let next_prev = if matches!(
                    c,
                    b';' | b',' | b':' | b'=' | b'?' | b'!' | b'&' | b'|' | b'+' | b'-' | b'*' | b'%' | b'<' | b'>'
                ) {
                    PrevKind::Op
                } else {
                    PrevKind::PunctClose
                };
                set_parent_code_prev(&mut stack, next_prev);
                i = next_i;
            }
        }
    }

    if let Some(m) = metrics {
        *m += steps_local;
    }

    if !is_at_top_level(&stack) {
        return None;
    }
    Some(tokens)
}

fn decode_simple_string(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    let quote = bytes[0];
    if (quote != b'"' && quote != b'\'') || bytes[bytes.len() - 1] != quote {
        return None;
    }
    let inner = &raw[1..raw.len() - 1];
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        let esc = chars.next()?;
        match esc {
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            '\\' | '"' | '\'' => out.push(esc),
            other => out.push(other),
        }
    }
    Some(out)
}

fn parse_static_meta_object(object_source: &str) -> CanvasCardMeta {
    let mut meta = CanvasCardMeta::default();
    let bytes = object_source.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'{' || bytes[bytes.len() - 1] != b'}' {
        return meta;
    }
    let end = bytes.len() - 1;
    let mut i = 1usize;

    let skip_ws = |idx: &mut usize| {
        while *idx < end {
            let c = bytes[*idx];
            if is_ws_byte(c) {
                *idx += 1;
                continue;
            }
            if c == b'/' && *idx + 1 < end && bytes[*idx + 1] == b'/' {
                *idx += 2;
                while *idx < end && bytes[*idx] != b'\n' {
                    *idx += 1;
                }
                continue;
            }
            if c == b'/' && *idx + 1 < end && bytes[*idx + 1] == b'*' {
                if let Some(rel) = object_source[*idx + 2..end].find("*/") {
                    *idx = *idx + 2 + rel + 2;
                    continue;
                }
                *idx = end;
                return;
            }
            break;
        }
    };

    let skip_to_next_prop = |idx: &mut usize| {
        let mut depth = 0usize;
        while *idx < end {
            let c = bytes[*idx];
            if c == b'"' || c == b'\'' {
                *idx += 1;
                while *idx < end {
                    let qc = bytes[*idx];
                    if qc == b'\\' {
                        *idx = next_char_end(object_source, *idx + 1).min(end);
                    } else if qc == c {
                        *idx += 1;
                        break;
                    } else {
                        *idx = next_char_end(object_source, *idx).min(end);
                    }
                }
                continue;
            }
            if matches!(c, b'{' | b'(' | b'[') {
                depth += 1;
            } else if matches!(c, b'}' | b')' | b']') {
                depth = depth.saturating_sub(1);
            } else if c == b',' && depth == 0 {
                *idx += 1;
                return;
            }
            *idx = next_char_end(object_source, *idx).min(end);
        }
    };

    while i < end {
        skip_ws(&mut i);
        if i >= end {
            break;
        }
        let c = bytes[i];
        let key: Option<String> = if is_ident_start_byte(c) {
            let s = i;
            i = next_char_end(object_source, i).min(end);
            while i < end && is_ident_part_byte(bytes[i]) {
                i = next_char_end(object_source, i).min(end);
            }
            Some(object_source[s..i].to_owned())
        } else if c == b'"' || c == b'\'' {
            let s = i;
            i += 1;
            while i < end && bytes[i] != c {
                if bytes[i] == b'\\' {
                    i = next_char_end(object_source, i + 1).min(end);
                } else {
                    i = next_char_end(object_source, i).min(end);
                }
            }
            if i < end {
                i += 1;
                decode_simple_string(&object_source[s..i])
            } else {
                None
            }
        } else {
            None
        };

        let Some(key) = key else {
            skip_to_next_prop(&mut i);
            continue;
        };
        skip_ws(&mut i);
        if i >= end || bytes[i] != b':' {
            skip_to_next_prop(&mut i);
            continue;
        }
        i += 1;
        skip_ws(&mut i);
        if i >= end {
            break;
        }

        let val_start = i;
        let vc = bytes[i];
        if (key == "width" || key == "height") && vc.is_ascii_digit() {
            while i < end && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            let raw_num = &object_source[val_start..i];
            skip_ws(&mut i);
            if i >= end || bytes[i] == b',' {
                if let Ok(num) = raw_num.parse::<f64>()
                    && num.is_finite()
                    && num > 0.0
                {
                    let rounded = num.round() as i64;
                    if key == "width" {
                        meta.width =
                            Some(rounded.clamp(ComponentFrameLimits::MIN_WIDTH, ComponentFrameLimits::MAX_VIEWPORT));
                    } else {
                        meta.height =
                            Some(rounded.clamp(ComponentFrameLimits::MIN_HEIGHT, ComponentFrameLimits::MAX_VIEWPORT));
                    }
                }
                if i < end && bytes[i] == b',' {
                    i += 1;
                }
                continue;
            }
            skip_to_next_prop(&mut i);
            continue;
        }

        if key == "title" && (vc == b'"' || vc == b'\'') {
            i += 1;
            while i < end {
                let qc = bytes[i];
                if qc == b'\\' {
                    i = next_char_end(object_source, i + 1).min(end);
                } else if qc == vc {
                    i += 1;
                    break;
                } else {
                    i = next_char_end(object_source, i).min(end);
                }
            }
            let raw_str = &object_source[val_start..i];
            skip_ws(&mut i);
            if i >= end || bytes[i] == b',' {
                if let Some(decoded) = decode_simple_string(raw_str) {
                    let cleaned = page_text_str(&decoded, ComponentDiscoveryLimits::TITLE_CHARS);
                    if !cleaned.is_empty() {
                        meta.title = Some(cleaned);
                    }
                }
                if i < end && bytes[i] == b',' {
                    i += 1;
                }
                continue;
            }
            skip_to_next_prop(&mut i);
            continue;
        }

        skip_to_next_prop(&mut i);
    }

    meta
}

fn parse_export_list_slice(slice: &str) -> Option<Vec<String>> {
    if slice.len() < 2 {
        return None;
    }
    let inner = &slice[1..slice.len() - 1];
    let bytes = inner.as_bytes();
    let len = bytes.len();
    let mut exports = Vec::new();
    let mut i = 0usize;

    let read_word = |idx: &mut usize| -> Option<String> {
        while *idx < len {
            let c = bytes[*idx];
            if is_ws_byte(c) {
                *idx += 1;
                continue;
            }
            if c == b'/' && *idx + 1 < len && bytes[*idx + 1] == b'/' {
                *idx += 2;
                while *idx < len && bytes[*idx] != b'\n' {
                    *idx += 1;
                }
                continue;
            }
            if c == b'/' && *idx + 1 < len && bytes[*idx + 1] == b'*' {
                let close = inner[*idx + 2..].find("*/")?;
                *idx = *idx + 2 + close + 2;
                continue;
            }
            break;
        }
        if *idx >= len {
            return Some(String::new());
        }
        let c = bytes[*idx];
        if c == b',' {
            return Some(",".to_owned());
        }
        if is_ident_start_byte(c) {
            let s = *idx;
            *idx = next_char_end(inner, *idx);
            while *idx < len && is_ident_part_byte(bytes[*idx]) {
                *idx = next_char_end(inner, *idx);
            }
            return Some(inner[s..*idx].to_owned());
        }
        None
    };

    while i < len {
        let first = read_word(&mut i)?;
        if first.is_empty() {
            break;
        }
        if first == "," {
            i += 1;
            continue;
        }

        let mut local = first;
        let mut is_type_only = false;
        if local == "type" {
            let peek_pos = i;
            let second = read_word(&mut i)?;
            if !second.is_empty() && second != "," && second != "as" {
                is_type_only = true;
                local = second;
            } else {
                i = peek_pos;
            }
        }

        let mut exported = local;
        let mut consumed_comma = false;
        let after_local_pos = i;
        let maybe_as = read_word(&mut i)?;
        if maybe_as == "as" {
            let alias = read_word(&mut i)?;
            if alias.is_empty() || alias == "," {
                return None;
            }
            exported = alias;
        } else if maybe_as == "," {
            i += 1;
            consumed_comma = true;
        } else if !maybe_as.is_empty() {
            return None;
        } else {
            i = after_local_pos;
        }

        if !is_type_only && is_component_export_name(&exported) {
            exports.push(exported);
        }

        if !consumed_comma {
            let next = read_word(&mut i)?;
            if next == "," {
                i += 1;
            } else if next.is_empty() {
                break;
            } else {
                return None;
            }
        }
    }

    Some(exports)
}

fn scan_canvas_file_inner(source: &str, mut metrics: Option<&mut usize>) -> ScanCanvasFileResult {
    let Some(raw_tokens) = tokenize_top_level(source, metrics.as_deref_mut()) else {
        return ScanCanvasFileResult::Unreadable;
    };

    let next_meaningful = |from: usize| -> usize {
        let mut idx = from;
        while idx < raw_tokens.len() && raw_tokens[idx].kind == TokenKind::Newline {
            idx += 1;
        }
        idx
    };

    let mut names: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut meta: Option<CanvasCardMeta> = None;

    let mut record = |name: &str| {
        if !is_component_export_name(name) || seen.contains(name) {
            return;
        }
        if names.len() >= ComponentDiscoveryLimits::MAX_EXPORTS_PER_FILE {
            return;
        }
        seen.insert(name.to_owned());
        names.push(name.to_owned());
    };

    let mut idx = 0usize;
    while idx < raw_tokens.len() {
        if let Some(m) = metrics.as_deref_mut() {
            *m += 1;
        }
        let tok = &raw_tokens[idx];
        if tok.kind != TokenKind::Ident || tok.value != "export" {
            idx += 1;
            continue;
        }
        let next_idx = next_meaningful(idx + 1);
        if next_idx >= raw_tokens.len() {
            return ScanCanvasFileResult::Unreadable;
        }
        let next = &raw_tokens[next_idx];

        if next.kind == TokenKind::Punct && next.value == "*" {
            idx = next_idx + 1;
            continue;
        }
        if next.kind == TokenKind::Ident
            && matches!(
                next.value.as_str(),
                "default" | "async" | "class" | "type" | "interface" | "enum" | "declare" | "namespace" | "abstract"
            )
        {
            idx = next_idx + 1;
            continue;
        }

        // `export function Name(...) { ... }`
        if next.kind == TokenKind::Ident && next.value == "function" {
            let name_idx = next_meaningful(next_idx + 1);
            if name_idx >= raw_tokens.len() {
                return ScanCanvasFileResult::Unreadable;
            }
            let name_tok = &raw_tokens[name_idx];
            if name_tok.kind == TokenKind::Punct && name_tok.value == "*" {
                idx = name_idx + 1;
                continue;
            }
            if name_tok.kind != TokenKind::Ident {
                return ScanCanvasFileResult::Unreadable;
            }
            record(&name_tok.value);
            idx = name_idx + 1;
            continue;
        }

        // `export { A, B as C } [from "..."]`
        if next.kind == TokenKind::Punct && next.value == "{" {
            let close_idx = next_idx + 1;
            if close_idx >= raw_tokens.len()
                || raw_tokens[close_idx].kind != TokenKind::Punct
                || raw_tokens[close_idx].value != "}"
            {
                return ScanCanvasFileResult::Unreadable;
            }
            let slice = &source[next.start..raw_tokens[close_idx].end];
            let Some(parsed_names) = parse_export_list_slice(slice) else {
                return ScanCanvasFileResult::Unreadable;
            };
            for n in parsed_names {
                record(&n);
            }
            idx = close_idx + 1;
            continue;
        }

        // `export const | let | var Name = ...`
        if next.kind == TokenKind::Ident && matches!(next.value.as_str(), "const" | "let" | "var") {
            let name_idx = next_meaningful(next_idx + 1);
            if name_idx >= raw_tokens.len() {
                return ScanCanvasFileResult::Unreadable;
            }
            let name_tok = &raw_tokens[name_idx];
            if name_tok.kind != TokenKind::Ident {
                if name_tok.kind == TokenKind::Punct && (name_tok.value == "{" || name_tok.value == "[") {
                    idx = name_idx + 1;
                    continue;
                }
                return ScanCanvasFileResult::Unreadable;
            }
            if name_tok.value == "meta" {
                let mut scan = name_idx + 1;
                while scan < raw_tokens.len() {
                    if let Some(m) = metrics.as_deref_mut() {
                        *m += 1;
                    }
                    let st = &raw_tokens[scan];
                    if st.kind == TokenKind::Newline
                        || (st.kind == TokenKind::Punct && st.value == ";")
                        || (st.kind == TokenKind::Ident && st.value == "export")
                    {
                        break;
                    }
                    if st.kind == TokenKind::Punct && st.value == "=" {
                        if meta.is_none() {
                            let val_idx = next_meaningful(scan + 1);
                            if val_idx + 1 < raw_tokens.len()
                                && raw_tokens[val_idx].kind == TokenKind::Punct
                                && raw_tokens[val_idx].value == "{"
                                && raw_tokens[val_idx + 1].kind == TokenKind::Punct
                                && raw_tokens[val_idx + 1].value == "}"
                            {
                                meta = Some(parse_static_meta_object(
                                    &source[raw_tokens[val_idx].start..raw_tokens[val_idx + 1].end],
                                ));
                                scan = val_idx + 2;
                                break;
                            }
                        }
                        scan += 1;
                        break;
                    }
                    scan += 1;
                }
                idx = scan;
                continue;
            }
            if is_all_caps_constant(&name_tok.value) {
                let mut scan = name_idx + 1;
                let mut is_data = false;
                while scan < raw_tokens.len() {
                    if let Some(m) = metrics.as_deref_mut() {
                        *m += 1;
                    }
                    let st = &raw_tokens[scan];
                    if st.kind == TokenKind::Newline
                        || (st.kind == TokenKind::Punct && st.value == ";")
                        || (st.kind == TokenKind::Ident && st.value == "export")
                    {
                        break;
                    }
                    if st.kind == TokenKind::Punct && st.value == "=" {
                        let val_idx = next_meaningful(scan + 1);
                        is_data = is_plain_data_initializer(raw_tokens.get(val_idx));
                        scan += 1;
                        break;
                    }
                    scan += 1;
                }
                if !is_data {
                    record(&name_tok.value);
                }
                idx = scan;
                continue;
            }
            record(&name_tok.value);
            idx = name_idx + 1;
            continue;
        }

        idx = next_idx + 1;
    }

    let cards = names
        .into_iter()
        .map(|export_name| ScannedCanvasCard {
            export_name,
            width: meta.as_ref().and_then(|m| m.width),
            height: meta.as_ref().and_then(|m| m.height),
            title: None,
        })
        .collect();

    ScanCanvasFileResult::Ok { meta, cards }
}

/// Scans a `*.canvas.{tsx,jsx}` source file for uppercase-initial named exports
/// and optional static `export const meta = { width?, height?, title? }`.
pub fn scan_canvas_file(source: &str) -> ScanCanvasFileResult {
    scan_canvas_file_inner(source, None)
}

/// Deterministic step-counter wrapper for linear-time O(n) tests.
pub fn scan_canvas_file_with_stats(source: &str) -> ScanCanvasFileWithStats {
    let mut steps = 0usize;
    let result = scan_canvas_file_inner(source, Some(&mut steps));
    ScanCanvasFileWithStats { result, steps }
}

/// Derives a human-readable default title from a `*.canvas.{tsx,jsx}` filename.
pub fn default_canvas_file_title(relative_file: &str) -> String {
    let base = relative_file.rsplit('/').next().unwrap_or(relative_file);
    let stem = base.strip_suffix(".canvas.tsx").or_else(|| base.strip_suffix(".canvas.jsx")).unwrap_or(base);
    let cleaned = page_text_str(stem, ComponentDiscoveryLimits::TITLE_CHARS);
    if cleaned.is_empty() { "Components".to_owned() } else { cleaned }
}

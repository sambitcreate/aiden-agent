//! Full YAML 1.2 Core Schema parser (backed by `saphyr-parser`) and safe serializer for
//! `DESIGN.md` frontmatter and drafts.
//!
//! Preserves mapping insertion order via [`IndexMap`], resolves anchors and aliases with
//! cycle and expansion bounds, rejects duplicate mapping keys and invalid indentation/syntax
//! with line/column diagnostics, and distinguishes strings, numbers, booleans, nulls,
//! sequences, and mappings matching the JS `yaml` package used by `@google/design.md` 0.4.0.

use std::collections::HashMap;

use indexmap::IndexMap;
use saphyr_parser::{Event, Parser, ScalarStyle, Span, Tag};

const MAX_YAML_DEPTH: usize = 128;
const MAX_YAML_NODES: usize = 65_536;

/// A parsed YAML value.
#[derive(Debug, Clone, PartialEq)]
pub enum YamlValue {
    /// Null (`null`, `~`, or empty value).
    Null,
    /// Boolean (`true` / `false`).
    Bool(bool),
    /// Floating-point or integer number (stored as `f64`, matching JS `number`).
    Number(f64),
    /// String scalar.
    String(String),
    /// Sequence (`- ...` or `[...]`).
    Seq(Vec<YamlValue>),
    /// Ordered mapping.
    Map(IndexMap<String, YamlValue>),
}

impl YamlValue {
    /// View as a string slice if [`YamlValue::String`].
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    /// View as a mapping if [`YamlValue::Map`].
    pub fn as_map(&self) -> Option<&IndexMap<String, YamlValue>> {
        match self {
            Self::Map(m) => Some(m),
            _ => None,
        }
    }

    /// View as a sequence if [`YamlValue::Seq`].
    pub fn as_seq(&self) -> Option<&[YamlValue]> {
        match self {
            Self::Seq(s) => Some(s),
            _ => None,
        }
    }
}

/// YAML parse error with line/column diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct YamlError {
    /// Human-readable error message.
    pub message: String,
}

impl YamlError {
    fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }
}

enum Container {
    Seq { anchor: usize, items: Vec<YamlValue> },
    Map { anchor: usize, entries: IndexMap<String, YamlValue>, pending_key: Option<(String, Span)> },
}

fn count_nodes(value: &YamlValue, budget: &mut usize) -> Result<(), YamlError> {
    *budget = budget.saturating_add(1);
    if *budget > MAX_YAML_NODES {
        return Err(YamlError::new("YAML alias expansion exceeds maximum node limit."));
    }
    match value {
        YamlValue::Seq(items) => {
            for item in items {
                count_nodes(item, budget)?;
            }
        }
        YamlValue::Map(map) => {
            for val in map.values() {
                count_nodes(val, budget)?;
            }
        }
        YamlValue::Null | YamlValue::Bool(_) | YamlValue::Number(_) | YamlValue::String(_) => {}
    }
    Ok(())
}

fn key_to_string(value: YamlValue) -> String {
    match value {
        YamlValue::Null => "null".to_owned(),
        YamlValue::Bool(b) => b.to_string(),
        YamlValue::Number(n) => format_js_number(n),
        YamlValue::String(s) => s,
        YamlValue::Seq(items) => {
            let parts: Vec<String> = items.into_iter().map(key_to_string).collect();
            format!("[{}]", parts.join(", "))
        }
        YamlValue::Map(map) => {
            let parts: Vec<String> = map.into_iter().map(|(k, v)| format!("{k}: {}", key_to_string(v))).collect();
            format!("{{{}}}", parts.join(", "))
        }
    }
}

/// Format an `f64` matching JS `String(n)`.
pub(crate) fn format_js_number(n: f64) -> String {
    if n.is_nan() {
        return "NaN".to_owned();
    }
    if n.is_infinite() {
        return if n.is_sign_positive() { "Infinity".to_owned() } else { "-Infinity".to_owned() };
    }
    if n == 0.0 {
        return "0".to_owned();
    }
    if n.fract() == 0.0 && n.abs() < 1e21 {
        #[allow(clippy::cast_possible_truncation)]
        if n >= i64::MIN as f64 && n <= i64::MAX as f64 {
            return (n as i64).to_string();
        }
    }
    let s = format!("{n}");
    s
}

/// Parse a YAML 1.2 document into a [`YamlValue`].
pub fn parse_yaml(input: &str) -> Result<YamlValue, YamlError> {
    let parser = Parser::new_from_str(input);
    let mut stack: Vec<Container> = Vec::new();
    let mut anchors: HashMap<usize, YamlValue> = HashMap::new();
    let mut root: Option<YamlValue> = None;
    let mut doc_count = 0usize;
    let mut node_count = 0usize;

    let push_value = |val: YamlValue,
                      span: Span,
                      stack: &mut Vec<Container>,
                      root: &mut Option<YamlValue>|
     -> Result<(), YamlError> {
        match stack.last_mut() {
            None => {
                *root = Some(val);
                Ok(())
            }
            Some(Container::Seq { items, .. }) => {
                items.push(val);
                Ok(())
            }
            Some(Container::Map { entries, pending_key, .. }) => {
                if let Some((key, key_span)) = pending_key.take() {
                    if entries.contains_key(&key) {
                        return Err(YamlError::new(format!(
                            "Map keys must be unique at line {}, column {}",
                            key_span.start.line(),
                            key_span.start.col() + 1
                        )));
                    }
                    entries.insert(key, val);
                } else {
                    *pending_key = Some((key_to_string(val), span));
                }
                Ok(())
            }
        }
    };

    for item in parser {
        let (event, span) = item.map_err(|err| {
            let mark = err.marker();
            YamlError::new(format!("{} at line {}, column {}", err.info(), mark.line(), mark.col() + 1))
        })?;
        match event {
            Event::Nothing | Event::StreamStart | Event::StreamEnd | Event::DocumentEnd => {}
            Event::DocumentStart(_) => {
                doc_count += 1;
                if doc_count > 1 {
                    return Err(YamlError::new(format!(
                        "Source contains multiple documents at line {}, column {}",
                        span.start.line(),
                        span.start.col() + 1
                    )));
                }
            }
            Event::Scalar(text, style, anchor_id, tag) => {
                node_count += 1;
                if node_count > MAX_YAML_NODES {
                    return Err(YamlError::new("YAML document exceeds maximum node limit."));
                }
                let val = resolve_scalar(&text, style, tag.as_deref())?;
                if anchor_id != 0 {
                    anchors.insert(anchor_id, val.clone());
                }
                push_value(val, span, &mut stack, &mut root)?;
            }
            Event::Alias(anchor_id) => {
                let Some(resolved) = anchors.get(&anchor_id).cloned() else {
                    return Err(YamlError::new(format!(
                        "Unresolved or cyclic YAML alias at line {}, column {}",
                        span.start.line(),
                        span.start.col() + 1
                    )));
                };
                count_nodes(&resolved, &mut node_count)?;
                push_value(resolved, span, &mut stack, &mut root)?;
            }
            Event::SequenceStart(anchor_id, _tag) => {
                if stack.len() >= MAX_YAML_DEPTH {
                    return Err(YamlError::new("YAML nesting depth exceeded."));
                }
                node_count += 1;
                if node_count > MAX_YAML_NODES {
                    return Err(YamlError::new("YAML document exceeds maximum node limit."));
                }
                stack.push(Container::Seq { anchor: anchor_id, items: Vec::new() });
            }
            Event::SequenceEnd => {
                let Some(Container::Seq { anchor, items }) = stack.pop() else {
                    return Err(YamlError::new("Mismatched YAML sequence end."));
                };
                let val = YamlValue::Seq(items);
                if anchor != 0 {
                    anchors.insert(anchor, val.clone());
                }
                push_value(val, span, &mut stack, &mut root)?;
            }
            Event::MappingStart(anchor_id, _tag) => {
                if stack.len() >= MAX_YAML_DEPTH {
                    return Err(YamlError::new("YAML nesting depth exceeded."));
                }
                node_count += 1;
                if node_count > MAX_YAML_NODES {
                    return Err(YamlError::new("YAML document exceeds maximum node limit."));
                }
                stack.push(Container::Map { anchor: anchor_id, entries: IndexMap::new(), pending_key: None });
            }
            Event::MappingEnd => {
                let Some(Container::Map { anchor, mut entries, pending_key }) = stack.pop() else {
                    return Err(YamlError::new("Mismatched YAML mapping end."));
                };
                if let Some((key, key_span)) = pending_key {
                    if entries.contains_key(&key) {
                        return Err(YamlError::new(format!(
                            "Map keys must be unique at line {}, column {}",
                            key_span.start.line(),
                            key_span.start.col() + 1
                        )));
                    }
                    entries.insert(key, YamlValue::Null);
                }
                let val = YamlValue::Map(entries);
                if anchor != 0 {
                    anchors.insert(anchor, val.clone());
                }
                push_value(val, span, &mut stack, &mut root)?;
            }
        }
    }

    Ok(root.unwrap_or(YamlValue::Null))
}

fn resolve_scalar(text: &str, style: ScalarStyle, tag: Option<&Tag>) -> Result<YamlValue, YamlError> {
    if let Some(t) = tag
        && t.is_yaml_core_schema()
    {
        return match t.suffix.as_str() {
            "str" => Ok(YamlValue::String(text.to_owned())),
            "null" => Ok(YamlValue::Null),
            "bool" => match text {
                "true" | "True" | "TRUE" => Ok(YamlValue::Bool(true)),
                "false" | "False" | "FALSE" => Ok(YamlValue::Bool(false)),
                _ => Err(YamlError::new(format!("Invalid !!bool scalar '{text}'"))),
            },
            "int" => parse_yaml12_int(text)
                .map(YamlValue::Number)
                .ok_or_else(|| YamlError::new(format!("Invalid !!int scalar '{text}'"))),
            "float" => parse_yaml12_float(text)
                .map(YamlValue::Number)
                .ok_or_else(|| YamlError::new(format!("Invalid !!float scalar '{text}'"))),
            _ => Ok(resolve_plain_or_quoted(text, style)),
        };
    }
    Ok(resolve_plain_or_quoted(text, style))
}

fn resolve_plain_or_quoted(text: &str, style: ScalarStyle) -> YamlValue {
    if style != ScalarStyle::Plain {
        return YamlValue::String(text.to_owned());
    }
    if matches!(text, "" | "~" | "null" | "Null" | "NULL") {
        return YamlValue::Null;
    }
    if matches!(text, "true" | "True" | "TRUE") {
        return YamlValue::Bool(true);
    }
    if matches!(text, "false" | "False" | "FALSE") {
        return YamlValue::Bool(false);
    }
    if let Some(n) = parse_yaml12_int(text) {
        return YamlValue::Number(n);
    }
    if let Some(n) = parse_yaml12_float(text) {
        return YamlValue::Number(n);
    }
    YamlValue::String(text.to_owned())
}

/// YAML 1.2 Core Schema integer: `[-+]?[0-9]+ | 0o[0-7]+ | 0x[0-9a-fA-F]+`.
fn parse_yaml12_int(s: &str) -> Option<f64> {
    if let Some(rest) = s.strip_prefix("0o") {
        if rest.is_empty() || !rest.bytes().all(|b| matches!(b, b'0'..=b'7')) {
            return None;
        }
        return i128::from_str_radix(rest, 8).ok().map(|v| v as f64);
    }
    if let Some(rest) = s.strip_prefix("0x") {
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        return i128::from_str_radix(rest, 16).ok().map(|v| v as f64);
    }
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<f64>().ok().filter(|n| n.is_finite())
}

/// YAML 1.2 Core Schema float: `[-+]?(\.[0-9]+|[0-9]+(\.[0-9]*)?)([eE][-+]?[0-9]+)?`,
/// plus `[-+]?\.(inf|Inf|INF)` and `\.(nan|NaN|NAN)`.
fn parse_yaml12_float(s: &str) -> Option<f64> {
    if matches!(s, ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF") {
        return Some(f64::INFINITY);
    }
    if matches!(s, "-.inf" | "-.Inf" | "-.INF") {
        return Some(f64::NEG_INFINITY);
    }
    if matches!(s, ".nan" | ".NaN" | ".NAN") {
        return Some(f64::NAN);
    }
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut i = 0;
    if matches!(bytes[0], b'+' | b'-') {
        i += 1;
    }
    let start_mantissa = i;
    let mut has_dot = false;
    let mut has_digits_before = false;
    let mut has_digits_after = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        has_digits_before = true;
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        has_dot = true;
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            has_digits_after = true;
            i += 1;
        }
    }
    if !has_digits_before && !has_digits_after {
        return None;
    }
    let mut has_exp = false;
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        has_exp = true;
        i += 1;
        if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
            i += 1;
        }
        let exp_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            return None;
        }
    }
    if i != bytes.len() || start_mantissa == i || (!has_dot && !has_exp) {
        return None;
    }
    s.parse::<f64>().ok()
}

fn is_yaml12_core_scalar(s: &str) -> bool {
    matches!(s, "" | "~" | "null" | "Null" | "NULL" | "true" | "True" | "TRUE" | "false" | "False" | "FALSE")
        || parse_yaml12_int(s).is_some()
        || parse_yaml12_float(s).is_some()
}

// ---------------------------------------------------------------------------
// Safe YAML serializer (matches `yaml` stringify({ blockQuote: false, lineWidth: 0 }))
// ---------------------------------------------------------------------------

/// Serialize a [`YamlValue`] to YAML with safe escaping (`blockQuote: false, lineWidth: 0`).
pub fn stringify_yaml(value: &YamlValue) -> String {
    let mut out = String::new();
    write_yaml(&mut out, value, 0);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn needs_quoting(s: &str) -> bool {
    if s.is_empty() {
        return true;
    }
    if s.starts_with(' ') || s.ends_with(' ') || s.starts_with('\t') || s.ends_with('\t') {
        return true;
    }
    if is_yaml12_core_scalar(s) {
        return true;
    }
    if matches!(
        s.bytes().next(),
        Some(
            b'#' | b'&'
                | b'*'
                | b'!'
                | b'|'
                | b'>'
                | b'\''
                | b'"'
                | b'%'
                | b'@'
                | b'`'
                | b'['
                | b']'
                | b'{'
                | b'}'
                | b','
                | b'?'
                | b':'
                | b'-'
        )
    ) {
        return true;
    }
    for ch in s.chars() {
        if ch == '\n'
            || ch == '\r'
            || ch == '\t'
            || ch.is_control()
            || ch == '"'
            || ch == '\\'
            || ch == '{'
            || ch == '}'
            || ch == '['
            || ch == ']'
        {
            return true;
        }
    }
    s.contains(": ") || s.contains(" #") || s.ends_with(':')
}

fn format_scalar_string(s: &str) -> String {
    if !needs_quoting(s) {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn format_key(key: &str) -> String {
    format_scalar_string(key)
}

fn write_indent(out: &mut String, indent: usize) {
    for _ in 0..indent {
        out.push(' ');
    }
}

fn write_yaml(out: &mut String, value: &YamlValue, indent: usize) {
    match value {
        YamlValue::Null => out.push_str("null"),
        YamlValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        YamlValue::Number(n) => {
            if n.is_nan() {
                out.push_str(".nan");
            } else if n.is_infinite() {
                out.push_str(if n.is_sign_positive() { ".inf" } else { "-.inf" });
            } else {
                out.push_str(&format_js_number(*n));
            }
        }
        YamlValue::String(s) => out.push_str(&format_scalar_string(s)),
        YamlValue::Seq(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push('\n');
                    write_indent(out, indent);
                }
                out.push_str("- ");
                match item {
                    YamlValue::Map(m) if !m.is_empty() => write_map(out, m, indent + 2, true),
                    YamlValue::Seq(s) if !s.is_empty() => {
                        out.push('\n');
                        write_indent(out, indent + 2);
                        write_yaml(out, item, indent + 2);
                    }
                    _ => write_yaml(out, item, indent + 2),
                }
            }
        }
        YamlValue::Map(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            write_map(out, map, indent, false);
        }
    }
}

fn write_map(out: &mut String, map: &IndexMap<String, YamlValue>, indent: usize, first_inline: bool) {
    for (idx, (k, v)) in map.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
            write_indent(out, indent);
        } else if !first_inline && indent > 0 && out.ends_with('\n') {
            write_indent(out, indent);
        }
        let key_str = format_key(k);
        // YAML 1.2 limits implicit keys to 1024 characters; use explicit `? key\n:` for longer keys.
        let explicit_key = key_str.chars().count() > 1024 || key_str.contains('\n');
        if explicit_key {
            out.push_str("? ");
            out.push_str(&key_str);
            out.push('\n');
            write_indent(out, indent);
            out.push(':');
        } else {
            out.push_str(&key_str);
            out.push(':');
        }
        match v {
            YamlValue::Map(nested) if !nested.is_empty() => {
                out.push('\n');
                write_indent(out, indent + 2);
                write_map(out, nested, indent + 2, true);
            }
            YamlValue::Seq(items) if !items.is_empty() => {
                out.push('\n');
                write_indent(out, indent + 2);
                write_yaml(out, v, indent + 2);
            }
            _ => {
                out.push(' ');
                write_yaml(out, v, indent + 2);
            }
        }
    }
}

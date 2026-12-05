//! `utils/streaming-json.js`: incremental, tolerant parsing of streamed tool-call arguments.
//!
//! Same reading rules as pi's `StreamingJsonParser`: an unterminated string shows the text so
//! far (an unterminated escape is held back), an unterminated container shows what it holds, a
//! member whose value has not started is omitted, an unterminated literal shows once it is a
//! prefix of `true`/`false`/`null`, and an unterminated number shows when its digits form a
//! number. Malformed text is read leniently (missing commas and colons tolerated, invalid
//! escapes kept literally, stray values dropped, text after the root ignored).
//!
//! Difference: pi rations snapshot copies with a credit scheme so a huge open container can lag
//! a little behind the text; this port always returns a fresh snapshot. The change list
//! (`append` return value) is not ported: no Aiden consumer reads it.

use aiden_json::{JsString, Object, Value};

use crate::json_parse::parse_tool_call_arguments;

const MAX_PENDING_SCALAR_LENGTH: usize = 64;

#[derive(Debug, Clone, PartialEq)]
enum Slot {
    Root,
    Element(usize),
    Member(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Key,
    Colon,
    Value,
    Comma,
}

#[derive(Debug, Clone)]
struct Frame {
    container: Value,
    slot: Option<Slot>,
    key: Option<String>,
    phase: Phase,
}

#[derive(Debug, Clone)]
struct OpenString {
    is_key: bool,
    slot: Option<Slot>,
    units: Vec<u16>,
    escape: String,
}

/// Incremental, tolerant JSON parser.
#[derive(Debug, Clone, Default)]
pub struct StreamingJsonParser {
    root: Option<Value>,
    done: bool,
    stack: Vec<Frame>,
    string: Option<OpenString>,
    scalar: String,
    scalar_slot: Option<Slot>,
}

fn is_delimiter(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | ',' | ':' | '{' | '}' | '[' | ']' | '"')
}

fn is_number(token: &str) -> bool {
    let b = token.as_bytes();
    let mut i = 0;
    if b.get(i) == Some(&b'-') {
        i += 1;
    }
    match b.get(i) {
        Some(b'0') => i += 1,
        Some(b'1'..=b'9') => {
            while b.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
        }
        _ => return false,
    }
    if b.get(i) == Some(&b'.') {
        i += 1;
        let start = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let start = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    i == b.len()
}

fn number_value(token: &str) -> Value {
    Value::Number(token.parse::<f64>().unwrap_or(f64::NAN))
}

fn literal(token: &str, prefix: bool) -> Option<Value> {
    for (word, value) in [("true", Value::Bool(true)), ("false", Value::Bool(false)), ("null", Value::Null)] {
        if (prefix && word.starts_with(token)) || (!prefix && word == token) {
            return Some(value);
        }
    }
    None
}

fn scalar_value(token: &str) -> Option<Value> {
    literal(token, false).or_else(|| is_number(token).then(|| number_value(token)))
}

fn pending_scalar_value(token: &str) -> Option<Value> {
    if let Some(v) = literal(token, true) {
        return Some(v);
    }
    if is_number(token) {
        return Some(number_value(token));
    }
    // A mantissa followed by an exponent marker without digits: `1e`, `1.5E+`.
    let trimmed = token.trim_end_matches(['+', '-']);
    let mantissa = trimmed.strip_suffix(['e', 'E'])?;
    (trimmed.len() + 2 > token.len() && is_number(mantissa) && !mantissa.contains(['e', 'E']))
        .then(|| number_value(mantissa))
}

fn set_slot(container: &mut Value, slot: &Slot, value: Value) {
    match (container, slot) {
        (Value::Array(items), Slot::Element(index)) => {
            if *index == items.len() {
                items.push(value);
            } else if let Some(item) = items.get_mut(*index) {
                *item = value;
            }
        }
        (Value::Object(members), Slot::Member(key)) => {
            members.insert(key.clone(), value);
        }
        _ => {}
    }
}

impl StreamingJsonParser {
    /// Read the next piece of text. Costs time linear in `text.len()`.
    pub fn append(&mut self, text: &str) {
        let mut chars = text.chars().peekable();
        while let Some(&c) = chars.peek() {
            if self.done {
                return;
            }
            if self.string.is_some() {
                chars.next();
                self.string_char(c);
            } else if !self.scalar.is_empty() {
                if is_delimiter(c) {
                    self.end_scalar();
                } else {
                    chars.next();
                    self.scalar.push(c);
                }
            } else {
                chars.next();
                self.structural(c);
            }
        }
    }

    /// The value of the text read so far; `None` before a value starts.
    pub fn snapshot(&self) -> Option<Value> {
        let pending = self.pending_scalar();
        if self.stack.is_empty() {
            return match pending {
                Some((Slot::Root, value)) => Some(value),
                _ => self.root.clone(),
            };
        }
        let mut child: Option<(Value, Option<Slot>)> = None;
        let last = self.stack.len() - 1;
        for (depth, frame) in self.stack.iter().enumerate().rev() {
            let mut copy = frame.container.clone();
            if depth == last
                && let Some((slot, value)) = &pending
            {
                set_slot(&mut copy, slot, value.clone());
            }
            if let Some((value, Some(slot))) = child.take() {
                set_slot(&mut copy, &slot, value);
            }
            child = Some((copy, frame.slot.clone()));
        }
        match child {
            Some((value, Some(Slot::Root))) => Some(value),
            _ => self.root.clone(),
        }
    }

    fn pending_scalar(&self) -> Option<(Slot, Value)> {
        let slot = self.scalar_slot.clone()?;
        if self.scalar.is_empty() || self.scalar.encode_utf16().count() > MAX_PENDING_SCALAR_LENGTH {
            return None;
        }
        pending_scalar_value(&self.scalar).map(|v| (slot, v))
    }

    fn string_char(&mut self, c: char) {
        let Some(open) = self.string.as_mut() else { return };
        if !open.escape.is_empty() {
            if open.escape == "\\" {
                let decoded = match c {
                    '"' => Some('"'),
                    '\\' => Some('\\'),
                    '/' => Some('/'),
                    'b' => Some('\u{8}'),
                    'f' => Some('\u{c}'),
                    'n' => Some('\n'),
                    'r' => Some('\r'),
                    't' => Some('\t'),
                    _ => None,
                };
                if let Some(d) = decoded {
                    open.escape.clear();
                    self.push_units(&[d as u16]);
                    return;
                }
                if c == 'u' {
                    open.escape.push('u');
                    return;
                }
                open.escape.clear();
                self.push_units(&[u16::from(b'\\')]);
            } else if c.is_ascii_hexdigit() {
                open.escape.push(c);
                if open.escape.len() < 6 {
                    return;
                }
                let unit = u16::from_str_radix(&open.escape[2..], 16).unwrap_or(0xfffd);
                open.escape.clear();
                self.push_units(&[unit]);
                return;
            } else {
                let literal: Vec<u16> = open.escape.encode_utf16().collect();
                open.escape.clear();
                self.push_units(&literal);
            }
        }
        match c {
            '"' => self.end_string(),
            '\\' => {
                if let Some(open) = self.string.as_mut() {
                    open.escape.push('\\');
                }
            }
            other => {
                let mut buf = [0u16; 2];
                let units = other.encode_utf16(&mut buf).to_vec();
                self.push_units(&units);
            }
        }
    }

    fn push_units(&mut self, units: &[u16]) {
        let Some(open) = self.string.as_mut() else { return };
        open.units.extend_from_slice(units);
        if open.is_key {
            return;
        }
        let value = Value::String(JsString::from_utf16(&open.units));
        let slot = open.slot.clone();
        self.place(slot.as_ref(), value);
    }

    fn end_string(&mut self) {
        let Some(open) = self.string.take() else { return };
        if open.is_key {
            if let Some(frame) = self.stack.last_mut() {
                frame.key = Some(String::from_utf16_lossy(&open.units));
                frame.phase = Phase::Colon;
            }
            return;
        }
        self.value_ended();
    }

    fn structural(&mut self, c: char) {
        match c {
            ' ' | '\t' | '\n' | '\r' => {}
            '"' => self.start_string(),
            '{' => self.open_container(Value::Object(Object::new())),
            '[' => self.open_container(Value::Array(Vec::new())),
            '}' | ']' => self.close_container(),
            ':' => {
                if let Some(frame) = self.stack.last_mut()
                    && frame.container.is_object()
                    && frame.phase == Phase::Colon
                {
                    frame.phase = Phase::Value;
                }
            }
            ',' => {
                if let Some(frame) = self.stack.last_mut() {
                    frame.phase = if frame.container.is_array() { Phase::Value } else { Phase::Key };
                }
            }
            other => {
                self.scalar = other.to_string();
                self.scalar_slot = self.value_slot();
            }
        }
    }

    fn value_slot(&self) -> Option<Slot> {
        let Some(frame) = self.stack.last() else {
            return self.root.is_none().then_some(Slot::Root);
        };
        match &frame.container {
            Value::Array(items) => Some(Slot::Element(items.len())),
            _ => match (&frame.key, frame.phase) {
                (Some(key), Phase::Value | Phase::Colon) => Some(Slot::Member(key.clone())),
                _ => None,
            },
        }
    }

    fn start_string(&mut self) {
        if let Some(frame) = self.stack.last()
            && frame.container.is_object()
            && matches!(frame.phase, Phase::Key | Phase::Comma)
        {
            self.string = Some(OpenString { is_key: true, slot: None, units: Vec::new(), escape: String::new() });
            return;
        }
        let slot = self.value_slot();
        self.place(slot.as_ref(), Value::String(JsString::from("")));
        self.string = Some(OpenString { is_key: false, slot, units: Vec::new(), escape: String::new() });
    }

    fn end_scalar(&mut self) {
        let token = std::mem::take(&mut self.scalar);
        let slot = self.scalar_slot.take();
        if let Some(value) = scalar_value(&token) {
            self.place(slot.as_ref(), value);
        }
        self.value_ended();
    }

    fn open_container(&mut self, container: Value) {
        let slot = self.value_slot();
        // Reserve the member's position now, as pi's by-reference placement does.
        self.place(slot.as_ref(), container.clone());
        let phase = if container.is_array() { Phase::Value } else { Phase::Key };
        self.stack.push(Frame { container, slot, key: None, phase });
    }

    fn close_container(&mut self) {
        let Some(frame) = self.stack.pop() else { return };
        if let Some(slot) = &frame.slot {
            self.place(Some(slot), frame.container);
        }
        self.value_ended();
    }

    fn value_ended(&mut self) {
        match self.stack.last_mut() {
            Some(frame) => frame.phase = Phase::Comma,
            None => {
                if self.root.is_some() {
                    self.done = true;
                }
            }
        }
    }

    fn place(&mut self, slot: Option<&Slot>, value: Value) {
        let Some(slot) = slot else { return };
        match slot {
            Slot::Root => self.root = Some(value),
            other => {
                if let Some(frame) = self.stack.last_mut() {
                    set_slot(&mut frame.container, other, value);
                }
            }
        }
    }
}

/// `ToolCallArgumentsStream`: raw argument text plus a [`StreamingJsonParser`] for partials.
#[derive(Debug, Clone, Default)]
pub struct ToolCallArgumentsStream {
    text: String,
    parser: StreamingJsonParser,
}

impl ToolCallArgumentsStream {
    /// The raw argument text so far.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Append a piece; returns the partial arguments.
    pub fn append(&mut self, delta: &str) -> Object {
        self.text.push_str(delta);
        self.parser.append(delta);
        self.partial()
    }

    /// Take the provider's complete text: `(delta when it continues the text, partial arguments)`.
    pub fn replace(&mut self, text: &str) -> (Option<String>, Object) {
        if let Some(delta) = text.strip_prefix(self.text.as_str()) {
            let delta = delta.to_owned();
            let args = if delta.is_empty() { self.partial() } else { self.append(&delta) };
            return (Some(delta), args);
        }
        self.text.clear();
        self.parser = StreamingJsonParser::default();
        (None, self.append(text))
    }

    /// The final arguments and, for malformed text, `argumentsError`.
    pub fn finish(&self) -> (Object, Option<String>) {
        parse_tool_call_arguments(&self.text)
    }

    fn partial(&self) -> Object {
        match self.parser.snapshot() {
            Some(Value::Object(object)) => object,
            _ => Object::new(),
        }
    }
}

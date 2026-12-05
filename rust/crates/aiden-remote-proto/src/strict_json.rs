//! The strict JSON reader.
//!
//! [`scan_strict_json`] ports `scanStrictJson` (`main/shared/strict-json.ts`): `JSON.parse` keeps
//! the last of duplicate keys and nests as deep as the stack allows, so untrusted input is
//! scanned first. Duplicate keys are compared after decoding, so `"a"` and `"a"` (or `"😀"`
//! and `"😀"`) collide. [`parse_remote_json`] ports `parseAidenRemoteJson` (scan, parse,
//! then [`assert_json_value`]), and [`assert_json_value`] ports `assertAidenRemoteJsonValue`
//! (depth, cumulative key count, lone surrogates, finite numbers, forbidden wire keys).

use std::collections::HashSet;

use aiden_json::Value;

use crate::error::{ProtoError, fail};
use crate::limits::{MAX_JSON_NESTING_DEPTH, MAX_JSON_OBJECT_KEYS};
use crate::tokens::is_forbidden_wire_key;

/// `StrictJsonScanOptions` without the callback: a failed scan is `Err(())` and the caller
/// words the error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StrictJsonScanOptions {
    /// Maximum nesting depth; the root value is depth 0.
    pub max_depth: usize,
    /// Maximum object keys across the whole document.
    pub max_object_keys: usize,
    /// Reject `\uD800`-style unpaired surrogate escapes in strings and keys.
    pub reject_lone_surrogates: bool,
    /// Reject numbers that overflow to infinity (`1e400`).
    pub reject_non_finite_numbers: bool,
}

/// The Remote reader's options (`parseAidenRemoteJson`).
pub const REMOTE_SCAN_OPTIONS: StrictJsonScanOptions = StrictJsonScanOptions {
    max_depth: MAX_JSON_NESTING_DEPTH,
    max_object_keys: MAX_JSON_OBJECT_KEYS,
    reject_lone_surrogates: true,
    reject_non_finite_numbers: true,
};

/// The scan rejected the document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidJson;

/// `isValidJsonString` over UTF-16 units: no unpaired surrogates.
pub fn is_valid_utf16(units: &[u16]) -> bool {
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        if (0xd800..=0xdbff).contains(&unit) {
            match units.get(index + 1) {
                Some(next) if (0xdc00..=0xdfff).contains(next) => index += 2,
                _ => return false,
            }
        } else if (0xdc00..=0xdfff).contains(&unit) {
            return false;
        } else {
            index += 1;
        }
    }
    true
}

/// `scanStrictJson`.
pub fn scan_strict_json(serialized: &str, options: StrictJsonScanOptions) -> Result<(), InvalidJson> {
    let mut scanner = Scanner { text: serialized, bytes: serialized.as_bytes(), offset: 0, object_keys: 0, options };
    scanner.read_value(0)?;
    scanner.skip_whitespace();
    if scanner.offset != scanner.bytes.len() {
        return Err(InvalidJson);
    }
    Ok(())
}

struct Scanner<'a> {
    text: &'a str,
    bytes: &'a [u8],
    offset: usize,
    object_keys: usize,
    options: StrictJsonScanOptions,
}

impl Scanner<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.offset).copied()
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.offset += 1;
        }
    }

    /// Read one string; return its decoded UTF-16 units when `decode`.
    fn read_string(&mut self, decode: bool) -> Result<Vec<u16>, InvalidJson> {
        if self.peek() != Some(b'"') {
            return Err(InvalidJson);
        }
        self.offset += 1;
        let should_decode = decode || self.options.reject_lone_surrogates;
        let mut segment_start = self.offset;
        let mut decoded: Vec<u16> = Vec::new();
        while let Some(byte) = self.peek() {
            match byte {
                b'"' => {
                    if should_decode {
                        decoded.extend(self.segment(segment_start).encode_utf16());
                    }
                    if self.options.reject_lone_surrogates && !is_valid_utf16(&decoded) {
                        return Err(InvalidJson);
                    }
                    self.offset += 1;
                    return Ok(if decode { decoded } else { Vec::new() });
                }
                b'\\' => {
                    if should_decode {
                        decoded.extend(self.segment(segment_start).encode_utf16());
                    }
                    self.offset += 1;
                    let escaped = self.peek().ok_or(InvalidJson)?;
                    if escaped == b'u' {
                        let hex = self.bytes.get(self.offset + 1..self.offset + 5).ok_or(InvalidJson)?;
                        if !hex.iter().all(u8::is_ascii_hexdigit) {
                            return Err(InvalidJson);
                        }
                        let hex = std::str::from_utf8(hex).map_err(|_| InvalidJson)?;
                        let unit = u16::from_str_radix(hex, 16).map_err(|_| InvalidJson)?;
                        if should_decode {
                            decoded.push(unit);
                        }
                        self.offset += 5;
                        segment_start = self.offset;
                        continue;
                    }
                    let replacement = match escaped {
                        b'"' => b'"',
                        b'\\' => b'\\',
                        b'/' => b'/',
                        b'b' => 0x08,
                        b'f' => 0x0c,
                        b'n' => b'\n',
                        b'r' => b'\r',
                        b't' => b'\t',
                        _ => return Err(InvalidJson),
                    };
                    if should_decode {
                        decoded.push(u16::from(replacement));
                    }
                    self.offset += 1;
                    segment_start = self.offset;
                }
                byte if byte < 0x20 => return Err(InvalidJson),
                _ => self.offset += 1,
            }
        }
        Err(InvalidJson)
    }

    fn segment(&self, start: usize) -> &str {
        self.text.get(start..self.offset).unwrap_or_default()
    }

    fn digits(&mut self) -> Result<(), InvalidJson> {
        if !self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            return Err(InvalidJson);
        }
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.offset += 1;
        }
        Ok(())
    }

    fn read_number(&mut self) -> Result<(), InvalidJson> {
        let start = self.offset;
        if self.peek() == Some(b'-') {
            self.offset += 1;
        }
        if self.peek() == Some(b'0') {
            self.offset += 1;
        } else if self.peek().is_some_and(|byte| (b'1'..=b'9').contains(&byte)) {
            self.digits()?;
        } else {
            return Err(InvalidJson);
        }
        if self.peek() == Some(b'.') {
            self.offset += 1;
            self.digits()?;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.offset += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.offset += 1;
            }
            self.digits()?;
        }
        if self.options.reject_non_finite_numbers {
            let number: f64 = self.segment(start).parse().map_err(|_| InvalidJson)?;
            if !number.is_finite() {
                return Err(InvalidJson);
            }
        }
        Ok(())
    }

    fn read_value(&mut self, depth: usize) -> Result<(), InvalidJson> {
        if depth > self.options.max_depth {
            return Err(InvalidJson);
        }
        self.skip_whitespace();
        match self.peek() {
            Some(b'{') => {
                self.offset += 1;
                self.skip_whitespace();
                if self.peek() == Some(b'}') {
                    self.offset += 1;
                    return Ok(());
                }
                let mut keys: HashSet<Vec<u16>> = HashSet::new();
                loop {
                    let key = self.read_string(true)?;
                    self.object_keys += 1;
                    if self.object_keys > self.options.max_object_keys || !keys.insert(key) {
                        return Err(InvalidJson);
                    }
                    self.skip_whitespace();
                    if self.peek() != Some(b':') {
                        return Err(InvalidJson);
                    }
                    self.offset += 1;
                    self.read_value(depth + 1)?;
                    self.skip_whitespace();
                    match self.peek() {
                        Some(b'}') => {
                            self.offset += 1;
                            return Ok(());
                        }
                        Some(b',') => {
                            self.offset += 1;
                            self.skip_whitespace();
                        }
                        _ => return Err(InvalidJson),
                    }
                }
            }
            Some(b'[') => {
                self.offset += 1;
                self.skip_whitespace();
                if self.peek() == Some(b']') {
                    self.offset += 1;
                    return Ok(());
                }
                loop {
                    self.read_value(depth + 1)?;
                    self.skip_whitespace();
                    match self.peek() {
                        Some(b']') => {
                            self.offset += 1;
                            return Ok(());
                        }
                        Some(b',') => {
                            self.offset += 1;
                            self.skip_whitespace();
                        }
                        _ => return Err(InvalidJson),
                    }
                }
            }
            Some(b'"') => self.read_string(false).map(drop),
            Some(byte) if byte == b'-' || byte.is_ascii_digit() => self.read_number(),
            _ => {
                for literal in ["true", "false", "null"] {
                    if self.bytes[self.offset..].starts_with(literal.as_bytes()) {
                        self.offset += literal.len();
                        return Ok(());
                    }
                }
                Err(InvalidJson)
            }
        }
    }
}

/// `parseAidenRemoteJson`: scan strictly, parse, then [`assert_json_value`].
pub fn parse_remote_json(serialized: &str, label: &str) -> Result<Value, ProtoError> {
    if scan_strict_json(serialized, REMOTE_SCAN_OPTIONS).is_err() {
        return fail(format!("Malformed Aiden {label}."));
    }
    let value = aiden_json::parse_with_max_depth(serialized, MAX_JSON_NESTING_DEPTH + 2)
        .map_err(|_| ProtoError::new(format!("Malformed Aiden Remote {label}.")))?;
    assert_json_value(&value, label)?;
    Ok(value)
}

/// [`parse_remote_json`] over raw bytes; bytes that are not UTF-8 are malformed.
pub fn parse_remote_json_bytes(bytes: &[u8], label: &str) -> Result<Value, ProtoError> {
    let text = std::str::from_utf8(bytes).map_err(|_| ProtoError::new(format!("Malformed Aiden {label}.")))?;
    parse_remote_json(text, label)
}

/// `assertAidenRemoteJsonValue` / `assertNoForbiddenWireKeys`: bounded depth and key count,
/// no lone surrogates, finite numbers and no forbidden wire key at any depth. (Cycles, sparse
/// arrays and exotic objects cannot exist in a [`Value`].)
pub fn assert_json_value(value: &Value, location: &str) -> Result<(), ProtoError> {
    let mut object_keys = 0usize;
    visit(value, 0, location, location, &mut object_keys)
}

fn invalid(location: &str, message: &str) -> ProtoError {
    ProtoError::new(format!("Invalid Aiden Remote JSON value at {location}: {message}"))
}

fn visit(value: &Value, depth: usize, root: &str, at: &str, object_keys: &mut usize) -> Result<(), ProtoError> {
    if depth > MAX_JSON_NESTING_DEPTH {
        return Err(invalid(root, &format!("maximum nesting depth is {MAX_JSON_NESTING_DEPTH}.")));
    }
    match value {
        Value::Null | Value::Bool(_) => Ok(()),
        Value::Number(number) if number.is_finite() => Ok(()),
        Value::Number(_) => Err(invalid(root, "numbers must be finite.")),
        Value::String(text) if text.has_lone_surrogates() => {
            Err(invalid(root, "strings must not contain unpaired UTF-16 surrogates."))
        }
        Value::String(_) => Ok(()),
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                visit(item, depth + 1, root, &format!("{at}[{index}]"), object_keys)?;
            }
            Ok(())
        }
        Value::Object(object) => {
            for key in object.keys() {
                if is_forbidden_wire_key(key) {
                    return fail(format!("Forbidden Aiden Remote wire key {key} at {at}."));
                }
                *object_keys += 1;
                if *object_keys > MAX_JSON_OBJECT_KEYS {
                    return Err(invalid(root, &format!("maximum object-key count is {MAX_JSON_OBJECT_KEYS}.")));
                }
            }
            for (key, child) in object.iter() {
                visit(child, depth + 1, root, &format!("{at}.{key}"), object_keys)?;
            }
            Ok(())
        }
    }
}

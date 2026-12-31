//! `JSON.parse`.

use std::fmt;

use crate::{JsString, Object, Value};

/// Default nesting limit. JavaScript has no fixed limit (it runs out of stack near 10,000 on
/// V8); no Aiden document nests anywhere near this, and a bound keeps hostile input from
/// overflowing the Rust stack.
pub const DEFAULT_MAX_DEPTH: usize = 1_000;

/// Why text is not JSON. Positions are byte offsets into the input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    /// What went wrong.
    pub message: String,
    /// Byte offset of the problem.
    pub position: usize,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} in JSON at position {}", self.message, self.position)
    }
}

impl std::error::Error for ParseError {}

/// Parse `text` exactly as `JSON.parse` would.
pub fn parse(text: &str) -> Result<Value, ParseError> {
    parse_with_max_depth(text, DEFAULT_MAX_DEPTH)
}

/// Parse file bytes the way Node's `readFile(path, "utf8")` + `JSON.parse` does: invalid UTF-8
/// becomes U+FFFD first.
pub fn parse_bytes(bytes: &[u8]) -> Result<Value, ParseError> {
    parse(&String::from_utf8_lossy(bytes))
}

/// [`parse`] with an explicit nesting limit.
pub fn parse_with_max_depth(text: &str, max_depth: usize) -> Result<Value, ParseError> {
    Parser { bytes: text.as_bytes(), text, pos: 0, max_depth, object_read: None }.document()
}

/// [`parse_bytes`] for a large document of which little is kept: `object_read` gets each object once it is
/// read, with its depth (1 is the outermost one), and may take entries out of it.
pub fn parse_bytes_keeping(bytes: &[u8], object_read: &mut dyn FnMut(usize, &mut Object)) -> Result<Value, ParseError> {
    let text = String::from_utf8_lossy(bytes);
    let max_depth = DEFAULT_MAX_DEPTH;
    Parser { bytes: text.as_bytes(), text: &text, pos: 0, max_depth, object_read: Some(object_read) }.document()
}

/// What [`parse_bytes_keeping`] tells its caller: an object's depth, and the object.
type ObjectRead<'a> = dyn FnMut(usize, &mut Object) + 'a;

struct Parser<'a> {
    bytes: &'a [u8],
    text: &'a str,
    pos: usize,
    max_depth: usize,
    object_read: Option<&'a mut ObjectRead<'a>>,
}

impl Parser<'_> {
    fn document(mut self) -> Result<Value, ParseError> {
        self.skip_ws();
        let value = self.value(0)?;
        self.skip_ws();
        if self.pos != self.bytes.len() {
            return Err(self.error("Unexpected non-whitespace character after JSON"));
        }
        Ok(value)
    }

    fn error(&self, message: &str) -> ParseError {
        let message = if self.pos >= self.bytes.len() { "Unexpected end of JSON input" } else { message };
        ParseError { message: message.to_owned(), position: self.pos }
    }

    fn skip_ws(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.bytes.get(self.pos) {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn expect_literal(&mut self, literal: &str, value: Value) -> Result<Value, ParseError> {
        if self.bytes[self.pos..].starts_with(literal.as_bytes()) {
            self.pos += literal.len();
            Ok(value)
        } else {
            Err(self.error("Unexpected token"))
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, ParseError> {
        match self.peek() {
            None => Err(self.error("Unexpected end of JSON input")),
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => self.string().map(Value::String),
            Some(b't') => self.expect_literal("true", Value::Bool(true)),
            Some(b'f') => self.expect_literal("false", Value::Bool(false)),
            Some(b'n') => self.expect_literal("null", Value::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) => Err(self.error("Unexpected token")),
        }
    }

    fn enter(&self, depth: usize) -> Result<usize, ParseError> {
        if depth >= self.max_depth {
            return Err(ParseError { message: "Maximum nesting depth exceeded".to_owned(), position: self.pos });
        }
        Ok(depth + 1)
    }

    fn object(&mut self, depth: usize) -> Result<Value, ParseError> {
        let depth = self.enter(depth)?;
        self.pos += 1;
        let mut object = Object::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Value::Object(object));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(self.error("Expected property name"));
            }
            let key = self.string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(self.error("Expected ':' after property name"));
            }
            self.pos += 1;
            self.skip_ws();
            let value = self.value(depth)?;
            object.insert(key.into_string(), value);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    if let Some(object_read) = &mut self.object_read {
                        object_read(depth, &mut object);
                    }
                    return Ok(Value::Object(object));
                }
                _ => return Err(self.error("Expected ',' or '}' after property value")),
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Value, ParseError> {
        let depth = self.enter(depth)?;
        self.pos += 1;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Value::Array(items));
        }
        loop {
            self.skip_ws();
            items.push(self.value(depth)?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Value::Array(items));
                }
                _ => return Err(self.error("Expected ',' or ']' after array element")),
            }
        }
    }

    fn number(&mut self) -> Result<Value, ParseError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                while let Some(b'0'..=b'9') = self.peek() {
                    self.pos += 1;
                }
            }
            _ => return Err(self.error("No number after minus sign")),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.error("Unterminated fractional number"));
            }
            while let Some(b'0'..=b'9') = self.peek() {
                self.pos += 1;
            }
        }
        if let Some(b'e' | b'E') = self.peek() {
            self.pos += 1;
            if let Some(b'+' | b'-') = self.peek() {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.error("Exponent part is missing a number"));
            }
            while let Some(b'0'..=b'9') = self.peek() {
                self.pos += 1;
            }
        }
        // Rust's float parser rounds correctly (round-half-even on the exact decimal), as
        // ECMAScript's StringToNumber does; overflow yields infinity in both.
        let literal = &self.text[start..self.pos];
        literal
            .parse::<f64>()
            .map(Value::Number)
            .map_err(|_| ParseError { message: "Invalid number".to_owned(), position: start })
    }

    fn hex4(&mut self) -> Result<u16, ParseError> {
        let end = self.pos + 4;
        let digits = self.bytes.get(self.pos..end).ok_or_else(|| self.error("Bad Unicode escape"))?;
        if !digits.iter().all(u8::is_ascii_hexdigit) {
            return Err(self.error("Bad Unicode escape"));
        }
        let unit = u16::from_str_radix(&self.text[self.pos..end], 16).map_err(|_| self.error("Bad Unicode escape"))?;
        self.pos = end;
        Ok(unit)
    }

    fn string(&mut self) -> Result<JsString, ParseError> {
        self.pos += 1;
        let mut out = String::new();
        // UTF-16 units, kept only once a lone surrogate appears.
        let mut units: Option<Vec<u16>> = None;
        let push_str = |out: &mut String, units: &mut Option<Vec<u16>>, s: &str| {
            out.push_str(s);
            if let Some(u) = units {
                u.extend(s.encode_utf16());
            }
        };
        loop {
            let start = self.pos;
            while let Some(&b) = self.bytes.get(self.pos) {
                if b == b'"' || b == b'\\' || b < 0x20 {
                    break;
                }
                self.pos += 1;
            }
            push_str(&mut out, &mut units, &self.text[start..self.pos]);
            match self.peek() {
                None => return Err(self.error("Unterminated string")),
                Some(b'"') => {
                    self.pos += 1;
                    return Ok(match units {
                        Some(u) => JsString::from_utf16(&u),
                        None => JsString::from(out),
                    });
                }
                Some(b'\\') => {
                    self.pos += 1;
                    let escape = self.peek().ok_or_else(|| self.error("Bad escaped character"))?;
                    self.pos += 1;
                    let simple = match escape {
                        b'"' => Some('"'),
                        b'\\' => Some('\\'),
                        b'/' => Some('/'),
                        b'b' => Some('\u{8}'),
                        b'f' => Some('\u{c}'),
                        b'n' => Some('\n'),
                        b'r' => Some('\r'),
                        b't' => Some('\t'),
                        b'u' => None,
                        _ => {
                            self.pos -= 1;
                            return Err(self.error("Bad escaped character"));
                        }
                    };
                    if let Some(c) = simple {
                        let mut buf = [0u8; 4];
                        push_str(&mut out, &mut units, c.encode_utf8(&mut buf));
                        continue;
                    }
                    let unit = self.hex4()?;
                    if (0xd800..0xdc00).contains(&unit) && self.bytes[self.pos..].starts_with(b"\\u") {
                        let save = self.pos;
                        self.pos += 2;
                        let low = self.hex4()?;
                        if (0xdc00..0xe000).contains(&low) {
                            let c = char::decode_utf16([unit, low]).next().and_then(Result::ok).unwrap_or('\u{FFFD}');
                            let mut buf = [0u8; 4];
                            push_str(&mut out, &mut units, c.encode_utf8(&mut buf));
                            continue;
                        }
                        self.pos = save;
                    }
                    match char::from_u32(u32::from(unit)) {
                        Some(c) => {
                            let mut buf = [0u8; 4];
                            push_str(&mut out, &mut units, c.encode_utf8(&mut buf));
                        }
                        None => {
                            // A lone surrogate: switch to exact UTF-16 tracking.
                            let u = units.get_or_insert_with(|| out.encode_utf16().collect());
                            u.push(unit);
                            out.push('\u{FFFD}');
                        }
                    }
                }
                Some(_) => return Err(self.error("Bad control character in string literal")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_keys_keep_first_position_and_last_value() {
        let v = parse(r#"{"a":1,"b":2,"a":3}"#).unwrap();
        let keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, ["a", "b"]);
        assert_eq!(v.get("a"), Some(&Value::Number(3.0)));
    }

    #[test]
    fn entries_can_be_left_out_as_soon_as_their_object_is_read() {
        let text = br#"{"a":{"x":1,"y":[{"x":2}]},"x":3}"#;
        let mut read = Vec::new();
        let kept = parse_bytes_keeping(text, &mut |depth, object| {
            read.push((depth, object.len()));
            object.retain(|name, _| name != "x" || depth == 4);
        });
        assert_eq!(kept.unwrap(), parse(r#"{"a":{"y":[{"x":2}]}}"#).unwrap());
        assert_eq!(read, [(4, 1), (2, 2), (1, 2)], "the innermost object comes first");
        assert!(parse_bytes_keeping(b"{\"a\":1", &mut |_, _| {}).is_err());
    }

    #[test]
    fn rejects_what_json_parse_rejects() {
        for bad in [
            "",
            " ",
            "01",
            "1.",
            ".5",
            "+1",
            "[1,]",
            "{\"a\":1,}",
            "'x'",
            "\"\t\"",
            "\u{feff}{}",
            "nul",
            "{a:1}",
            "\"\\x\"",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn keeps_lone_surrogates_and_joins_escaped_pairs() {
        let v = parse(r#"["\ud83d\ude00","\ud83d","\ude00x","a\ud83d\u0041"]"#).unwrap();
        let a = v.as_array().unwrap();
        assert_eq!(a[0], Value::from("😀"));
        assert_eq!(a[1].as_js_string().unwrap().to_utf16(), vec![0xd83d]);
        assert_eq!(a[2].as_js_string().unwrap().to_utf16(), vec![0xde00, 0x78]);
        assert_eq!(a[3].as_js_string().unwrap().to_utf16(), vec![0x61, 0xd83d, 0x41]);
    }

    #[test]
    fn nesting_is_bounded() {
        let deep = "[".repeat(5) + &"]".repeat(5);
        assert!(parse_with_max_depth(&deep, 5).is_ok());
        assert!(parse_with_max_depth(&deep, 4).is_err());
    }
}

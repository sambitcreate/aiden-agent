//! The tokens of a PDF (ISO 32000-1, 7.2 and 7.3), and values inside a dictionary.
//!
//! Dictionaries are never built: a value is looked up in the bytes each time, and nesting is
//! counted, not followed, so depth costs nothing. Each lookup is charged to [`Work`].

use crate::work::Work;

/// An object's number and generation.
pub(crate) type ObjectId = (u32, u32);

/// One token. Strings and names are the bytes as they stand in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Token<'a> {
    /// `/Name`, without the slash.
    Name(&'a [u8]),
    /// `(text)`, without the outer parentheses, escapes unread.
    Literal(&'a [u8]),
    /// `<68657861>`, without the brackets.
    Hex(&'a [u8]),
    /// `<<`.
    DictionaryStart,
    /// `>>`.
    DictionaryEnd,
    /// `[`.
    ArrayStart,
    /// `]`.
    ArrayEnd,
    /// A number, a keyword or an operator.
    Word(&'a [u8]),
}

pub(crate) fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n' | 0x0c | 0)
}

fn is_regular(byte: u8) -> bool {
    !is_space(byte) && !matches!(byte, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

/// Reads tokens one after the other. A string without an end ends the tokens, and so does the end
/// of the time.
#[derive(Debug)]
pub(crate) struct Lexer<'a, 'w> {
    data: &'a [u8],
    at: usize,
    work: &'w Work,
}

impl<'a, 'w> Lexer<'a, 'w> {
    pub(crate) fn new(data: &'a [u8], work: &'w Work) -> Self {
        Self { data, at: 0, work }
    }

    /// Bytes read so far.
    pub(crate) fn position(&self) -> usize {
        self.at
    }

    /// Goes on `bytes` further on.
    pub(crate) fn skip(&mut self, bytes: usize) {
        self.charge(bytes);
        self.at = self.at.saturating_add(bytes).min(self.data.len());
    }

    /// What was not read yet.
    pub(crate) fn rest(&self) -> &'a [u8] {
        self.data.get(self.at..).unwrap_or_default()
    }

    /// The next token sees whether that was too much.
    fn charge(&self, bytes: usize) {
        self.work.spend(bytes).ok();
    }

    /// The bytes from here on that `keep` holds for.
    fn run(&mut self, keep: impl Fn(u8) -> bool) -> &'a [u8] {
        let rest = self.rest();
        let run = &rest[..rest.iter().position(|byte| !keep(*byte)).unwrap_or(rest.len())];
        self.charge(run.len());
        self.at += run.len();
        run
    }

    pub(crate) fn skip_space(&mut self) {
        loop {
            self.run(is_space);
            if self.rest().first() != Some(&b'%') {
                return;
            }
            self.run(|byte| byte != b'\r' && byte != b'\n');
        }
    }

    fn literal(&mut self) -> Option<Token<'a>> {
        let text = self.rest();
        let mut depth = 1_usize;
        let mut at = 0;
        while let Some(byte) = text.get(at) {
            match byte {
                b'\\' => at += 1,
                b'(' => depth += 1,
                b')' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                self.skip(at + 1);
                return Some(Token::Literal(&text[..at]));
            }
            at += 1;
        }
        self.skip(text.len());
        None
    }

    pub(crate) fn next(&mut self) -> Option<Token<'a>> {
        loop {
            self.skip_space();
            self.work.spend(1).ok()?;
            let first = *self.rest().first()?;
            if is_regular(first) {
                return Some(Token::Word(self.run(is_regular)));
            }
            self.at += 1;
            let doubled = self.rest().first() == Some(&first);
            match first {
                b'/' => return Some(Token::Name(self.run(is_regular))),
                b'(' => return self.literal(),
                b'[' => return Some(Token::ArrayStart),
                b']' => return Some(Token::ArrayEnd),
                b'<' if doubled => {
                    self.at += 1;
                    return Some(Token::DictionaryStart);
                }
                b'>' if doubled => {
                    self.at += 1;
                    return Some(Token::DictionaryEnd);
                }
                b'<' => {
                    let hex = self.run(|byte| byte.is_ascii_hexdigit() || is_space(byte));
                    if self.rest().first() == Some(&b'>') {
                        self.at += 1;
                        return Some(Token::Hex(hex));
                    }
                }
                // Out of place: `)`, `>`, `{` or `}`.
                _ => {}
            }
        }
    }

    /// Reads past one value. `false` when the data ends inside it.
    pub(crate) fn skip_value(&mut self) -> bool {
        let mut depth = 0_usize;
        while let Some(token) = self.next() {
            match token {
                Token::DictionaryStart | Token::ArrayStart => depth += 1,
                Token::DictionaryEnd | Token::ArrayEnd => depth = depth.saturating_sub(1),
                _ => {}
            }
            if depth == 0 {
                return true;
            }
        }
        false
    }
}

/// `parsePdfLiteralString`: the bytes a literal string stands for.
fn unescaped(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut bytes = raw.iter().copied().peekable();
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        let Some(escaped) = bytes.next() else { break };
        match escaped {
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'b' => out.push(0x08),
            b'f' => out.push(0x0c),
            b'\n' => {}
            b'\r' => {
                bytes.next_if_eq(&b'\n');
            }
            b'0'..=b'7' => {
                let mut value = u32::from(escaped - b'0');
                for _ in 0..2 {
                    let Some(digit) = bytes.next_if(|byte| (b'0'..=b'7').contains(byte)) else { break };
                    value = value * 8 + u32::from(digit - b'0');
                }
                out.push((value & 0xff) as u8);
            }
            other => out.push(other),
        }
    }
    out
}

/// The digits of a hex string.
pub(crate) fn hex_digits(raw: &[u8]) -> impl Iterator<Item = u8> {
    raw.iter().filter_map(|byte| char::from(*byte).to_digit(16)).map(|digit| digit as u8)
}

/// `parsePdfHexString`: the bytes a hex string stands for; a missing last digit is a zero.
pub(crate) fn hex_bytes(raw: &[u8]) -> Vec<u8> {
    let mut digits = hex_digits(raw);
    let mut out = Vec::with_capacity(raw.len() / 2);
    while let Some(high) = digits.next() {
        out.push(high << 4 | digits.next().unwrap_or(0));
    }
    out
}

/// The bytes of a string token.
pub(crate) fn string_bytes(token: Token<'_>) -> Option<Vec<u8>> {
    match token {
        Token::Literal(raw) => Some(unescaped(raw)),
        Token::Hex(raw) => Some(hex_bytes(raw)),
        _ => None,
    }
}

fn number<T: std::str::FromStr>(word: &[u8]) -> Option<T> {
    std::str::from_utf8(word).ok()?.parse().ok()
}

/// The bytes from the value of `key` on, in the dictionary that begins at the start of `data`.
/// Keys of dictionaries inside it don't count.
pub(crate) fn value_of<'a>(data: &'a [u8], key: &str, work: &Work) -> Option<&'a [u8]> {
    let mut lexer = Lexer::new(data, work);
    if lexer.next()? != Token::DictionaryStart {
        return None;
    }
    loop {
        match lexer.next()? {
            Token::DictionaryEnd => return None,
            Token::Name(name) => {
                lexer.skip_space();
                if name == key.as_bytes() {
                    return Some(lexer.rest());
                }
                // A key without a value: the dictionary ends here.
                if lexer.rest().starts_with(b">>") {
                    return None;
                }
                if !lexer.skip_value() {
                    return None;
                }
            }
            // The rest of a reference, `0 R`.
            _ => {}
        }
    }
}

/// The name `key` has as its value.
pub(crate) fn name_of<'a>(data: &'a [u8], key: &str, work: &Work) -> Option<&'a [u8]> {
    match Lexer::new(value_of(data, key, work)?, work).next()? {
        Token::Name(name) => Some(name),
        _ => None,
    }
}

pub(crate) fn integer_of(data: &[u8], key: &str, work: &Work) -> Option<i64> {
    match Lexer::new(value_of(data, key, work)?, work).next()? {
        Token::Word(word) => number(word),
        _ => None,
    }
}

pub(crate) fn string_of(data: &[u8], key: &str, work: &Work) -> Option<Vec<u8>> {
    string_bytes(Lexer::new(value_of(data, key, work)?, work).next()?)
}

/// The number a word stands for.
pub(crate) fn decimal(word: &[u8]) -> Option<f64> {
    word.iter().all(|byte| matches!(byte, b'0'..=b'9' | b'.' | b'-' | b'+')).then(|| number(word)).flatten()
}

pub(crate) fn unsigned(word: &[u8]) -> Option<u32> {
    word.iter().all(u8::is_ascii_digit).then(|| number(word)).flatten()
}

/// `12 0 R` at the start of `value`.
pub(crate) fn reference(value: &[u8], work: &Work) -> Option<ObjectId> {
    let mut lexer = Lexer::new(value, work);
    let (Token::Word(object), Token::Word(generation), Token::Word(b"R")) =
        (lexer.next()?, lexer.next()?, lexer.next()?)
    else {
        return None;
    };
    Some((unsigned(object)?, unsigned(generation)?))
}

/// The references of an array at the start of `value`.
pub(crate) fn references(value: &[u8], work: &Work) -> Vec<ObjectId> {
    let mut lexer = Lexer::new(value, work);
    let mut found = Vec::new();
    if lexer.next() != Some(Token::ArrayStart) {
        return found;
    }
    let mut last = [None, None];
    while let Some(Token::Word(word)) = lexer.next() {
        if word == b"R" {
            if let [Some(object), Some(generation)] = last {
                found.push((object, generation));
            }
            last = [None, None];
        } else {
            last = [last[1], unsigned(word)];
        }
    }
    found
}

/// The object number and generation in front of an `obj` keyword that begins at `at`.
pub(crate) fn object_header(data: &[u8], at: usize) -> Option<ObjectId> {
    fn number_before(data: &[u8]) -> Option<(u32, &[u8])> {
        let trimmed = data.trim_ascii_end();
        if trimmed.len() == data.len() {
            return None;
        }
        let digits = trimmed.iter().rev().take(11).take_while(|byte| byte.is_ascii_digit()).count();
        let (before, digits) = trimmed.split_at(trimmed.len() - digits);
        Some((unsigned(digits)?, before))
    }
    if data.get(at + 3).is_some_and(|next| next.is_ascii_alphanumeric() || *next == b'_') {
        return None;
    }
    let (generation, before) = number_before(data.get(..at)?)?;
    let (object, before) = number_before(before)?;
    before.last().is_none_or(|byte| !is_regular(*byte)).then_some((object, generation))
}

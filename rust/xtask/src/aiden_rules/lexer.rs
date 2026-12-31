//! A small TypeScript/JSX token scanner for the Aiden source rules.
//!
//! The rules only need tokens (with comments and regexes skipped), JSX opening elements with
//! their attributes, and the raw line text for allowances. This scanner is deliberately not a
//! full TypeScript parser: it tracks strings, template literals, regular expressions, comments
//! and JSX tags, which is everything the checks inspect.

/// What a token is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TokenKind {
    /// An identifier or keyword.
    Ident,
    /// A single- or double-quoted string.
    String,
    /// One literal chunk of a template literal.
    TemplateChunk,
    /// A numeric literal.
    Number,
    /// A regular-expression literal.
    Regex,
    /// Punctuation or an operator.
    Punct,
}

/// One token and its source position.
#[derive(Debug, Clone)]
pub(crate) struct Token {
    /// The token kind.
    pub kind: TokenKind,
    /// Byte offset of the first character.
    pub start: usize,
    /// Byte offset one past the last character.
    pub end: usize,
    /// 1-based line of the first character.
    pub line: usize,
    /// Identifier name, decoded string value, operator, number or regex source.
    pub value: String,
    /// Whether this string is a literal value directly on a JSX attribute (`data-slot="..."`).
    pub jsx_attr_string: bool,
}

/// A JSX attribute's value.
#[derive(Debug, Clone)]
pub(crate) enum JsxAttrValue {
    /// No value (`disabled`).
    None,
    /// A literal string.
    String(String),
    /// A `{...}` expression, as a token index range.
    Expr(usize, usize),
}

/// One JSX attribute.
#[derive(Debug, Clone)]
pub(crate) struct JsxAttr {
    /// Attribute name.
    pub name: String,
    /// 1-based line of the attribute.
    pub line: usize,
    /// The value.
    pub value: JsxAttrValue,
}

/// One JSX opening element.
#[derive(Debug, Clone)]
pub(crate) struct JsxElement {
    /// Tag name as written.
    pub tag: String,
    /// 1-based line of `<`.
    pub line: usize,
    /// Token index of `<`.
    pub start: usize,
    /// Attributes.
    pub attrs: Vec<JsxAttr>,
}

impl JsxElement {
    /// An attribute by name.
    pub fn attr(&self, name: &str) -> Option<&JsxAttr> {
        self.attrs.iter().find(|attr| attr.name == name)
    }
}

/// A lexed source file.
#[derive(Debug, Default)]
pub(crate) struct Lexed {
    /// Tokens in source order.
    pub tokens: Vec<Token>,
    /// JSX opening elements in source order.
    pub jsx: Vec<JsxElement>,
    /// Byte ranges of the comments, in source order.
    pub comments: Vec<(usize, usize)>,
}

const PUNCTUATION: &[&str] = &[
    ">>>=", "===", "!==", ">>>", "**=", "<<=", ">>=", "&&=", "||=", "??=", "=>", "==", "!=", "<=", ">=", "&&", "||",
    "??", "?.", "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "**", "<<", ">>", "...", "(", ")", "{",
    "}", "[", "]", ";", ",",
];

struct Lexer<'a> {
    source: &'a str,
    bytes: &'a [u8],
    at: usize,
    line: usize,
    tokens: Vec<Token>,
    comments: Vec<(usize, usize)>,
}

impl<'a> Lexer<'a> {
    fn new(source: &'a str) -> Self {
        Self { source, bytes: source.as_bytes(), at: 0, line: 1, tokens: Vec::new(), comments: Vec::new() }
    }

    fn peek(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.at + offset).copied()
    }

    fn bump(&mut self) {
        if let Some(byte) = self.bytes.get(self.at) {
            if *byte == b'\n' {
                self.line += 1;
            }
            self.at += 1;
        }
    }

    fn bump_char(&mut self) {
        if let Some(character) = self.source[self.at..].chars().next() {
            if character == '\n' {
                self.line += 1;
            }
            self.at += character.len_utf8();
        }
    }

    fn push(&mut self, kind: TokenKind, start: usize, line: usize, value: String) {
        self.tokens.push(Token { kind, start, end: self.at, line, value, jsx_attr_string: false });
    }

    fn skip_line_comment(&mut self) {
        let start = self.at;
        while self.at < self.bytes.len() && self.bytes[self.at] != b'\n' {
            self.bump();
        }
        self.comments.push((start, self.at));
    }

    fn skip_block_comment(&mut self) {
        let start = self.at;
        self.bump();
        self.bump();
        while self.at < self.bytes.len() {
            if self.bytes[self.at] == b'*' && self.peek(1) == Some(b'/') {
                self.bump();
                self.bump();
                break;
            }
            self.bump();
        }
        self.comments.push((start, self.at));
    }

    fn regex_allowed(&self) -> bool {
        let Some(last) = self.tokens.last() else { return true };
        match last.kind {
            TokenKind::Punct => matches!(
                last.value.as_str(),
                "(" | "["
                    | "{"
                    | ","
                    | ";"
                    | ":"
                    | "="
                    | "=="
                    | "==="
                    | "!="
                    | "!=="
                    | "!"
                    | "&&"
                    | "||"
                    | "??"
                    | "?"
                    | "+"
                    | "-"
                    | "*"
                    | "%"
                    | "&"
                    | "|"
                    | "^"
                    | "~"
                    | "<"
                    | ">"
                    | "<="
                    | ">="
                    | "=>"
                    | "..."
            ),
            TokenKind::Ident => matches!(
                last.value.as_str(),
                "return"
                    | "typeof"
                    | "instanceof"
                    | "in"
                    | "of"
                    | "case"
                    | "delete"
                    | "void"
                    | "throw"
                    | "new"
                    | "yield"
                    | "await"
                    | "else"
                    | "do"
            ),
            _ => false,
        }
    }

    fn lex_regex(&mut self) {
        let start = self.at;
        let line = self.line;
        self.bump();
        let mut in_class = false;
        while self.at < self.bytes.len() {
            match self.bytes[self.at] {
                b'\\' => {
                    self.bump();
                    self.bump();
                }
                b'[' => {
                    in_class = true;
                    self.bump();
                }
                b']' => {
                    in_class = false;
                    self.bump();
                }
                b'/' if !in_class => {
                    self.bump();
                    while self.at < self.bytes.len() && self.bytes[self.at].is_ascii_alphabetic() {
                        self.bump();
                    }
                    break;
                }
                b'\n' => break,
                _ => self.bump(),
            }
        }
        let value = self.source[start..self.at].to_owned();
        self.push(TokenKind::Regex, start, line, value);
    }

    fn decode_escape(&mut self, out: &mut String) {
        let Some(escaped) = self.bytes.get(self.at).copied() else { return };
        self.bump();
        match escaped {
            b'n' => out.push('\n'),
            b'r' => out.push('\r'),
            b't' => out.push('\t'),
            b'b' => out.push('\u{8}'),
            b'f' => out.push('\u{c}'),
            b'v' => out.push('\u{b}'),
            b'0' => out.push('\0'),
            b'u' => {
                let mut hex = String::new();
                for _ in 0..4 {
                    if let Some(byte) = self.bytes.get(self.at).copied()
                        && byte.is_ascii_hexdigit()
                    {
                        hex.push(char::from(byte));
                        self.bump();
                    }
                }
                if let Ok(code) = u32::from_str_radix(&hex, 16)
                    && let Some(character) = char::from_u32(code)
                {
                    out.push(character);
                }
            }
            b'x' => {
                let mut hex = String::new();
                for _ in 0..2 {
                    if let Some(byte) = self.bytes.get(self.at).copied()
                        && byte.is_ascii_hexdigit()
                    {
                        hex.push(char::from(byte));
                        self.bump();
                    }
                }
                if let Ok(code) = u32::from_str_radix(&hex, 16)
                    && let Some(character) = char::from_u32(code)
                {
                    out.push(character);
                }
            }
            other => out.push(char::from(other)),
        }
    }

    fn lex_string(&mut self, quote: u8) {
        let start = self.at;
        let line = self.line;
        self.bump();
        let mut value = String::new();
        while self.at < self.bytes.len() {
            match self.bytes[self.at] {
                b'\\' => {
                    self.bump();
                    self.decode_escape(&mut value);
                }
                byte if byte == quote => {
                    self.bump();
                    break;
                }
                b'\n' => break,
                _ => {
                    let character = self.source[self.at..].chars().next().unwrap_or('\u{fffd}');
                    value.push(character);
                    self.bump_char();
                }
            }
        }
        self.push(TokenKind::String, start, line, value);
    }

    fn lex_template(&mut self) {
        self.bump();
        let mut chunk_start = self.at;
        let mut chunk_line = self.line;
        let mut value = String::new();
        loop {
            if self.at >= self.bytes.len() {
                self.flush_chunk(chunk_start, chunk_line, value);
                break;
            }
            match self.bytes[self.at] {
                b'`' => {
                    self.flush_chunk(chunk_start, chunk_line, value);
                    self.bump();
                    break;
                }
                b'\\' => {
                    self.bump();
                    self.decode_escape(&mut value);
                }
                b'$' if self.peek(1) == Some(b'{') => {
                    self.flush_chunk(chunk_start, chunk_line, value);
                    self.bump();
                    self.bump();
                    self.lex_code(true);
                    if self.at < self.bytes.len() && self.bytes[self.at] == b'}' {
                        self.bump();
                    }
                    chunk_start = self.at;
                    chunk_line = self.line;
                    value = String::new();
                }
                _ => {
                    let character = self.source[self.at..].chars().next().unwrap_or('\u{fffd}');
                    value.push(character);
                    self.bump_char();
                }
            }
        }
    }

    fn flush_chunk(&mut self, start: usize, line: usize, value: String) {
        if !value.is_empty() {
            self.tokens.push(Token {
                kind: TokenKind::TemplateChunk,
                start,
                end: self.at,
                line,
                value,
                jsx_attr_string: false,
            });
        }
    }

    fn lex_ident(&mut self) {
        let start = self.at;
        let line = self.line;
        while self.at < self.bytes.len() {
            let character = self.source[self.at..].chars().next().unwrap_or('\u{fffd}');
            if character.is_alphanumeric() || character == '_' || character == '$' {
                self.bump_char();
            } else {
                break;
            }
        }
        let value = self.source[start..self.at].to_owned();
        self.push(TokenKind::Ident, start, line, value);
    }

    fn lex_number(&mut self) {
        let start = self.at;
        let line = self.line;
        while self.at < self.bytes.len() {
            let byte = self.bytes[self.at];
            let exponent_sign =
                (byte == b'+' || byte == b'-') && matches!(self.bytes.get(self.at.wrapping_sub(1)), Some(b'e' | b'E'));
            if byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'_' || exponent_sign {
                self.bump();
            } else {
                break;
            }
        }
        let value = self.source[start..self.at].to_owned();
        self.push(TokenKind::Number, start, line, value);
    }

    fn lex_punctuation(&mut self) {
        let start = self.at;
        let line = self.line;
        let rest = &self.source[self.at..];
        for candidate in PUNCTUATION {
            if rest.starts_with(candidate) {
                for _ in 0..candidate.len() {
                    self.bump();
                }
                self.push(TokenKind::Punct, start, line, (*candidate).to_owned());
                return;
            }
        }
        self.bump_char();
        let value = self.source[start..self.at].to_owned();
        self.push(TokenKind::Punct, start, line, value);
    }

    /// Lex code. With `stop_on_brace`, returns at the `}` that closes a template expression.
    fn lex_code(&mut self, stop_on_brace: bool) {
        let mut depth = 0usize;
        while self.at < self.bytes.len() {
            let byte = self.bytes[self.at];
            match byte {
                b' ' | b'\t' | b'\r' | b'\n' => self.bump(),
                b'/' if self.peek(1) == Some(b'/') => self.skip_line_comment(),
                b'/' if self.peek(1) == Some(b'*') => self.skip_block_comment(),
                b'/' if self.regex_allowed() => self.lex_regex(),
                b'\'' | b'"' => self.lex_string(byte),
                b'`' => self.lex_template(),
                b'{' => {
                    depth += usize::from(stop_on_brace);
                    self.lex_punctuation();
                }
                b'}' => {
                    if stop_on_brace && depth == 0 {
                        return;
                    }
                    depth = depth.saturating_sub(1);
                    self.lex_punctuation();
                }
                _ => {
                    let character = self.source[self.at..].chars().next().unwrap_or('\u{fffd}');
                    if character.is_alphabetic() || character == '_' || character == '$' {
                        self.lex_ident();
                    } else if character.is_ascii_digit() {
                        self.lex_number();
                    } else {
                        self.lex_punctuation();
                    }
                }
            }
        }
    }
}

/// Lex a source file and collect its JSX opening elements.
pub(crate) fn lex(source: &str) -> Lexed {
    let mut lexer = Lexer::new(source);
    lexer.lex_code(false);
    let comments = lexer.comments;
    let mut tokens = lexer.tokens;
    let jsx = scan_jsx(&mut tokens);
    Lexed { tokens, jsx, comments }
}

fn is_intrinsic_tag(name: &str) -> bool {
    matches!(
        name,
        "a" | "article"
            | "aside"
            | "b"
            | "br"
            | "button"
            | "circle"
            | "code"
            | "defs"
            | "dialog"
            | "div"
            | "em"
            | "footer"
            | "form"
            | "g"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hr"
            | "img"
            | "input"
            | "kbd"
            | "label"
            | "li"
            | "line"
            | "lineargradient"
            | "main"
            | "nav"
            | "option"
            | "p"
            | "path"
            | "polygon"
            | "polyline"
            | "pre"
            | "rect"
            | "section"
            | "select"
            | "span"
            | "stop"
            | "strong"
            | "svg"
            | "table"
            | "tbody"
            | "td"
            | "textarea"
            | "th"
            | "thead"
            | "tr"
            | "ul"
            | "use"
    )
}

fn previous_allows_jsx(tokens: &[Token], index: usize) -> bool {
    if index == 0 {
        return true;
    }
    let previous = &tokens[index - 1];
    match previous.kind {
        TokenKind::Punct => matches!(
            previous.value.as_str(),
            "(" | "{"
                | "["
                | ","
                | ";"
                | ":"
                | "="
                | "=>"
                | "&&"
                | "||"
                | "??"
                | "?"
                | "!"
                | ">"
                | "+"
                | "-"
                | "*"
                | "&"
                | "|"
                | "<"
        ),
        TokenKind::Ident => matches!(previous.value.as_str(), "return" | "yield" | "await" | "default" | "else"),
        _ => false,
    }
}

fn matching(tokens: &[Token], open: usize, opening: &str, closing: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate().skip(open) {
        if token.kind != TokenKind::Punct {
            continue;
        }
        if token.value == opening {
            depth += 1;
        } else if token.value == closing {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(index);
            }
        }
    }
    None
}

fn scan_jsx(tokens: &mut [Token]) -> Vec<JsxElement> {
    let mut elements = Vec::new();
    let mut index = 0usize;
    while index + 1 < tokens.len() {
        if tokens[index].kind != TokenKind::Punct || tokens[index].value != "<" {
            index += 1;
            continue;
        }
        if tokens[index + 1].kind != TokenKind::Ident || tokens[index].end != tokens[index + 1].start {
            index += 1;
            continue;
        }
        let tag = tokens[index + 1].value.clone();
        let tag_line = tokens[index + 1].line;
        let uppercase = tag.chars().next().is_some_and(char::is_uppercase);
        if !previous_allows_jsx(tokens, index) && !uppercase && !is_intrinsic_tag(&tag.to_lowercase()) {
            index += 1;
            continue;
        }
        let mut attributes: Vec<JsxAttr> = Vec::new();
        let mut cursor = index + 2;
        let mut found_end = None;
        while cursor < tokens.len() {
            let token = &tokens[cursor];
            if token.kind == TokenKind::Punct && token.value == ">" {
                found_end = Some(cursor);
                break;
            }
            if token.kind == TokenKind::Punct
                && token.value == "/"
                && tokens.get(cursor + 1).is_some_and(|next| next.kind == TokenKind::Punct && next.value == ">")
            {
                found_end = Some(cursor + 1);
                break;
            }
            if token.kind == TokenKind::Punct && token.value == "{" {
                match matching(tokens, cursor, "{", "}") {
                    Some(close) => {
                        cursor = close + 1;
                        continue;
                    }
                    None => break,
                }
            }
            if token.kind == TokenKind::Ident
                && tokens.get(cursor + 1).is_some_and(|next| next.kind == TokenKind::Punct && next.value == "=")
            {
                let name = token.value.clone();
                let line = token.line;
                let Some(value_token) = tokens.get(cursor + 2) else { break };
                match value_token.kind {
                    TokenKind::String => {
                        let value = value_token.value.clone();
                        tokens[cursor + 2].jsx_attr_string = true;
                        attributes.push(JsxAttr { name, line, value: JsxAttrValue::String(value) });
                        cursor += 3;
                        continue;
                    }
                    TokenKind::Punct if value_token.value == "{" => {
                        let close = matching(tokens, cursor + 2, "{", "}").unwrap_or(cursor + 2);
                        attributes.push(JsxAttr { name, line, value: JsxAttrValue::Expr(cursor + 3, close) });
                        cursor = close + 1;
                        continue;
                    }
                    _ => {
                        attributes.push(JsxAttr { name, line, value: JsxAttrValue::None });
                        cursor += 3;
                        continue;
                    }
                }
            }
            cursor += 1;
        }
        if let Some(end) = found_end {
            elements.push(JsxElement { tag, line: tag_line, start: index, attrs: attributes });
            index = end + 1;
        } else {
            index += 1;
        }
    }
    elements
}

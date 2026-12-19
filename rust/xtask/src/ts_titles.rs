//! TS test titles without a JavaScript parser (tests.md 3.6 step 2).
//!
//! Skips comments, strings, template literals and regex literals; finds `test` / `it` (optionally
//! `.skip`, `.only`, `.todo`, `.fixme`) not preceded by `.`, followed by `(`, and reads the first
//! argument when it is a string literal. Template titles keep `${...}` verbatim. Anything else is
//! reported as [`TsTitle::Dynamic`]. Playwright `test.describe` titles are not prefixed.

/// One test call's title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TsTitle {
    /// A literal title (escapes decoded).
    Literal(String),
    /// The title is computed.
    Dynamic,
}

impl TsTitle {
    /// The title as the ledger and `/// ts:` lines spell it (`<dynamic>` for computed titles).
    pub fn text(&self) -> &str {
        match self {
            Self::Literal(s) => s,
            Self::Dynamic => DYNAMIC,
        }
    }
}

/// How a computed title is spelled in the ledger.
pub const DYNAMIC: &str = "<dynamic>";

const TEST_SUFFIXES: [&str; 4] = ["skip", "only", "todo", "fixme"];

struct Scanner<'a> {
    c: &'a [char],
    i: usize,
}

impl Scanner<'_> {
    fn peek(&self, k: usize) -> Option<char> {
        self.c.get(self.i + k).copied()
    }

    fn starts(&self, s: &str) -> bool {
        s.chars().enumerate().all(|(k, ch)| self.peek(k) == Some(ch))
    }

    fn skip_line_comment(&mut self) {
        while let Some(ch) = self.peek(0) {
            if ch == '\n' {
                break;
            }
            self.i += 1;
        }
    }

    fn skip_block_comment(&mut self) {
        self.i += 2;
        while self.i < self.c.len() && !self.starts("*/") {
            self.i += 1;
        }
        self.i = (self.i + 2).min(self.c.len());
    }

    /// Skip whitespace and comments.
    fn skip_trivia(&mut self) {
        loop {
            match self.peek(0) {
                Some(ch) if ch.is_whitespace() => self.i += 1,
                Some('/') if self.peek(1) == Some('/') => self.skip_line_comment(),
                Some('/') if self.peek(1) == Some('*') => self.skip_block_comment(),
                _ => return,
            }
        }
    }

    /// Read a `'` or `"` string at the cursor, decoding escapes.
    fn string(&mut self) -> String {
        let quote = self.c[self.i];
        self.i += 1;
        let mut out = String::new();
        while let Some(ch) = self.peek(0) {
            self.i += 1;
            if ch == quote || ch == '\n' {
                break;
            }
            if ch == '\\' {
                self.escape(&mut out);
            } else {
                out.push(ch);
            }
        }
        out
    }

    fn escape(&mut self, out: &mut String) {
        let Some(ch) = self.peek(0) else { return };
        self.i += 1;
        match ch {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            'b' => out.push('\u{8}'),
            'f' => out.push('\u{c}'),
            'v' => out.push('\u{b}'),
            '0' => out.push('\0'),
            '\n' => {}
            'x' => {
                let hex: String = (0..2).filter_map(|k| self.peek(k)).collect();
                if let Some(c) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    self.i += 2;
                    out.push(c);
                }
            }
            'u' if self.peek(0) == Some('{') => {
                let end = (self.i..self.c.len()).find(|&k| self.c[k] == '}').unwrap_or(self.i);
                let hex: String = self.c[self.i + 1..end].iter().collect();
                if let Some(c) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    out.push(c);
                }
                self.i = end + 1;
            }
            'u' => {
                let hex: String = (0..4).filter_map(|k| self.peek(k)).collect();
                if let Ok(unit) = u16::from_str_radix(&hex, 16) {
                    self.i += 4;
                    out.push(char::from_u32(u32::from(unit)).unwrap_or('\u{fffd}'));
                }
            }
            other => out.push(other),
        }
    }

    /// Read a template literal at the cursor; `${...}` is kept verbatim.
    fn template(&mut self) -> String {
        self.i += 1;
        let mut out = String::new();
        while let Some(ch) = self.peek(0) {
            if ch == '`' {
                self.i += 1;
                break;
            }
            if ch == '\\' {
                self.i += 1;
                self.escape(&mut out);
                continue;
            }
            if ch == '$' && self.peek(1) == Some('{') {
                let start = self.i;
                self.i += 2;
                self.skip_code_until_brace();
                out.extend(&self.c[start..self.i]);
                continue;
            }
            out.push(ch);
            self.i += 1;
        }
        out
    }

    /// Skip code up to and including the `}` that closes an already-open `${` or `{`.
    fn skip_code_until_brace(&mut self) {
        let mut depth = 1usize;
        let mut prev = Prev::default();
        while let Some(ch) = self.peek(0) {
            match ch {
                c if c.is_whitespace() => self.i += 1,
                '/' if self.peek(1) == Some('/') => self.skip_line_comment(),
                '/' if self.peek(1) == Some('*') => self.skip_block_comment(),
                '{' => {
                    depth += 1;
                    self.i += 1;
                    prev = Prev::punct('{');
                }
                '}' => {
                    depth -= 1;
                    self.i += 1;
                    if depth == 0 {
                        return;
                    }
                    prev = Prev::punct('}');
                }
                '\'' | '"' => {
                    self.string();
                    prev = Prev::punct('"');
                }
                '`' => {
                    self.template();
                    prev = Prev::punct('`');
                }
                '/' if prev.regex_allowed() => {
                    self.skip_regex();
                    prev = Prev::punct('"');
                }
                c if is_ident_start(c) || c.is_ascii_digit() => prev = Prev::word(self.ident_or_number()),
                other => {
                    self.i += 1;
                    prev = Prev::punct(other);
                }
            }
        }
    }

    fn ident_or_number(&mut self) -> String {
        let start = self.i;
        let number = self.c[start].is_ascii_digit();
        while self.peek(0).is_some_and(|c| is_ident_char(c) || (number && c == '.')) {
            self.i += 1;
        }
        self.c[start..self.i].iter().collect()
    }

    fn skip_regex(&mut self) {
        self.i += 1;
        let mut in_class = false;
        while let Some(ch) = self.peek(0) {
            self.i += 1;
            match ch {
                '\\' => self.i += 1,
                '[' => in_class = true,
                ']' => in_class = false,
                '/' if !in_class => break,
                '\n' => break,
                _ => {}
            }
        }
        while self.peek(0).is_some_and(|c| c.is_ascii_alphabetic()) {
            self.i += 1;
        }
    }

    fn ident(&mut self) -> String {
        let start = self.i;
        while self.peek(0).is_some_and(is_ident_char) {
            self.i += 1;
        }
        self.c[start..self.i].iter().collect()
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// The previous significant token, for telling a regex literal from a division.
#[derive(Debug, Default)]
struct Prev {
    ch: Option<char>,
    word: Option<String>,
}

impl Prev {
    fn punct(c: char) -> Self {
        Self { ch: Some(c), word: None }
    }

    fn word(w: String) -> Self {
        Self { ch: None, word: Some(w) }
    }

    fn regex_allowed(&self) -> bool {
        match (&self.word, self.ch) {
            (Some(word), _) => REGEX_KEYWORDS.contains(&word.as_str()),
            (None, None) => true,
            (None, Some(p)) => !matches!(p, ')' | ']' | '}' | '"' | '`') && !p.is_alphanumeric(),
        }
    }
}

/// Keywords after which `/` starts a regex literal.
const REGEX_KEYWORDS: [&str; 8] = ["return", "typeof", "case", "do", "else", "in", "of", "yield"];

/// Every test title in `source`, in order.
pub fn ts_titles(source: &str) -> Vec<TsTitle> {
    let chars: Vec<char> = source.chars().collect();
    let mut s = Scanner { c: &chars, i: 0 };
    let mut titles = Vec::new();
    // The previous significant token: a punctuation char, or an identifier.
    let mut prev_char: Option<char> = None;
    let mut prev_ident: Option<String> = None;
    // `const live = test.extend({ ... })` makes `live(...)` a test call, like
    // `tests/e2e/design-live-*.spec.ts` and `design-mock-app.spec.ts`.
    let mut aliases: Vec<String> = Vec::new();
    let mut pending_alias: Option<String> = None;
    while let Some(ch) = s.peek(0) {
        if ch.is_whitespace() {
            s.i += 1;
            continue;
        }
        if s.starts("//") {
            s.skip_line_comment();
            continue;
        }
        if s.starts("/*") {
            s.skip_block_comment();
            continue;
        }
        match ch {
            '\'' | '"' => {
                s.string();
                prev_char = Some('"');
                prev_ident = None;
                pending_alias = None;
            }
            '`' => {
                s.template();
                prev_char = Some('`');
                prev_ident = None;
                pending_alias = None;
            }
            '/' => {
                let regex_allowed = match (&prev_ident, prev_char) {
                    (Some(word), _) => REGEX_KEYWORDS.contains(&word.as_str()),
                    (None, None) => true,
                    (None, Some(p)) => !matches!(p, ')' | ']' | '}' | '"' | '`') && !p.is_alphanumeric(),
                };
                if regex_allowed {
                    s.skip_regex();
                    prev_char = Some('"');
                } else {
                    s.i += 1;
                    prev_char = Some('/');
                }
                prev_ident = None;
                pending_alias = None;
            }
            c if is_ident_start(c) => {
                let word = s.ident();
                let after_dot = prev_char == Some('.') && prev_ident.is_none();
                if !after_dot && matches!(prev_ident.as_deref(), Some("const" | "let" | "var")) {
                    pending_alias = Some(word.clone());
                }
                if word == "test" && !after_dot && starts_extend(&s) {
                    if let Some(alias) = pending_alias.take()
                        && !aliases.contains(&alias)
                    {
                        aliases.push(alias);
                    }
                } else if word == "test" || word == "it" {
                    pending_alias = None;
                }
                let is_test_call = word == "test" || word == "it" || aliases.contains(&word);
                if is_test_call
                    && !after_dot
                    && prev_ident.as_deref() != Some("function")
                    && let Some(title) = read_call(&mut s)
                {
                    titles.push(title);
                }
                prev_ident = Some(word);
                prev_char = None;
            }
            c if c.is_ascii_digit() => {
                while s.peek(0).is_some_and(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_') {
                    s.i += 1;
                }
                prev_ident = Some(String::from("0"));
                prev_char = None;
            }
            other => {
                s.i += 1;
                if other != '=' {
                    pending_alias = None;
                }
                prev_char = Some(other);
                prev_ident = None;
            }
        }
    }
    titles
}

/// Whether the scanner sits right before `.extend` (whitespace/comments allowed).
fn starts_extend(s: &Scanner<'_>) -> bool {
    let mut probe = Scanner { c: s.c, i: s.i };
    probe.skip_trivia();
    if probe.peek(0) != Some('.') {
        return false;
    }
    probe.i += 1;
    probe.skip_trivia();
    probe.peek(0).is_some_and(is_ident_start) && probe.ident() == "extend"
}

/// After `test` / `it`: optional `.suffix`, then `(` and the first argument.
fn read_call(s: &mut Scanner<'_>) -> Option<TsTitle> {
    let save = s.i;
    if s.peek(0) == Some('.') {
        s.i += 1;
        let suffix = s.ident();
        if !TEST_SUFFIXES.contains(&suffix.as_str()) {
            s.i = save;
            return None;
        }
    }
    s.skip_trivia();
    if s.peek(0) != Some('(') {
        s.i = save;
        return None;
    }
    s.i += 1;
    s.skip_trivia();
    let suffixed = s.i > save && s.c[save] == '.';
    let title = match s.peek(0) {
        Some('\'' | '"') => TsTitle::Literal(s.string()),
        Some('`') => TsTitle::Literal(s.template()),
        // `test.skip(condition, "why")` inside a Playwright test is a conditional skip.
        _ if suffixed => return None,
        _ => TsTitle::Dynamic,
    };
    Some(title)
}

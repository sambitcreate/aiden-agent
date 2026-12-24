//! Ports `main/services/coding-tool-literals.ts`.
//!
//! Finds text every match of a search pattern must contain, so grep can skip a file by scanning
//! its bytes instead of decoding it and matching every line.
//!
//! The answer must never exclude a real match in either dialect grep accepts (`fancy-regex` for
//! the parent tools, `regex` for subagents). Anything unclear returns `None`: test every line.
//! Where Rust's dialects read a pattern differently from JavaScript and RE2 (`\<`, `\b{start}`,
//! nested classes, stacked repeats), this port claims less than the TS one.

use std::collections::BTreeSet;
use std::iter::Peekable;
use std::str::Chars;

const MAX_LITERALS: usize = 64;

struct Unsupported;

/// One of these strings appears in every matching line, or `None` when that cannot be promised.
pub fn required_literals(pattern: &str) -> Option<Vec<String>> {
    let mut parser = Parser { rest: pattern.chars().peekable() };
    let union = parser.alternatives(false).ok()??;
    Some(union)
}

/// Tests undecoded file bytes for the literals a pattern requires.
pub struct LiteralPrefilter {
    literals: Option<regex::bytes::Regex>,
}

impl LiteralPrefilter {
    /// The filter for `pattern`; one that keeps every file when nothing can be promised.
    pub fn new(pattern: &str) -> Self {
        let literals = required_literals(pattern).and_then(|literals| {
            let source = literals.iter().map(|literal| regex::escape(literal)).collect::<Vec<_>>().join("|");
            regex::bytes::Regex::new(&source).ok()
        });
        Self { literals }
    }

    /// Whether a file with these bytes can hold a match.
    pub fn may_match(&self, bytes: &[u8]) -> bool {
        self.literals.as_ref().is_none_or(|literals| literals.is_match(bytes))
    }
}

struct Parser<'a> {
    rest: Peekable<Chars<'a>>,
}

impl Parser<'_> {
    fn eat(&mut self, expected: char) -> bool {
        self.rest.next_if_eq(&expected).is_some()
    }

    /// Consumes `text` when it comes next.
    fn eat_str(&mut self, text: &str) -> bool {
        let mut ahead = self.rest.clone();
        if text.chars().all(|c| ahead.next() == Some(c)) {
            self.rest = ahead;
            return true;
        }
        false
    }

    fn alternatives(&mut self, nested: bool) -> Result<Option<Vec<String>>, Unsupported> {
        let mut union = Some(BTreeSet::new());
        let mut ordered = Vec::new();
        loop {
            match self.sequence()? {
                None => union = None,
                Some(literals) => {
                    if let Some(union) = &mut union {
                        for literal in literals {
                            if union.insert(literal.clone()) {
                                ordered.push(literal);
                            }
                        }
                    }
                }
            }
            if !self.eat('|') {
                break;
            }
        }
        // The top level must end the pattern; a group must end with its parenthesis.
        if self.rest.next() != nested.then_some(')') {
            return Err(Unsupported);
        }
        Ok(union.filter(|union| union.len() <= MAX_LITERALS).map(|_| ordered))
    }

    /// Everything up to the next `|`, `)` or the end; keeps its most selective requirement.
    fn sequence(&mut self) -> Result<Option<Vec<String>>, Unsupported> {
        let mut best = Best::default();
        let mut run = String::new();
        while let Some(&character) = self.rest.peek() {
            match character {
                '|' | ')' => break,
                '(' => {
                    best.end_run(&mut run);
                    self.rest.next();
                    let lookaround = ["?=", "?!", "?<=", "?<!"].iter().any(|prefix| self.eat_str(prefix));
                    if !lookaround && self.rest.peek() == Some(&'?') && !self.group_prefix() {
                        return Err(Unsupported);
                    }
                    let inner = self.alternatives(true)?;
                    // A lookaround may be negated, and `*`, `?` or `{` may allow no repetition.
                    if !lookaround && !matches!(self.rest.peek(), Some('*' | '?' | '{')) {
                        best.offer(inner);
                    }
                }
                '[' => {
                    best.end_run(&mut run);
                    self.rest.next();
                    self.class()?;
                }
                '*' | '?' | '+' => {
                    self.rest.next();
                    if character != '+' {
                        // The repeated character may be absent.
                        run.pop();
                    }
                    best.end_run(&mut run);
                    self.after_repeat()?;
                }
                '{' if self.counted_repeat() => {
                    run.pop();
                    best.end_run(&mut run);
                    self.after_repeat()?;
                }
                '.' | '^' | '$' => {
                    self.rest.next();
                    best.end_run(&mut run);
                }
                '\\' => {
                    self.rest.next();
                    match self.rest.next() {
                        Some('b' | 'B') if self.rest.peek() == Some(&'{') => return Err(Unsupported),
                        // Escapes that never stand for visible text; `\<` and `\>` are word edges in Rust.
                        Some(
                            'd' | 'D' | 'w' | 'W' | 's' | 'S' | 'b' | 'B' | 'n' | 'r' | 't' | 'v' | 'f' | '<' | '>',
                        ) => best.end_run(&mut run),
                        Some(escaped) if escaped == ' ' || escaped.is_ascii_punctuation() => run.push(escaped),
                        _ => return Err(Unsupported),
                    }
                }
                literal => {
                    self.rest.next();
                    // U+FFFD and control characters do not survive a byte-for-byte comparison with
                    // undecoded text.
                    if matches!(literal, '\u{20}'..='\u{7e}' | '\u{a0}'..='\u{fffc}') {
                        run.push(literal);
                    } else {
                        best.end_run(&mut run);
                    }
                }
            }
        }
        best.end_run(&mut run);
        Ok(best.literals)
    }

    /// `?:`, `?<name>` or `?P<name>`.
    fn group_prefix(&mut self) -> bool {
        if self.eat_str("?:") {
            return true;
        }
        if !self.eat_str("?<") && !self.eat_str("?P<") {
            return false;
        }
        let mut length = 0;
        while self.rest.next_if(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$')).is_some() {
            length += 1;
        }
        length > 0 && self.eat('>')
    }

    /// The rest of a class. `[]`, `[^]`, `[[:name:]]` and nested classes read differently between dialects.
    fn class(&mut self) -> Result<(), Unsupported> {
        self.eat('^');
        if self.rest.peek() == Some(&']') {
            return Err(Unsupported);
        }
        loop {
            match self.rest.next() {
                Some(']') => return Ok(()),
                Some('\\') => {
                    self.rest.next();
                }
                None | Some('[') => return Err(Unsupported),
                Some(_) => {}
            }
        }
    }

    /// Consumes `{2}`, `{2,}` or `{2,3}`; anything else leaves the brace as text.
    fn counted_repeat(&mut self) -> bool {
        let mut ahead = self.rest.clone();
        ahead.next();
        while ahead.next_if(|c| c.is_ascii_digit() || *c == ',').is_some() {}
        if ahead.next() != Some('}') {
            return false;
        }
        self.rest = ahead;
        true
    }

    /// A lazy or possessive mark may follow a repeat. Another repeat may allow none of it.
    fn after_repeat(&mut self) -> Result<(), Unsupported> {
        if !self.eat('?') {
            self.eat('+');
        }
        if matches!(self.rest.peek(), Some('*' | '?' | '+' | '{')) {
            return Err(Unsupported);
        }
        Ok(())
    }
}

#[derive(Default)]
struct Best {
    literals: Option<Vec<String>>,
}

impl Best {
    fn offer(&mut self, literals: Option<Vec<String>>) {
        let shortest = |literals: &[String]| literals.iter().map(|literal| literal.chars().count()).min().unwrap_or(0);
        let Some(literals) = literals.filter(|literals| !literals.is_empty()) else { return };
        if self.literals.as_ref().is_none_or(|best| shortest(&literals) > shortest(best)) {
            self.literals = Some(literals);
        }
    }

    fn end_run(&mut self, run: &mut String) {
        if !run.is_empty() {
            self.offer(Some(vec![std::mem::take(run)]));
        }
    }
}

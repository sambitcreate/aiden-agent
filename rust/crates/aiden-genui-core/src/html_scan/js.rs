//! The script half of the admission scan (`main/services/generative-ui-html-scan.ts`, "JavaScript"):
//! a linear lexer that reads ambiguous places both ways, and the sink rules that find a
//! javascript:/data:text/html URL sent to a navigation or URL sink, or unsafe markup written
//! through an HTML sink. Ported line for line; indices count characters (TS counts UTF-16 code
//! units, which only differs for characters outside the Basic Multilingual Plane, which TS's
//! lexer never reads as identifier characters either).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::{
    HtmlFindings, MAX_NESTED_HTML_DEPTH, XML_DECLARATIONS_LIMIT, XML_HTML_TEXT_LIMIT, XML_MARKUP_IN_DECLARATION_LIMIT,
    nested_html_limit, scan_html_string,
};

// --- character classes -------------------------------------------------------------------

/// JavaScript's `\s` (WhiteSpace and LineTerminator).
pub(crate) fn js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

fn line_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// `[\p{ID_Start}$_]` tested on one UTF-16 code unit: a character outside the BMP is a
/// surrogate there and never matches.
fn identifier_start(c: char) -> bool {
    c == '$' || c == '_' || ((c as u32) <= 0xFFFF && unicode_id_start::is_id_start(c))
}

/// `[\p{ID_Continue}$_‌‍]` on one UTF-16 code unit.
fn identifier_part(c: char) -> bool {
    c == '$'
        || c == '_'
        || c == '\u{200C}'
        || c == '\u{200D}'
        || ((c as u32) <= 0xFFFF && unicode_id_start::is_id_continue(c))
}

fn slice(code: &[char], from: usize, to: usize) -> String {
    let to = to.min(code.len());
    if from >= to { String::new() } else { code[from..to].iter().collect() }
}

fn starts_with(code: &[char], at: usize, text: &str) -> bool {
    text.chars().enumerate().all(|(offset, expected)| code.get(at + offset) == Some(&expected))
}

// --- tokens -------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Name,
    Punct,
    Str,
    Template,
    Other,
}

#[derive(Debug, Clone)]
pub(crate) struct JsToken {
    pub kind: Kind,
    pub text: String,
    pub start: usize,
    pub end: usize,
    /// A string's cooked value, or a template's text up to its first `${`.
    pub value: Option<String>,
    /// A template's text parts, joined.
    pub parts: Option<String>,
    pub substituted: bool,
    pub closes_head: bool,
    pub closes_template: bool,
    pub postfix: bool,
    pub line_before: bool,
}

impl JsToken {
    fn new(kind: Kind, text: impl Into<String>, start: usize, end: usize) -> Self {
        Self {
            kind,
            text: text.into(),
            start,
            end,
            value: None,
            parts: None,
            substituted: false,
            closes_head: false,
            closes_template: false,
            postfix: false,
            line_before: false,
        }
    }
}

type Tok = Rc<RefCell<JsToken>>;

fn tok(token: JsToken) -> Tok {
    Rc::new(RefCell::new(token))
}

const PUNCTUATORS: [&str; 32] = [
    ">>>=", "...", "===", "!==", "**=", "<<=", ">>=", ">>>", "&&=", "||=", "??=", "=>", "==", "!=", "<=", ">=", "&&",
    "||", "??", "?.", "++", "--", "+=", "-=", "*=", "%=", "&=", "|=", "^=", "**", "<<", ">>",
];

const REGEX_AFTER_KEYWORDS: [&str; 13] = [
    "return",
    "typeof",
    "case",
    "do",
    "else",
    "in",
    "instanceof",
    "new",
    "delete",
    "void",
    "throw",
    "extends",
    "default",
];
const CONTEXTUAL_KEYWORDS: [&str; 3] = ["yield", "await", "of"];
const HEAD_KEYWORDS: [&str; 4] = ["if", "while", "for", "with"];
const OPERATOR_WORDS: [&str; 3] = ["in", "instanceof", "of"];

fn regex_after_keyword(text: &str) -> bool {
    REGEX_AFTER_KEYWORDS.contains(&text)
}

fn contextual_keyword(text: &str) -> bool {
    CONTEXTUAL_KEYWORDS.contains(&text)
}

/// Reads one escape at `at` (just past the backslash); returns the cooked text and the index after it.
pub(crate) fn read_escape(code: &[char], at: usize) -> (String, usize) {
    let Some(&c) = code.get(at) else { return (String::new(), at) };
    if c == '\r' {
        return (String::new(), if code.get(at + 1) == Some(&'\n') { at + 2 } else { at + 1 });
    }
    if c == '\n' || c == '\u{2028}' || c == '\u{2029}' {
        return (String::new(), at + 1);
    }
    if c == 'x' {
        let hex: String = code.iter().skip(at + 1).take(2).collect();
        if hex.chars().count() == 2
            && hex.chars().all(|d| d.is_ascii_hexdigit())
            && let Ok(value) = u32::from_str_radix(&hex, 16)
        {
            return (char::from_u32(value).map(String::from).unwrap_or_default(), at + 3);
        }
    }
    if c == 'u'
        && let Some(unicode) = read_unicode_escape(code, at + 1)
    {
        return unicode;
    }
    if ('0'..='7').contains(&c) {
        let max = if c <= '3' { 3 } else { 2 };
        let mut end = at;
        while end < code.len() && end - at < max && ('0'..='7').contains(&code[end]) {
            end += 1;
        }
        let digits: String = code[at..end].iter().collect();
        let value = u32::from_str_radix(&digits, 8).unwrap_or(0);
        return (char::from_u32(value).map(String::from).unwrap_or_default(), end);
    }
    let cooked = match c {
        'n' => '\n',
        't' => '\t',
        'r' => '\r',
        'b' => '\u{08}',
        'f' => '\u{0C}',
        'v' => '\u{0B}',
        other => other,
    };
    (cooked.to_string(), at + 1)
}

/// Reads a `\u` escape's digits at `at` (just past the `u`).
pub(crate) fn read_unicode_escape(code: &[char], at: usize) -> Option<(String, usize)> {
    if code.get(at) == Some(&'{') {
        let mut index = at + 1;
        while code.get(index) == Some(&'0') {
            index += 1;
        }
        let digits_start = index;
        while index < code.len() && code[index].is_ascii_hexdigit() && index - digits_start < 6 {
            index += 1;
        }
        let digits = index - digits_start;
        // `0*([0-9a-f]{1,6})`: at least one digit; the zeros may be that digit.
        let (digits_text, ok) = if digits == 0 {
            if index > at + 1 { ("0".to_owned(), true) } else { (String::new(), false) }
        } else {
            (code[digits_start..index].iter().collect::<String>(), true)
        };
        if !ok || code.get(index) != Some(&'}') {
            return None;
        }
        let point = u32::from_str_radix(&digits_text, 16).ok()?;
        let text =
            if point <= 0x10FFFF { char::from_u32(point).map(String::from).unwrap_or_default() } else { String::new() };
        return Some((text, index + 1));
    }
    if at + 4 <= code.len() && code[at..at + 4].iter().all(|d| d.is_ascii_hexdigit()) {
        let digits: String = code[at..at + 4].iter().collect();
        let value = u32::from_str_radix(&digits, 16).ok()?;
        return Some((char::from_u32(value).map(String::from).unwrap_or_default(), at + 4));
    }
    None
}

// --- persistent stacks ------------------------------------------------------------------------

struct StackNode<T> {
    top: T,
    below: Stack<T>,
}

type Stack<T> = Option<Rc<StackNode<T>>>;

fn push_stack<T>(below: &Stack<T>, top: T) -> Stack<T> {
    Some(Rc::new(StackNode { top, below: below.clone() }))
}

fn same_stack<T>(a: &Stack<T>, b: &Stack<T>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Rc::ptr_eq(a, b),
        _ => false,
    }
}

#[derive(Clone)]
struct LexState {
    at: usize,
    braces: Stack<Option<Tok>>,
    parens: Stack<bool>,
    tail: Vec<Tok>,
    line_break: bool,
}

#[derive(Clone)]
struct LexFork {
    state: LexState,
    token_index: usize,
}

fn is_operand_end(token: Option<&JsToken>) -> bool {
    let Some(token) = token else { return false };
    match token.kind {
        Kind::Name => !regex_after_keyword(&token.text),
        Kind::Punct => token.text == ")" || token.text == "]" || token.closes_template,
        _ => true,
    }
}

fn ends_operand(token: Option<&JsToken>) -> bool {
    is_operand_end(token) && !token.is_some_and(|t| t.kind == Kind::Name && t.text == "await")
}

struct JsLexer<'a> {
    code: &'a [char],
    flip_at: Option<usize>,
    tokens: Vec<Tok>,
    forks: Vec<LexFork>,
    braces_at: Vec<Stack<Option<Tok>>>,
    parens_at: Vec<Stack<bool>>,
    line_break_at: Vec<bool>,
    step_at: Vec<bool>,
    at: usize,
    braces: Stack<Option<Tok>>,
    parens: Stack<bool>,
    tail: Vec<Tok>,
    line_break: bool,
}

impl<'a> JsLexer<'a> {
    fn new(code: &'a [char], state: &LexState, flip_at: Option<usize>) -> Self {
        Self {
            code,
            flip_at,
            tokens: Vec::new(),
            forks: Vec::new(),
            braces_at: Vec::new(),
            parens_at: Vec::new(),
            line_break_at: Vec::new(),
            step_at: Vec::new(),
            at: state.at,
            braces: state.braces.clone(),
            parens: state.parens.clone(),
            tail: state.tail.clone(),
            line_break: state.line_break,
        }
    }

    fn first(&self) -> bool {
        self.flip_at.is_none()
    }

    fn state(&self) -> LexState {
        LexState {
            at: self.at,
            braces: self.braces.clone(),
            parens: self.parens.clone(),
            tail: self.tail.clone(),
            line_break: self.line_break,
        }
    }

    fn choose(&mut self, likelier: bool) -> bool {
        if Some(self.at) == self.flip_at {
            return !likelier;
        }
        if self.first() {
            self.forks.push(LexFork { state: self.state(), token_index: self.tokens.len() });
        }
        likelier
    }

    fn push(&mut self, token: Tok) {
        if self.line_break {
            token.borrow_mut().line_before = true;
        }
        self.tokens.push(token.clone());
        self.tail.push(token);
        if self.tail.len() > 3 {
            self.tail.remove(0);
        }
        self.line_break = false;
    }

    fn run(&mut self) {
        while self.skip_trivia() {
            let index = self.tokens.len();
            set_at(&mut self.braces_at, index, self.braces.clone());
            set_at(&mut self.parens_at, index, self.parens.clone());
            set_at(&mut self.line_break_at, index, self.line_break);
            set_at(&mut self.step_at, index, true);
            self.step();
        }
    }

    fn skip_trivia(&mut self) -> bool {
        let code = self.code;
        while self.at < code.len() {
            let c = code[self.at];
            if js_space(c) {
                if line_break(c) {
                    self.line_break = true;
                }
                self.at += 1;
                continue;
            }
            let line_comment = (c == '/' && code.get(self.at + 1) == Some(&'/'))
                || (c == '<' && starts_with(code, self.at, "<!--") && self.choose(true))
                || (c == '-'
                    && starts_with(code, self.at, "-->")
                    && (self.line_break || self.tail.is_empty())
                    && self.choose(true));
            if line_comment {
                while self.at < code.len() && !line_break(code[self.at]) {
                    self.at += 1;
                }
                continue;
            }
            if c == '/' && code.get(self.at + 1) == Some(&'*') {
                let mut end = code.len();
                let mut index = self.at + 2;
                while index + 1 < code.len() {
                    if code[index] == '*' && code[index + 1] == '/' {
                        end = index + 2;
                        break;
                    }
                    index += 1;
                }
                if code[self.at..end].iter().any(|&c| line_break(c)) {
                    self.line_break = true;
                }
                self.at = end;
                continue;
            }
            return true;
        }
        false
    }

    fn regex_allowed(&mut self) -> bool {
        let n = self.tail.len();
        let Some(previous) = self.tail.last().cloned() else { return true };
        let before = if n >= 2 { Some(self.tail[n - 2].clone()) } else { None };
        let previous = previous.borrow().clone();
        if previous.kind == Kind::Name {
            if let Some(before) = before {
                let before = before.borrow();
                if before.kind == Kind::Punct && (before.text == "." || before.text == "?.") {
                    return false;
                }
            }
            if regex_after_keyword(&previous.text) {
                return true;
            }
            return if contextual_keyword(&previous.text) { self.choose(true) } else { false };
        }
        if previous.kind != Kind::Punct {
            return false;
        }
        match previous.text.as_str() {
            ")" => previous.closes_head || self.choose(false),
            "]" => false,
            "}" => {
                if previous.closes_template {
                    false
                } else {
                    self.choose(true)
                }
            }
            "++" | "--" => self.choose(!previous.postfix),
            _ => true,
        }
    }

    /// Reads template text from `at` into `token`; returns the index after it.
    fn read_template(&mut self, token: &Tok, mut at: usize) -> usize {
        let code = self.code;
        let mut text = String::new();
        while at < code.len() {
            let c = code[at];
            if c == '`' {
                let mut t = token.borrow_mut();
                t.parts = Some(t.parts.clone().unwrap_or_default() + &text);
                if !t.substituted {
                    t.value = Some(t.value.clone().unwrap_or_default() + &text);
                }
                t.end = at + 1;
                return at + 1;
            }
            if c == '$' && code.get(at + 1) == Some(&'{') {
                {
                    let mut t = token.borrow_mut();
                    t.parts = Some(t.parts.clone().unwrap_or_default() + &text);
                    if !t.substituted {
                        t.value = Some(t.value.clone().unwrap_or_default() + &text);
                    }
                    t.substituted = true;
                    t.end = at + 2;
                }
                self.braces = push_stack(&self.braces, Some(token.clone()));
                return at + 2;
            }
            if c == '\\' {
                let (cooked, next) = read_escape(code, at + 1);
                text.push_str(&cooked);
                at = next;
                continue;
            }
            text.push(c);
            at += 1;
        }
        let mut t = token.borrow_mut();
        t.parts = Some(t.parts.clone().unwrap_or_default() + &text);
        if !t.substituted {
            t.value = Some(t.value.clone().unwrap_or_default() + &text);
        }
        t.end = code.len();
        code.len()
    }

    fn top_is(&self, token: &Tok) -> bool {
        self.braces.as_ref().and_then(|node| node.top.as_ref()).is_some_and(|top| Rc::ptr_eq(top, token))
    }

    fn step(&mut self) {
        let code = self.code;
        let c = code[self.at];
        let start = self.at;
        if c == '/' {
            if self.regex_allowed() {
                let mut at = self.at + 1;
                let mut in_class = false;
                while at < code.len() && !line_break(code[at]) {
                    let next = code[at];
                    if next == '\\' {
                        at += 2;
                    } else {
                        at += 1;
                        if next == '[' {
                            in_class = true;
                        } else if next == ']' {
                            in_class = false;
                        } else if next == '/' && !in_class {
                            break;
                        }
                    }
                }
                let mut at = at.min(code.len());
                while at < code.len() && identifier_part(code[at]) {
                    at += 1;
                }
                self.at = at;
                self.push(tok(JsToken::new(Kind::Other, "regex", start, at)));
                return;
            }
            let text = if code.get(self.at + 1) == Some(&'=') { "/=" } else { "/" };
            self.at += text.len();
            self.push(tok(JsToken::new(Kind::Punct, text, start, self.at)));
            return;
        }
        if c == '"' || c == '\'' {
            let mut at = self.at + 1;
            let mut value = String::new();
            while at < code.len() && code[at] != c && code[at] != '\n' && code[at] != '\r' {
                if code[at] == '\\' {
                    let (cooked, next) = read_escape(code, at + 1);
                    value.push_str(&cooked);
                    at = next;
                } else {
                    value.push(code[at]);
                    at += 1;
                }
            }
            if code.get(at) == Some(&c) {
                at += 1;
            }
            let at = at.min(code.len());
            self.at = at;
            let mut token = JsToken::new(Kind::Str, slice(code, start, at), start, at);
            token.value = Some(value);
            self.push(tok(token));
            return;
        }
        if c == '`' {
            let mut token = JsToken::new(Kind::Template, "`", start, start + 1);
            token.value = Some(String::new());
            token.parts = Some(String::new());
            let token = tok(token);
            self.push(token.clone());
            self.at = self.read_template(&token, self.at + 1);
            let (substituted, end) = {
                let t = token.borrow();
                (t.substituted, t.end)
            };
            if substituted && self.top_is(&token) {
                self.push(tok(JsToken::new(Kind::Punct, "${", end - 2, end)));
            }
            return;
        }
        if c == '}'
            && let Some(node) = self.braces.clone()
            && let Some(top) = node.top.clone()
        {
            // The other reading copies a template it resumes, so the first reading's tokens stay as they are.
            let template = if self.first() { top } else { tok(top.borrow().clone()) };
            self.braces = node.below.clone();
            let close = tok(JsToken::new(Kind::Punct, "}", start, start + 1));
            self.push(close.clone());
            let below = self.braces.clone();
            self.at = self.read_template(&template, self.at + 1);
            if !same_stack(&self.braces, &below) {
                let end = template.borrow().end;
                self.push(tok(JsToken::new(Kind::Punct, "${", end - 2, end)));
            } else {
                close.borrow_mut().closes_template = true;
            }
            return;
        }
        let private_name = c == '#'
            && (code.get(self.at + 1).is_some_and(|&n| identifier_start(n)) || code.get(self.at + 1) == Some(&'\\'));
        if identifier_start(c) || c == '\\' || private_name {
            let mut at = self.at;
            let mut text = String::new();
            while at < code.len() && (at == self.at || identifier_part(code[at]) || code[at] == '\\') {
                if code[at] == '\\' {
                    let unicode = if code.get(at + 1) == Some(&'u') { read_unicode_escape(code, at + 2) } else { None };
                    if let Some((cooked, next)) = unicode {
                        text.push_str(&cooked);
                        at = next;
                        continue;
                    }
                }
                text.push(code[at]);
                at += 1;
            }
            self.at = at;
            self.push(tok(JsToken::new(Kind::Name, text, start, at)));
            return;
        }
        if c.is_ascii_digit() || (c == '.' && code.get(self.at + 1).is_some_and(char::is_ascii_digit)) {
            let mut at = self.at + 1;
            while at < code.len() && (code[at].is_ascii_alphanumeric() || code[at] == '_' || code[at] == '.') {
                at += 1;
            }
            self.at = at;
            self.push(tok(JsToken::new(Kind::Other, slice(code, start, at), start, at)));
            return;
        }
        let punctuator = PUNCTUATORS
            .iter()
            .find(|candidate| starts_with(code, self.at, candidate))
            .map(|p| (*p).to_owned())
            .unwrap_or_else(|| c.to_string());
        self.at += punctuator.chars().count();
        let mut token = JsToken::new(Kind::Punct, punctuator.clone(), start, self.at);
        match punctuator.as_str() {
            "{" => self.braces = push_stack(&self.braces, None),
            "}" => self.braces = self.braces.as_ref().and_then(|node| node.below.clone()),
            "++" | "--" => {
                let last = self.tail.last().map(|t| t.borrow().clone());
                token.postfix = !self.line_break && is_operand_end(last.as_ref());
            }
            "(" => {
                let tail: Vec<JsToken> = self.tail.iter().map(|t| t.borrow().clone()).collect();
                let n = tail.len();
                let follows_dot = |offset: usize| {
                    n >= offset && {
                        let previous = &tail[n - offset];
                        previous.kind == Kind::Punct && (previous.text == "." || previous.text == "?.")
                    }
                };
                let last = if n >= 1 { Some(&tail[n - 1]) } else { None };
                let before = if n >= 2 { Some(&tail[n - 2]) } else { None };
                let head = last.is_some_and(|last| {
                    last.kind == Kind::Name
                        && ((HEAD_KEYWORDS.contains(&last.text.as_str()) && !follows_dot(2))
                            || (last.text == "await"
                                && before.is_some_and(|b| b.kind == Kind::Name && b.text == "for")
                                && !follows_dot(3)))
                });
                self.parens = push_stack(&self.parens, head);
            }
            ")" => {
                if self.parens.as_ref().is_some_and(|node| node.top) {
                    token.closes_head = true;
                }
                self.parens = self.parens.as_ref().and_then(|node| node.below.clone());
            }
            _ => {}
        }
        self.push(tok(token));
    }
}

fn set_at<T: Clone + Default>(list: &mut Vec<T>, index: usize, value: T) {
    if list.len() <= index {
        list.resize(index + 1, T::default());
    }
    list[index] = value;
}

fn token_index_at(tokens: &[Tok], at: usize) -> usize {
    let (mut low, mut high) = (0, tokens.len());
    while low < high {
        let middle = (low + high) >> 1;
        if tokens[middle].borrow().start < at {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low
}

struct OtherReading {
    tokens: Vec<Tok>,
    resume: usize,
    cost: i64,
    dead: bool,
}

fn read_other_way(code: &[char], first: &JsLexer<'_>, fork: &LexFork, budget: i64) -> OtherReading {
    let from = fork.state.at;
    let mut other = JsLexer::new(code, &fork.state, Some(from));
    while other.skip_trivia() {
        if other.tokens.len() == 1 && !other.line_break {
            let first_token = other.tokens[0].borrow().clone();
            if first_token.start == from && first_token.text == "regex" {
                let c = code[other.at];
                let word = if identifier_start(c) {
                    let mut end = other.at;
                    while end < code.len()
                        && end < other.at + 16
                        && (unicode_id_start::is_id_continue(code[end])
                            || code[end] == '$'
                            || code[end] == '\u{200C}'
                            || code[end] == '\u{200D}')
                    {
                        end += 1;
                    }
                    Some(slice(code, other.at, end))
                } else {
                    None
                };
                if word.as_deref().is_some_and(|word| !OPERATOR_WORDS.contains(&word))
                    || c.is_ascii_digit()
                    || c == '"'
                    || c == '\''
                {
                    return OtherReading {
                        tokens: Vec::new(),
                        resume: fork.token_index,
                        cost: (other.at - from + 1) as i64,
                        dead: true,
                    };
                }
            }
        }
        if other.at > from {
            let index = token_index_at(&first.tokens, other.at);
            let cost = (other.at - from + other.tokens.len()) as i64;
            if let Some(token) = first.tokens.get(index)
                && token.borrow().start == other.at
                && first.step_at.get(index).copied().unwrap_or(false)
                && first.braces_at.get(index).is_some_and(|b| same_stack(b, &other.braces))
                && first.parens_at.get(index).is_some_and(|p| same_stack(p, &other.parens))
                && first.line_break_at.get(index).copied() == Some(other.line_break)
                && same_tail(&first.tokens, index, &other.tail)
            {
                return OtherReading { tokens: other.tokens, resume: index, cost, dead: false };
            }
            if cost > budget {
                return OtherReading { tokens: other.tokens, resume: index, cost, dead: false };
            }
        }
        other.step();
    }
    let cost = (other.at - from + other.tokens.len()) as i64;
    OtherReading { tokens: other.tokens, resume: first.tokens.len(), cost, dead: false }
}

fn same_tail(tokens: &[Tok], index: usize, tail: &[Tok]) -> bool {
    let count = index.min(3);
    if tail.len() != count {
        return false;
    }
    for offset in 1..=count {
        let a = tokens[index - offset].borrow();
        let b = tail[tail.len() - offset].borrow();
        if a.start != b.start || a.end != b.end || a.text != b.text {
            return false;
        }
    }
    true
}

// --- sinks ------------------------------------------------------------------------------------

const URL_PROPERTIES: [&str; 4] = ["href", "src", "action", "formAction"];
const HTML_PROPERTIES: [&str; 3] = ["innerHTML", "outerHTML", "srcdoc"];
const ATTRIBUTE_NODE_VALUES: [&str; 3] = ["value", "nodeValue", "textContent"];
const ASSIGNMENTS: [&str; 5] = ["=", "+=", "||=", "&&=", "??="];
const PARSE_TYPE_LOOKAHEAD: usize = 4_096;
const LITERAL_ARGUMENTS: i64 = 2;
const MATCH_LOOKBEHIND: usize = 64;
const FORK_LEAD_TOKENS: usize = 8;
const FORK_TRAIL_TOKENS: usize = 8;
const FORK_BUDGET_PER_CHARACTER: i64 = 8;
const FORK_BUDGET_FLOOR: i64 = 65_536;
const URL_PREFIX_LENGTH: usize = 64;
const URL_PIECE_GAP: usize = 16;

/// `HTML_CALLS`: the argument an HTML-writing call reads markup from (`None` = any).
fn html_call(name: &str) -> Option<Option<i64>> {
    match name {
        "insertAdjacentHTML" => Some(Some(1)),
        "write" | "writeln" => Some(None),
        "setHTMLUnsafe" | "createContextualFragment" | "parseHTMLUnsafe" => Some(Some(0)),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SinkKind {
    Url,
    Html,
    Handler,
    Xml,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct SinkSet {
    url: Option<usize>,
    html: Option<usize>,
    handler: Option<usize>,
    xml: Option<usize>,
}

impl SinkSet {
    fn one(kind: SinkKind, start: usize) -> Self {
        let mut set = Self::default();
        set.set(kind, start);
        set
    }

    fn get(&self, kind: SinkKind) -> Option<usize> {
        match kind {
            SinkKind::Url => self.url,
            SinkKind::Html => self.html,
            SinkKind::Handler => self.handler,
            SinkKind::Xml => self.xml,
        }
    }

    fn set(&mut self, kind: SinkKind, value: usize) {
        match kind {
            SinkKind::Url => self.url = Some(value),
            SinkKind::Html => self.html = Some(value),
            SinkKind::Handler => self.handler = Some(value),
            SinkKind::Xml => self.xml = Some(value),
        }
    }

    fn without_url(self) -> Option<Self> {
        let set = Self { url: None, ..self };
        if set == Self::default() { None } else { Some(set) }
    }
}

const SINK_KINDS: [SinkKind; 4] = [SinkKind::Url, SinkKind::Html, SinkKind::Handler, SinkKind::Xml];

fn join_sinks(sets: &[Option<SinkSet>]) -> Option<SinkSet> {
    let mut joined: Option<SinkSet> = None;
    for set in sets.iter().flatten() {
        for kind in SINK_KINDS {
            if let Some(value) = set.get(kind)
                && joined.is_none_or(|j| j.get(kind).is_none())
            {
                joined.get_or_insert_with(SinkSet::default).set(kind, value);
            }
        }
    }
    joined
}

fn attribute_sink(name: Option<&str>) -> Option<SinkKind> {
    let lower = name?.to_lowercase();
    if super::URL_ATTRIBUTES.contains(&lower.as_str()) {
        return Some(SinkKind::Url);
    }
    if lower == "srcdoc" {
        return Some(SinkKind::Html);
    }
    lower.starts_with("on").then_some(SinkKind::Handler)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParseAs {
    Html,
    Xml,
    Any,
    None,
}

#[derive(Debug, Clone, PartialEq, Default)]
struct CallFrame {
    call: bool,
    callee: Option<String>,
    receiver: Option<String>,
    start: usize,
    argument: i64,
    shift: Option<i64>,
    spread: bool,
    assign_to: Option<SinkKind>,
    literals: Vec<Option<String>>,
    parse_as: Option<ParseAs>,
    deferred: Option<String>,
    sinks: Option<SinkSet>,
    outer: Option<SinkSet>,
    root: bool,
    url_target: Option<usize>,
}

fn root_frame() -> CallFrame {
    CallFrame { root: true, ..CallFrame::default() }
}

fn is_literal(token: Option<&JsToken>) -> bool {
    token.is_some_and(|t| t.kind == Kind::Str || t.kind == Kind::Template)
}

fn is_dot(token: Option<&JsToken>) -> bool {
    token.is_some_and(|t| t.kind == Kind::Punct && (t.text == "." || t.text == "?."))
}

fn is_punct(token: Option<&JsToken>, text: &str) -> bool {
    token.is_some_and(|t| t.kind == Kind::Punct && t.text == text)
}

fn is_name(token: Option<&JsToken>, text: &str) -> bool {
    token.is_some_and(|t| t.kind == Kind::Name && t.text == text)
}

/// Tokens as plain values, for the sink rules (which never mutate them).
struct Toks(Vec<JsToken>);

impl Toks {
    fn at(&self, index: i64) -> Option<&JsToken> {
        if index < 0 { None } else { self.0.get(index as usize) }
    }

    fn len(&self) -> i64 {
        self.0.len() as i64
    }
}

struct Member {
    name: String,
    start: usize,
    object: Option<i64>,
}

fn member_at(tokens: &Toks, at: i64) -> Option<Member> {
    let last = tokens.at(at);
    if let Some(last) = last
        && last.kind == Kind::Name
    {
        return Some(Member {
            name: last.text.clone(),
            start: last.start,
            object: is_dot(tokens.at(at - 1)).then_some(at - 2),
        });
    }
    if is_punct(last, "]") && is_literal(tokens.at(at - 1)) && is_punct(tokens.at(at - 2), "[") {
        let object = if is_punct(tokens.at(at - 3), "?.") { at - 4 } else { at - 3 };
        let before = tokens.at(object);
        let read = before.is_some() && is_operand_end(before);
        let start = match before {
            Some(b) if b.kind == Kind::Name => b.start,
            _ => tokens.at(at - 2).map_or(0, |t| t.start),
        };
        return Some(Member {
            name: tokens.at(at - 1).and_then(|t| t.value.clone()).unwrap_or_default(),
            start,
            object: read.then_some(object),
        });
    }
    None
}

fn opening_paren(tokens: &Toks, at: i64) -> Option<i64> {
    let mut depth = 0;
    let lowest = (at - MATCH_LOOKBEHIND as i64).max(0);
    let mut index = at - 1;
    while index >= lowest {
        let token = tokens.at(index)?;
        if token.kind == Kind::Punct {
            let text = token.text.as_str();
            if text == ")" || text == "]" || (text == "}" && !token.closes_template) {
                depth += 1;
            } else if matches!(text, "(" | "[" | "{" | "${") {
                if depth == 0 {
                    return (text == "(").then_some(index);
                }
                depth -= 1;
            }
        }
        index -= 1;
    }
    None
}

fn holds_comma(tokens: &Toks, open: i64, close: i64) -> bool {
    let mut depth = 0;
    for index in open + 1..close {
        let Some(token) = tokens.at(index) else { continue };
        if token.kind != Kind::Punct {
            continue;
        }
        match token.text.as_str() {
            "(" | "[" | "{" | "${" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            "," if depth == 0 => return true,
            _ => {}
        }
    }
    false
}

fn is_sink_function(name: &str) -> bool {
    matches!(
        name,
        "setAttribute"
            | "setAttributeNS"
            | "open"
            | "assign"
            | "replace"
            | "navigate"
            | "execCommand"
            | "parseFromString"
    ) || html_call(name).is_some()
}

#[derive(Debug, Clone)]
struct Callee {
    callee: String,
    receiver: Option<String>,
    start: usize,
    shift: Option<i64>,
}

fn callee_before(tokens: &Toks, at: i64, hops: u32) -> Option<Callee> {
    let index = if is_punct(tokens.at(at), "?.") { at - 1 } else { at };
    let last = tokens.at(index);
    if is_punct(last, ")") {
        if last.is_some_and(|l| l.closes_head) || hops >= 2 {
            return None;
        }
        let open = opening_paren(tokens, index)?;
        let bound = member_at(tokens, open - 1);
        if let Some(bound) = &bound
            && bound.name == "bind"
            && let Some(object) = bound.object
        {
            return if holds_comma(tokens, open, index) { None } else { callee_before(tokens, object, hops + 1) };
        }
        if is_operand_end(tokens.at(open - 1)) {
            return None;
        }
        return callee_before(tokens, index - 1, hops + 1);
    }
    if let Some(last) = last
        && last.kind == Kind::Name
        && !is_dot(tokens.at(index - 1))
        && (regex_after_keyword(&last.text) || contextual_keyword(&last.text))
    {
        return None;
    }
    let member = member_at(tokens, index)?;
    let object = member.object.and_then(|o| tokens.at(o));
    let named = Callee {
        callee: member.name.clone(),
        receiver: object.filter(|o| o.kind == Kind::Name).map(|o| o.text.clone()),
        start: member.start,
        shift: None,
    };
    if member.name == "call"
        && let Some(object) = member.object
        && hops < 2
        && let Some(target) = callee_before(tokens, object, hops + 1)
        && is_sink_function(&target.callee)
    {
        let shift = target.shift.unwrap_or(0) + 1;
        return Some(Callee { shift: Some(shift), ..target });
    }
    Some(named)
}

fn parse_from_string_type(tokens: &Toks, open: i64, skip: i64) -> ParseAs {
    let mut depth = 0;
    let mut commas = 0;
    let last = tokens.len().min(open + PARSE_TYPE_LOOKAHEAD as i64);
    let mut index = open + 1;
    while index < last {
        let Some(token) = tokens.at(index) else { break };
        if token.kind == Kind::Punct {
            let text = token.text.as_str();
            if text == "..." && depth == 0 {
                return ParseAs::Any;
            }
            if matches!(text, "(" | "[" | "{" | "${") {
                depth += 1;
            } else if matches!(text, ")" | "]" | "}") {
                if depth == 0 {
                    return ParseAs::None;
                }
                depth -= 1;
            } else if text == "," && depth == 0 {
                if commas < skip {
                    commas += 1;
                    index += 1;
                    continue;
                }
                let ty = tokens.at(index + 1);
                if is_punct(ty, ")") {
                    return ParseAs::None;
                }
                let after = tokens.at(index + 2);
                if !is_literal(ty)
                    || ty.is_some_and(|t| t.substituted)
                    || !(is_punct(after, ")") || is_punct(after, ","))
                {
                    return ParseAs::Any;
                }
                let value = ty.and_then(|t| t.value.clone()).unwrap_or_default();
                return match value.as_str() {
                    "text/html" => ParseAs::Html,
                    "application/xhtml+xml" | "image/svg+xml" | "text/xml" | "application/xml" => ParseAs::Xml,
                    _ => ParseAs::None,
                };
            }
        }
        index += 1;
    }
    ParseAs::Any
}

fn argument_of(argument: i64, shift: Option<i64>) -> i64 {
    argument - shift.unwrap_or(0)
}

#[allow(clippy::too_many_arguments)]
fn argument_sinks(
    callee: Option<&str>,
    receiver: Option<&str>,
    start: usize,
    argument: i64,
    shift: Option<i64>,
    literals: &[Option<String>],
    parse_as: Option<ParseAs>,
) -> Option<SinkSet> {
    let argument = argument_of(argument, shift);
    let callee = callee?;
    if argument < 0 {
        return None;
    }
    let literal = |index: usize| literals.get(index).and_then(|l| l.as_deref());
    if callee == "setAttribute" || callee == "setAttributeNS" {
        let name_argument = if callee == "setAttributeNS" { 1 } else { 0 };
        let kind = if argument == name_argument + 1 { attribute_sink(literal(name_argument as usize)) } else { None };
        return kind.map(|kind| SinkSet::one(kind, start));
    }
    if (callee == "open" || callee == "assign") && argument == 0 {
        return Some(SinkSet::one(SinkKind::Url, start));
    }
    if callee == "replace" && argument == 0 && receiver == Some("location") {
        return Some(SinkSet::one(SinkKind::Url, start));
    }
    if callee == "navigate" && argument == 0 && receiver == Some("navigation") {
        return Some(SinkSet::one(SinkKind::Url, start));
    }
    if callee == "execCommand" && argument == 2 && literal(0).is_some_and(|l| l.to_lowercase() == "inserthtml") {
        return Some(SinkSet::one(SinkKind::Html, start));
    }
    if callee == "parseFromString" && argument == 0 {
        return match parse_as.unwrap_or(ParseAs::Any) {
            ParseAs::None => None,
            ParseAs::Any => Some(SinkSet { html: Some(start), xml: Some(start), ..SinkSet::default() }),
            ParseAs::Html => Some(SinkSet::one(SinkKind::Html, start)),
            ParseAs::Xml => Some(SinkSet::one(SinkKind::Xml, start)),
        };
    }
    if let Some(at) = html_call(callee)
        && (at.is_none() || at == Some(argument))
    {
        return Some(SinkSet::one(SinkKind::Html, start));
    }
    None
}

fn frame_argument_sinks(frame: &CallFrame) -> Option<SinkSet> {
    argument_sinks(
        frame.callee.as_deref(),
        frame.receiver.as_deref(),
        frame.start,
        frame.argument,
        frame.shift,
        &frame.literals,
        frame.parse_as,
    )
}

fn reads_attributes(tokens: &Toks, at: i64) -> bool {
    is_name(tokens.at(at), "attributes")
        || (is_punct(tokens.at(at), "]")
            && tokens.at(at - 1).and_then(|t| t.value.as_deref()) == Some("attributes")
            && is_literal(tokens.at(at - 1))
            && is_punct(tokens.at(at - 2), "["))
}

fn attribute_node_name(tokens: &Toks, at: i64) -> Option<String> {
    let last = tokens.at(at);
    if let Some(last) = last
        && last.kind == Kind::Name
    {
        return (is_dot(tokens.at(at - 1)) && reads_attributes(tokens, at - 2)).then(|| last.text.clone());
    }
    let literal = tokens.at(at - 1);
    if !is_literal(literal) {
        return None;
    }
    let value = literal.and_then(|l| l.value.clone());
    if is_punct(last, "]") && is_punct(tokens.at(at - 2), "[") {
        let offset = if is_punct(tokens.at(at - 3), "?.") { 4 } else { 3 };
        return if reads_attributes(tokens, at - offset) { value } else { None };
    }
    if !is_punct(last, ")") {
        return None;
    }
    if is_punct(tokens.at(at - 2), "(") {
        let getter = tokens.at(at - 3);
        return if is_name(getter, "getAttributeNode") || is_name(getter, "getNamedItem") { value } else { None };
    }
    if is_punct(tokens.at(at - 2), ",") && is_punct(tokens.at(at - 4), "(") {
        let getter = tokens.at(at - 5);
        return if is_name(getter, "getAttributeNodeNS") || is_name(getter, "getNamedItemNS") { value } else { None };
    }
    None
}

fn assignment_sinks(tokens: &Toks, at: i64) -> Option<SinkSet> {
    let target = tokens.at(at - 1)?;
    let property: Option<String>;
    let via_dot: bool;
    let start: usize;
    let object: i64;
    if target.kind == Kind::Name {
        property = Some(target.text.clone());
        via_dot = is_dot(tokens.at(at - 2));
        start = (if via_dot { tokens.at(at - 3) } else { Some(target) }).map_or(target.start, |t| t.start);
        object = at - 3;
    } else if is_punct(Some(target), "]") && is_literal(tokens.at(at - 2)) && is_punct(tokens.at(at - 3), "[") {
        property = tokens.at(at - 2).and_then(|t| t.value.clone());
        via_dot = true;
        start = tokens.at(at - 4).or(tokens.at(at - 3)).map_or(0, |t| t.start);
        object = if is_punct(tokens.at(at - 4), "?.") { at - 5 } else { at - 4 };
    } else {
        return None;
    }
    let property = property?;
    if property == "location" || (via_dot && URL_PROPERTIES.contains(&property.as_str())) {
        return Some(SinkSet::one(SinkKind::Url, start));
    }
    if HTML_PROPERTIES.contains(&property.as_str()) {
        return Some(SinkSet::one(SinkKind::Html, start));
    }
    if !via_dot {
        return None;
    }
    if property == "baseVal"
        && let Some(member) = member_at(tokens, object)
        && member.name == "href"
        && member.object.is_some()
    {
        return Some(SinkSet::one(SinkKind::Url, start));
    }
    if ATTRIBUTE_NODE_VALUES.contains(&property.as_str())
        && let Some(kind) = attribute_sink(attribute_node_name(tokens, object).as_deref())
    {
        return Some(SinkSet::one(kind, start));
    }
    None
}

fn frame_sinks(frame: &CallFrame) -> Option<SinkSet> {
    join_sinks(&[frame.sinks, if frame.call { frame_argument_sinks(frame) } else { None }, frame.outer])
}

fn shared_frames(a: &[CallFrame], b: &[CallFrame]) -> i64 {
    let count = a.len().min(b.len());
    for index in 0..count {
        if a[index] != b[index] {
            return index as i64;
        }
    }
    if a.len() == b.len() { -1 } else { count as i64 }
}

/// The first place `code` sends an unsafe URL to a navigation or URL sink, or unsafe markup to
/// an HTML sink (`findJsSink`).
pub(crate) fn find_js_sink(code: &str, depth: u32) -> HtmlFindings {
    let chars: Vec<char> = code.chars().collect();
    find_js_sink_chars(&chars, depth)
}

struct Found {
    found: HtmlFindings,
    budget: i64,
}

impl Found {
    fn note(&mut self, findings: &HtmlFindings) {
        if self.found.embed.is_none() {
            self.found.embed.clone_from(&findings.embed);
        }
        if self.found.url.is_none() {
            self.found.url.clone_from(&findings.url);
        }
        if self.found.limit.is_none() {
            self.found.limit.clone_from(&findings.limit);
        }
    }

    fn done(&self) -> bool {
        self.found.limit.is_some() || (self.found.embed.is_some() && self.found.url.is_some())
    }

    fn spend(&mut self, units: i64) {
        self.budget -= units;
        if self.budget < 0 && self.found.limit.is_none() {
            self.found.limit = Some("a script reads two ways in too many places".to_owned());
        }
    }
}

fn find_js_sink_chars(code: &[char], depth: u32) -> HtmlFindings {
    let start_state =
        LexState { at: hashbang_end(code), braces: None, parens: None, tail: Vec::new(), line_break: false };
    let mut lexer = JsLexer::new(code, &start_state, None);
    lexer.run();
    let tokens = Toks(lexer.tokens.iter().map(|t| t.borrow().clone()).collect());
    let mut found = Found {
        found: HtmlFindings::default(),
        budget: FORK_BUDGET_PER_CHARACTER * code.len() as i64 + FORK_BUDGET_FLOOR,
    };

    struct Other {
        reading: OtherReading,
        meet: usize,
    }
    let mut others: Vec<Other> = Vec::new();
    let forks = lexer.forks.clone();
    for fork in &forks {
        let other = read_other_way(code, &lexer, fork, found.budget);
        found.spend(other.cost);
        if found.found.limit.is_some() {
            return found.found;
        }
        let total = tokens.0.len();
        let mut meet = (other.resume + FORK_TRAIL_TOKENS).min(total);
        while meet < total
            && (if is_punct(tokens.at(meet as i64), "+") {
                is_literal(tokens.at(meet as i64 - 1))
            } else {
                is_literal(tokens.at(meet as i64)) && is_punct(tokens.at(meet as i64 - 1), "+")
            })
        {
            meet += 1;
        }
        others.push(Other { reading: other, meet });
    }
    let mut snapshots: Vec<(usize, usize, bool)> = Vec::new();
    for (index, fork) in forks.iter().enumerate() {
        snapshots.push((fork.token_index, index, false));
        snapshots.push((others[index].meet, index, true));
    }
    snapshots.sort_by_key(|s| s.0);
    let mut at_fork: Vec<Option<Vec<CallFrame>>> = vec![None; forks.len()];
    let mut at_meet: Vec<Option<Vec<CallFrame>>> = vec![None; forks.len()];
    let mut stack: Vec<CallFrame> = vec![root_frame()];
    {
        let mut next = 0;
        let mut copy_up_to = |index: usize, stack: &[CallFrame], found: &mut Found| {
            while next < snapshots.len() && snapshots[next].0 <= index && found.found.limit.is_none() {
                let (_, fork, meet) = snapshots[next];
                found.spend(stack.len() as i64 + 1);
                if meet {
                    at_meet[fork] = Some(stack.to_vec());
                } else {
                    at_fork[fork] = Some(stack.to_vec());
                }
                next += 1;
            }
        };
        scan_js_tokens(code, &tokens, 0, &mut stack, depth, &mut found, &|_| false, &mut |index, stack, found| {
            copy_up_to(index, stack, found)
        });
        copy_up_to(usize::MAX, &stack, &mut found);
    }

    for (index, fork) in forks.iter().enumerate() {
        let other = &others[index];
        if found.done() || other.reading.dead {
            continue;
        }
        let Some(mut frames) = at_fork[index].clone() else { continue };
        let lead = fork.token_index.saturating_sub(FORK_LEAD_TOKENS);
        let mut joined: Vec<JsToken> = tokens.0[lead..fork.token_index].to_vec();
        joined.extend(other.reading.tokens.iter().map(|t| t.borrow().clone()));
        let resume = other.reading.resume.min(tokens.0.len());
        let meet = other.meet.max(resume).min(tokens.0.len());
        joined.extend(tokens.0[resume..meet].iter().cloned());
        found.spend(joined.len() as i64);
        let joined = Toks(joined);
        scan_js_tokens(
            code,
            &joined,
            fork.token_index - lead,
            &mut frames,
            depth,
            &mut found,
            &|_| false,
            &mut |_, _, _| {},
        );
        let Some(meet_frames) = at_meet[index].clone() else { continue };
        let shared = shared_frames(&frames, &meet_frames);
        if shared == -1 || found.done() {
            continue;
        }
        let level = if frames.len() == meet_frames.len() { shared } else { -1 };
        let caught_up = move |frames: &[CallFrame]| {
            (frames.len() as i64) <= level || (level == 0 && frames.len() == 1 && frames[0].sinks.is_none())
        };
        scan_js_tokens(code, &tokens, other.meet, &mut frames, depth, &mut found, &caught_up, &mut |_, _, found| {
            found.spend(1)
        });
    }
    found.found
}

fn hashbang_end(code: &[char]) -> usize {
    let start = usize::from(code.first() == Some(&'\u{FEFF}'));
    if !starts_with(code, start, "#!") {
        return 0;
    }
    let mut at = start + 2;
    while at < code.len() && !line_break(code[at]) {
        at += 1;
    }
    at
}

pub(crate) const JOINED_EXCERPT_MARK: char = '\0';

fn joined_excerpt(excerpt: Option<String>) -> Option<String> {
    excerpt.map(|e| if e.starts_with(JOINED_EXCERPT_MARK) { e } else { format!("{JOINED_EXCERPT_MARK}{e}") })
}

/// A finding's excerpt as written, and whether a script joined it from strings (`readExcerpt`).
pub fn read_excerpt(excerpt: &str) -> (String, bool) {
    match excerpt.strip_prefix(JOINED_EXCERPT_MARK) {
        Some(text) => (text.to_owned(), true),
        None => (excerpt.to_owned(), false),
    }
}

pub(crate) fn url_start(value: &str, length: usize) -> String {
    let mut chars = value.chars().skip_while(|&c| (c as u32) <= 0x20);
    let mut start = String::new();
    let mut count = 0;
    for c in chars.by_ref() {
        if count >= length {
            break;
        }
        if c != '\t' && c != '\n' && c != '\r' {
            start.push(c);
            count += c.len_utf16();
        }
    }
    start.to_lowercase()
}

pub(crate) fn is_unsafe_url(value: &str) -> bool {
    let start = url_start(value, 64);
    if start.starts_with("javascript:") {
        return true;
    }
    if let Some(rest) = start.strip_prefix("data:") {
        return rest.trim_start_matches(js_space).starts_with("text/html");
    }
    false
}

pub(crate) fn is_remote_url(value: &str) -> bool {
    let start = url_start(value, 64);
    start.starts_with("http://") || start.starts_with("https://")
}

fn literal_url(code: &[char], tokens: &Toks, at: i64) -> (String, bool) {
    let Some(token) = tokens.at(at) else { return (String::new(), true) };
    if token.kind == Kind::Str || !token.substituted {
        return (token.value.clone().unwrap_or_default(), true);
    }
    let mut url = String::new();
    let mut from = token.start + 1;
    let mut index = at + 1;
    while url.chars().count() < URL_PREFIX_LENGTH {
        let dollar = tokens.at(index);
        if !is_punct(dollar, "${") {
            return (url, false);
        }
        let dollar_start = dollar.map_or(from, |d| d.start);
        url.push_str(&cook_template_text(code, from, dollar_start));
        let literal = tokens.at(index + 1);
        let close = tokens.at(index + 2);
        if !is_literal(literal) || literal.is_some_and(|l| l.substituted) || !is_punct(close, "}") {
            return (url, false);
        }
        let Some(close) = close else { return (url, false) };
        url.push_str(literal.and_then(|l| l.value.as_deref()).unwrap_or(""));
        from = close.end;
        if close.closes_template {
            let end = from.max(token.end.saturating_sub(1));
            return (url + &cook_template_text(code, from, end), true);
        }
        index += 3;
    }
    (url, true)
}

fn cook_template_text(code: &[char], from: usize, to: usize) -> String {
    let mut text = String::new();
    let mut count = 0;
    let mut at = from;
    while at < to && count < URL_PREFIX_LENGTH {
        if code.get(at) == Some(&'\\') {
            let (cooked, next) = read_escape(code, at + 1);
            count += cooked.chars().count();
            text.push_str(&cooked);
            at = next;
        } else {
            let Some(&c) = code.get(at) else { break };
            text.push(c);
            count += 1;
            at += 1;
        }
    }
    text
}

fn wrapped_sinks(frame: &CallFrame, previous: Option<&JsToken>) -> Option<SinkSet> {
    let sinks = frame_sinks(frame);
    match sinks {
        Some(set) if set.url.is_some() && is_punct(previous, "+") => set.without_url(),
        other => other,
    }
}

fn wrapped_url_target(frame: &CallFrame) -> Option<usize> {
    frame_sinks(frame).and_then(|s| s.url).or(frame.url_target)
}

fn joins_url_pieces(tokens: &Toks, last: i64, next: i64) -> bool {
    if next - last - 1 > URL_PIECE_GAP as i64 {
        return false;
    }
    let mut pluses = 0;
    for index in last + 1..next {
        let Some(token) = tokens.at(index) else { return false };
        if token.kind != Kind::Punct || !matches!(token.text.as_str(), "+" | "(" | ")" | "[" | "]") {
            return false;
        }
        if token.text == "+" {
            pluses += 1;
        }
    }
    pluses == 1
}

struct UrlPiece {
    url: String,
    open: bool,
    last: i64,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ValueKind {
    Html,
    Handler,
    Xml,
}

struct CollectedValue {
    kind: ValueKind,
    start: usize,
    end: usize,
    parts: Vec<String>,
}

/// Reports into `found`, marking excerpts as joined while `joined` is set.
fn report(found: &mut Found, findings: &HtmlFindings, joined: bool) {
    if joined {
        found.note(&HtmlFindings {
            limit: findings.limit.clone(),
            embed: joined_excerpt(findings.embed.clone()),
            url: joined_excerpt(findings.url.clone()),
        });
    } else {
        found.note(findings);
    }
}

fn check_markup(markup: &str, depth: u32, found: &mut Found, joined: bool) {
    if !markup.contains('<') {
        return;
    }
    if depth >= MAX_NESTED_HTML_DEPTH {
        report(found, &HtmlFindings { limit: Some(nested_html_limit()), ..HtmlFindings::default() }, joined);
    } else {
        let findings = scan_html_string(markup, depth + 1);
        report(found, &findings, joined);
    }
}

fn check_handler(body: &str, excerpt: String, depth: u32, found: &mut Found, joined: bool) {
    if depth >= MAX_NESTED_HTML_DEPTH {
        if body.contains(['"', '\'', '`']) {
            report(found, &HtmlFindings { limit: Some(nested_html_limit()), ..HtmlFindings::default() }, joined);
        }
        return;
    }
    let handler = find_js_sink(body, depth + 1);
    if handler.limit.is_some() {
        report(found, &HtmlFindings { limit: handler.limit, ..HtmlFindings::default() }, joined);
    } else if handler.url.is_some() || handler.embed.is_some() {
        found.note(&HtmlFindings { url: Some(excerpt), ..HtmlFindings::default() });
    }
}

fn check_xml(markup: &str, depth: u32, found: &mut Found, joined: bool) {
    let chars: Vec<char> = markup.chars().collect();
    if xml_declarations(&chars) {
        report(
            found,
            &HtmlFindings { limit: Some(XML_DECLARATIONS_LIMIT.to_owned()), ..HtmlFindings::default() },
            joined,
        );
        return;
    }
    if !xml_markup_namespace(markup) {
        return;
    }
    match xml_as_html(&chars) {
        Err(limit) => {
            report(found, &HtmlFindings { limit: Some(limit.to_owned()), ..HtmlFindings::default() }, joined);
        }
        Ok(text) => {
            check_markup(&strip_xml_element_prefixes(&text), depth, found, joined);
            let mut links = String::new();
            for value in xml_prefixed_url_attributes(&chars) {
                links.push_str(&format!("<a href={value}></a>"));
            }
            check_markup(&links, depth, found, joined);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn scan_js_tokens(
    code: &[char],
    tokens: &Toks,
    from: usize,
    stack: &mut Vec<CallFrame>,
    depth: u32,
    found: &mut Found,
    stop: &dyn Fn(&[CallFrame]) -> bool,
    visit: &mut dyn FnMut(usize, &[CallFrame], &mut Found),
) {
    let mut url_pieces: HashMap<usize, UrlPiece> = HashMap::new();
    let mut values: Vec<CollectedValue> = Vec::new();
    let mut value_index: HashMap<(ValueKind, usize), usize> = HashMap::new();
    let mut collect = |values: &mut Vec<CollectedValue>, kind: ValueKind, start: usize, part: String, end: usize| {
        if let Some(&index) = value_index.get(&(kind, start)) {
            values[index].parts.push(part);
            values[index].end = end;
        } else {
            value_index.insert((kind, start), values.len());
            values.push(CollectedValue { kind, start, end, parts: vec![part] });
        }
    };

    let mut index = from as i64;
    while index < tokens.len() && !found.done() && !stop(stack) {
        visit(index as usize, stack, found);
        let Some(token) = tokens.at(index).cloned() else { break };
        let previous = tokens.at(index - 1).cloned();
        let top = stack.len() - 1;
        if token.line_before
            && ends_operand(previous.as_ref())
            && ((token.kind == Kind::Name && !OPERATOR_WORDS.contains(&token.text.as_str())) || token.kind == Kind::Str)
        {
            stack[top].sinks = None;
        }
        if token.kind == Kind::Punct {
            let text = token.text.as_str();
            let frame = stack[top].clone();
            if text == "(" {
                let named = callee_before(tokens, index - 1, 0);
                let call = named.is_some()
                    || is_punct(previous.as_ref(), ")")
                    || is_punct(previous.as_ref(), "]")
                    || is_punct(previous.as_ref(), "?.");
                let parse_as = named
                    .as_ref()
                    .filter(|n| n.callee == "parseFromString")
                    .map(|n| parse_from_string_type(tokens, index, n.shift.unwrap_or(0)));
                stack.push(CallFrame {
                    call,
                    callee: named.as_ref().map(|n| n.callee.clone()),
                    receiver: named.as_ref().and_then(|n| n.receiver.clone()),
                    start: named.as_ref().map_or(token.start, |n| n.start),
                    argument: 0,
                    shift: named.as_ref().and_then(|n| n.shift),
                    literals: Vec::new(),
                    parse_as,
                    outer: if call { None } else { wrapped_sinks(&frame, previous.as_ref()) },
                    url_target: if call { None } else { wrapped_url_target(&frame) },
                    ..CallFrame::default()
                });
            } else if text == "[" && is_punct(previous.as_ref(), "...") && frame.call && frame.callee.is_some() {
                stack.push(CallFrame { spread: true, sinks: None, deferred: None, ..frame });
            } else if text == "[" || text == "${" {
                let value = text == "${" || !ends_operand(previous.as_ref());
                let array = text == "[" && value;
                stack.push(CallFrame {
                    start: token.start,
                    outer: if value { wrapped_sinks(&frame, previous.as_ref()) } else { None },
                    url_target: if array { wrapped_url_target(&frame) } else { None },
                    ..CallFrame::default()
                });
            } else if text == "{" {
                stack.push(CallFrame { start: token.start, ..CallFrame::default() });
            } else if text == "," {
                let frame = &mut stack[top];
                if frame.callee.as_deref() == Some("assign")
                    && frame.receiver.as_deref() == Some("Object")
                    && frame.argument == 0
                {
                    frame.assign_to = attribute_sink(attribute_node_name(tokens, index - 1).as_deref());
                }
                if !frame.root {
                    frame.argument += 1;
                }
                frame.sinks = None;
            } else if text == ";" {
                stack[top].sinks = None;
            } else if ASSIGNMENTS.contains(&text) {
                let more = assignment_sinks(tokens, index);
                stack[top].sinks = join_sinks(&[stack[top].sinks, more]);
            } else if text == ":" {
                let computed = is_punct(tokens.at(index - 1), "]")
                    && is_literal(tokens.at(index - 2))
                    && is_punct(tokens.at(index - 3), "[");
                let key = if computed { tokens.at(index - 2) } else { tokens.at(index - 1) };
                let key_name = key.and_then(|k| {
                    if k.kind == Kind::Name {
                        Some(k.text.clone())
                    } else if is_literal(Some(k)) {
                        k.value.clone()
                    } else {
                        None
                    }
                });
                let before = tokens.at(index - if computed { 4 } else { 2 });
                if let Some(key_name) = key_name
                    && (is_punct(before, "{") || is_punct(before, ","))
                {
                    let key_start = key.map_or(0, |k| k.start);
                    let assigned = if stack.len() >= 2 { Some(stack[stack.len() - 2].clone()) } else { None };
                    if URL_PROPERTIES.contains(&key_name.as_str()) || key_name == "location" {
                        stack[top].sinks = Some(SinkSet::one(SinkKind::Url, key_start));
                    } else if HTML_PROPERTIES.contains(&key_name.as_str()) {
                        stack[top].sinks = Some(SinkSet::one(SinkKind::Html, key_start));
                    } else if ATTRIBUTE_NODE_VALUES.contains(&key_name.as_str())
                        && let Some(assigned) = assigned
                        && let Some(kind) = assigned.assign_to
                        && assigned.argument > 0
                    {
                        stack[top].sinks = Some(SinkSet::one(kind, key_start));
                    }
                }
            } else if text == ")" || text == "]" || text == "}" {
                if frame.root {
                    stack[top].sinks = None;
                } else if frame.spread {
                    stack.pop();
                    let call_top = stack.len() - 1;
                    let call = &mut stack[call_top];
                    call.argument = if is_punct(previous.as_ref(), "[") || is_punct(previous.as_ref(), ",") {
                        frame.argument - 1
                    } else {
                        frame.argument
                    };
                    call.literals = frame.literals.clone();
                    if call.deferred.is_none() {
                        call.deferred = frame.deferred.clone();
                    }
                } else {
                    stack.pop();
                    if frame.deferred.is_some() && argument_of(frame.argument, frame.shift) == 0 {
                        found.note(&HtmlFindings {
                            url: Some(slice(code, frame.start, token.end)),
                            ..HtmlFindings::default()
                        });
                    }
                    let name = match frame.callee.as_deref() {
                        Some("createAttribute") => frame.literals.first().cloned().flatten(),
                        Some("createAttributeNS") => frame.literals.get(1).cloned().flatten(),
                        _ => None,
                    };
                    if attribute_sink(name.as_deref()) == Some(SinkKind::Handler) {
                        found.note(&HtmlFindings {
                            url: Some(slice(code, frame.start, token.end)),
                            ..HtmlFindings::default()
                        });
                    }
                }
            }
            index += 1;
            continue;
        }
        if !is_literal(Some(&token)) {
            index += 1;
            continue;
        }
        let after_plus = is_punct(previous.as_ref(), "+");

        let mut chain_end = index;
        let (mut url, mut url_open) = literal_url(code, tokens, index);
        let mut markup = if token.kind == Kind::Template {
            token.parts.clone().unwrap_or_default()
        } else {
            token.value.clone().unwrap_or_default()
        };
        while is_punct(tokens.at(chain_end + 1), "+") && is_literal(tokens.at(chain_end + 2)) {
            let Some(next) = tokens.at(chain_end + 2).cloned() else { break };
            if url_open && url.chars().count() < URL_PREFIX_LENGTH {
                let (more, open) = literal_url(code, tokens, chain_end + 2);
                url.push_str(&more);
                url_open = open;
            }
            markup.push_str(&if next.kind == Kind::Template {
                next.parts.clone().unwrap_or_default()
            } else {
                next.value.clone().unwrap_or_default()
            });
            chain_end += 2;
        }
        let end = tokens.at(chain_end).map_or(token.end, |t| t.end);
        let top = stack.len() - 1;

        {
            let frame = &mut stack[top];
            if frame.call
                && (is_punct(previous.as_ref(), "(")
                    || is_punct(previous.as_ref(), ",")
                    || (frame.spread && is_punct(previous.as_ref(), "[")))
            {
                let argument = argument_of(frame.argument, frame.shift);
                if (0..LITERAL_ARGUMENTS).contains(&argument)
                    && chain_end == index
                    && (token.kind == Kind::Str || !token.substituted)
                {
                    let slot = argument as usize;
                    if frame.literals.len() <= slot {
                        frame.literals.resize(slot + 1, None);
                    }
                    frame.literals[slot].clone_from(&token.value);
                }
                if frame.callee.as_deref() == Some("replace")
                    && argument == 0
                    && frame.receiver.as_deref() != Some("location")
                    && is_unsafe_url(&url)
                {
                    frame.deferred = Some(url.clone());
                }
            }
        }
        let frame = stack[top].clone();
        let mut tag: Option<SinkSet> = None;
        let mut raw: Option<String> = None;
        if token.kind == Kind::Template
            && let Some(previous) = previous.as_ref()
            && (previous.kind == Kind::Name || is_punct(Some(previous), "]") || is_punct(Some(previous), ")"))
        {
            let named = callee_before(tokens, index - 1, 0);
            if named.is_some() || previous.kind != Kind::Name {
                if let Some(named) = &named {
                    tag = argument_sinks(
                        Some(&named.callee),
                        named.receiver.as_deref(),
                        named.start,
                        0,
                        named.shift,
                        &[],
                        Some(if token.substituted { ParseAs::Any } else { ParseAs::None }),
                    );
                }
                if !token.substituted && chain_end == index {
                    raw = Some(slice(code, token.start + 1, token.end.saturating_sub(1)));
                }
            }
        }
        let mut sinks = join_sinks(&[frame_sinks(&frame), tag]);
        let url_target = sinks.and_then(|s| s.url).or(frame.url_target);
        if let Some(url_target) = url_target {
            if let Some(piece) = url_pieces.get_mut(&url_target) {
                if piece.open && piece.url.chars().count() < URL_PREFIX_LENGTH {
                    let joins = joins_url_pieces(tokens, piece.last, index);
                    piece.open = joins && url_open;
                    if joins {
                        piece.url.push_str(&url);
                        if is_unsafe_url(&piece.url) {
                            found.note(&HtmlFindings {
                                url: Some(slice(code, url_target, end)),
                                ..HtmlFindings::default()
                            });
                        }
                    }
                }
                piece.last = chain_end;
            } else {
                url_pieces.insert(
                    url_target,
                    UrlPiece {
                        url: url.clone(),
                        open: sinks.is_some_and(|s| s.url.is_some()) && !after_plus && url_open,
                        last: chain_end,
                    },
                );
            }
        }
        if after_plus
            && let Some(set) = sinks
            && set.url.is_some()
        {
            sinks = set.without_url();
        }
        let Some(sinks) = sinks else {
            index = chain_end + 1;
            continue;
        };
        if let Some(url_start_at) = sinks.url
            && (is_unsafe_url(&url) || raw.as_deref().is_some_and(is_unsafe_url))
        {
            found.note(&HtmlFindings { url: Some(slice(code, url_start_at, end)), ..HtmlFindings::default() });
        }
        let joined = chain_end > index;
        if let Some(start) = sinks.html {
            check_markup(&markup, depth, found, joined);
            if let Some(raw) = raw.as_deref()
                && raw != markup
            {
                check_markup(raw, depth, found, joined);
            }
            collect(&mut values, ValueKind::Html, start, markup.clone(), end);
        }
        if let Some(start) = sinks.handler {
            check_handler(&markup, slice(code, start, end), depth, found, joined);
            if let Some(raw) = raw.as_deref()
                && raw != markup
            {
                check_handler(raw, slice(code, start, end), depth, found, joined);
            }
            collect(&mut values, ValueKind::Handler, start, markup.clone(), end);
        }
        if let Some(start) = sinks.xml {
            check_xml(&markup, depth, found, joined);
            if let Some(raw) = raw.as_deref()
                && raw != markup
            {
                check_xml(raw, depth, found, joined);
            }
            collect(&mut values, ValueKind::Xml, start, markup.clone(), end);
        }
        index = chain_end + 1;
    }

    for value in &values {
        if value.parts.len() < 2 {
            continue;
        }
        let joined = value.parts.concat();
        match value.kind {
            ValueKind::Html => check_markup(&joined, depth, found, true),
            ValueKind::Handler => check_handler(&joined, slice(code, value.start, value.end), depth, found, true),
            ValueKind::Xml => check_xml(&joined, depth, found, true),
        }
    }
}

// --- XML a script parses ------------------------------------------------------------------------

/// `XML_MARKUP_NAMESPACE`: names the XHTML, SVG or MathML namespace, or spells a namespace with a
/// character reference.
fn xml_markup_namespace(markup: &str) -> bool {
    let lower = markup.to_lowercase();
    if lower.contains("www.w3.org/1999/xhtml")
        || lower.contains("www.w3.org/2000/svg")
        || lower.contains("www.w3.org/1998/math/mathml")
    {
        return true;
    }
    // xmlns(?::[^\s=:]+)?\s*=\s*(?:"[^"&]*&|'[^'&]*&)
    let chars: Vec<char> = lower.chars().collect();
    let mut at = 0;
    while let Some(found) = find_from(&chars, at, "xmlns") {
        let mut index = found + 5;
        if chars.get(index) == Some(&':') {
            let name_start = index + 1;
            index = name_start;
            while index < chars.len() && !js_space(chars[index]) && chars[index] != '=' && chars[index] != ':' {
                index += 1;
            }
            if index == name_start {
                at = found + 1;
                continue;
            }
        }
        while index < chars.len() && js_space(chars[index]) {
            index += 1;
        }
        if chars.get(index) == Some(&'=') {
            index += 1;
            while index < chars.len() && js_space(chars[index]) {
                index += 1;
            }
            if let Some(&quote) = chars.get(index)
                && (quote == '"' || quote == '\'')
            {
                let mut scan = index + 1;
                while scan < chars.len() && chars[scan] != quote && chars[scan] != '&' {
                    scan += 1;
                }
                if chars.get(scan) == Some(&'&') {
                    return true;
                }
            }
        }
        at = found + 1;
    }
    false
}

fn find_from(chars: &[char], from: usize, needle: &str) -> Option<usize> {
    let needle: Vec<char> = needle.chars().collect();
    if needle.is_empty() || chars.len() < needle.len() {
        return None;
    }
    (from..=chars.len() - needle.len()).find(|&at| chars[at..at + needle.len()] == needle[..])
}

fn find_from_ci(chars: &[char], from: usize, needle: &str) -> Option<usize> {
    let needle: Vec<char> = needle.chars().collect();
    if needle.is_empty() || chars.len() < needle.len() {
        return None;
    }
    (from..=chars.len() - needle.len())
        .find(|&at| chars[at..at + needle.len()].iter().zip(&needle).all(|(a, b)| a.eq_ignore_ascii_case(b)))
}

/// `XML_DECLARATIONS`: a DOCTYPE with an internal subset (quoted literals skipped, an unquoted `<`
/// or `>` ends it), an `<!ATTLIST` or an `<!ENTITY`.
fn xml_declarations(chars: &[char]) -> bool {
    if find_from_ci(chars, 0, "<!ATTLIST").is_some() || find_from_ci(chars, 0, "<!ENTITY").is_some() {
        return true;
    }
    let mut from = 0;
    while let Some(at) = find_from_ci(chars, from, "<!DOCTYPE") {
        let mut quote: Option<char> = None;
        for &c in &chars[at + 9..] {
            if let Some(q) = quote {
                if c == q {
                    quote = None;
                }
            } else if c == '"' || c == '\'' {
                quote = Some(c);
            } else if c == '[' {
                return true;
            } else if c == '<' || c == '>' {
                break;
            }
        }
        from = at + 1;
    }
    false
}

#[derive(Debug, PartialEq, Eq)]
enum DoctypeEnd {
    At(usize),
    Subset,
    Unterminated,
}

/// `xmlAsHtml`.
fn xml_as_html(markup: &[char]) -> Result<String, &'static str> {
    let mut text = String::new();
    let mut at = 0;
    let mut comments = true;
    let mut search = 0;
    loop {
        // XML_MARKUP_OPENER: <!-- | <![CDATA[ | <? | <!DOCTYPE
        let mut found: Option<(usize, &str)> = None;
        let mut index = search;
        while index < markup.len() {
            if markup[index] == '<' {
                if starts_with(markup, index, "<!--") {
                    found = Some((index, "<!--"));
                } else if starts_with(markup, index, "<![CDATA[") {
                    found = Some((index, "<![CDATA["));
                } else if starts_with(markup, index, "<?") {
                    found = Some((index, "<?"));
                } else if starts_with(markup, index, "<!DOCTYPE") {
                    found = Some((index, "<!DOCTYPE"));
                }
                if found.is_some() {
                    break;
                }
            }
            index += 1;
        }
        let Some((start, opener)) = found else { break };
        if opener == "<![CDATA[" {
            let Some(end) = find_from(markup, start + 9, "]]>") else { return Err(XML_HTML_TEXT_LIMIT) };
            let content = &markup[start + 9..end];
            if content.iter().any(|&c| c == '<' || c == '&') {
                return Err(XML_HTML_TEXT_LIMIT);
            }
            text.push_str(&slice(markup, at, start));
            text.extend(content.iter());
            at = end + 3;
            search = at;
        } else if opener == "<!--" {
            let end = if comments { find_from(markup, start + 4, "-->") } else { None };
            let body = end.map(|end| slice(markup, start + 4, end)).unwrap_or_default();
            let Some(end) = end.filter(|_| {
                !(body.contains("--") || body.ends_with('-') || body.starts_with('>') || body.starts_with("->"))
            }) else {
                comments = false;
                search = start + 4;
                continue;
            };
            text.push_str(&slice(markup, at, start));
            at = end + 3;
            search = at;
        } else {
            let from = start + opener.chars().count();
            let end = if opener == "<?" {
                find_from(markup, from, "?>")
            } else {
                match xml_doctype_end_plain(markup, from) {
                    DoctypeEnd::Subset => return Err(XML_DECLARATIONS_LIMIT),
                    DoctypeEnd::Unterminated => None,
                    DoctypeEnd::At(end) => Some(end),
                }
            };
            let Some(end) = end else { break };
            if markup[from..end].iter().any(|&c| c == '<' || c == '>') {
                return Err(XML_MARKUP_IN_DECLARATION_LIMIT);
            }
            search = end + 1;
        }
    }
    text.push_str(&slice(markup, at, markup.len()));
    let chars: Vec<char> = text.chars().collect();
    // XML_HTML_TEXT_ELEMENTS: <(?:prefix:)?(style|script|...)(?=[\s/>]), case-insensitive.
    const NAMES: [&str; 10] =
        ["style", "script", "textarea", "title", "xmp", "iframe", "noembed", "noframes", "noscript", "plaintext"];
    let mut index = 0;
    while index < chars.len() {
        if chars[index] != '<' {
            index += 1;
            continue;
        }
        let match_at = index;
        let name_start = index + 1;
        // An optional `prefix:`.
        let mut scan = name_start;
        while scan < chars.len() && !js_space(chars[scan]) && !matches!(chars[scan], '/' | '>' | ':' | '<') {
            scan += 1;
        }
        let mut candidates = Vec::with_capacity(2);
        if scan > name_start && chars.get(scan) == Some(&':') {
            candidates.push(scan + 1);
        }
        candidates.push(name_start);
        let mut matched: Option<(String, usize)> = None;
        for candidate in candidates {
            for name in NAMES {
                let len = name.len();
                if candidate + len <= chars.len()
                    && chars[candidate..candidate + len].iter().collect::<String>().eq_ignore_ascii_case(name)
                    && chars.get(candidate + len).is_some_and(|&c| js_space(c) || c == '/' || c == '>')
                {
                    matched = Some((name.to_owned(), candidate));
                    break;
                }
            }
            if matched.is_some() {
                break;
            }
        }
        let Some((name, _)) = matched else {
            index += 1;
            continue;
        };
        if name == "plaintext" {
            return Err(XML_HTML_TEXT_LIMIT);
        }
        let close = chars[match_at..].iter().position(|&c| c == '>').map(|p| p + match_at);
        let next = chars[match_at + 1..].iter().position(|&c| c == '<').map(|p| p + match_at + 1);
        let Some(close) = close else { return Err(XML_HTML_TEXT_LIMIT) };
        if next.is_some_and(|next| next < close) || chars.get(close.wrapping_sub(1)) == Some(&'/') {
            return Err(XML_HTML_TEXT_LIMIT);
        }
        let Some(end) = chars[close..].iter().position(|&c| c == '<').map(|p| p + close) else {
            return Err(XML_HTML_TEXT_LIMIT);
        };
        // ^<\/(?:[^\s/>:<]+:)?([^\s/>:<]+)[\s>] on up to 256 characters.
        let window: Vec<char> = chars[end..(end + 256).min(chars.len())].to_vec();
        let end_name = xml_end_tag_name(&window);
        if end_name.as_deref().map(str::to_lowercase) != Some(name.clone()) {
            return Err(XML_HTML_TEXT_LIMIT);
        }
        if (name == "style" || name == "script") && chars[close..end].contains(&'&') {
            return Err(XML_HTML_TEXT_LIMIT);
        }
        index = match_at + 1;
    }
    Ok(text)
}

/// The DOCTYPE end as `xmlAsHtml` reads it (quotes skipped, `[` opens a subset, first `>` ends it).
fn xml_doctype_end_plain(markup: &[char], from: usize) -> DoctypeEnd {
    let mut quote: Option<char> = None;
    for (at, &c) in markup.iter().enumerate().skip(from) {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
        } else if c == '"' || c == '\'' {
            quote = Some(c);
        } else if c == '[' {
            return DoctypeEnd::Subset;
        } else if c == '>' {
            return DoctypeEnd::At(at);
        }
    }
    DoctypeEnd::Unterminated
}

fn xml_end_tag_name(window: &[char]) -> Option<String> {
    if !starts_with(window, 0, "</") {
        return None;
    }
    let segment = |from: usize| {
        let mut at = from;
        while at < window.len() && !js_space(window[at]) && !matches!(window[at], '/' | '>' | ':' | '<') {
            at += 1;
        }
        at
    };
    let first_end = segment(2);
    if first_end == 2 {
        return None;
    }
    let terminator = |at: usize| window.get(at).is_some_and(|&c| js_space(c) || c == '>');
    // Prefixed: `</p:name` then terminator.
    if window.get(first_end) == Some(&':') {
        let second_end = segment(first_end + 1);
        if second_end > first_end + 1 && terminator(second_end) {
            return Some(window[first_end + 1..second_end].iter().collect());
        }
        return None;
    }
    terminator(first_end).then(|| window[2..first_end].iter().collect())
}

/// `XML_ELEMENT_PREFIX` replaced: `<x:iframe>` reads as `<iframe>`, `</é:img>` as `</img>`.
fn strip_xml_element_prefixes(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '<' {
            let slash = chars.get(index + 1) == Some(&'/');
            let name_start = index + 1 + usize::from(slash);
            let mut scan = name_start;
            while scan < chars.len() && !js_space(chars[scan]) && !matches!(chars[scan], '/' | '>' | ':' | '<') {
                scan += 1;
            }
            if scan > name_start && chars.get(scan) == Some(&':') {
                out.push('<');
                if slash {
                    out.push('/');
                }
                index = scan + 1;
                continue;
            }
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}

/// `XML_PREFIXED_URL_ATTRIBUTE` values (quoted): `\s[^\s=/>:"'<]+:(href|src|action|formaction|data)\s*=\s*("…"|'…')`.
fn xml_prefixed_url_attributes(chars: &[char]) -> Vec<String> {
    const LOCAL: [&str; 5] = ["href", "src", "action", "formaction", "data"];
    let mut values = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        if !js_space(chars[index]) {
            index += 1;
            continue;
        }
        let prefix_start = index + 1;
        let mut scan = prefix_start;
        while scan < chars.len()
            && !js_space(chars[scan])
            && !matches!(chars[scan], '=' | '/' | '>' | ':' | '"' | '\'' | '<')
        {
            scan += 1;
        }
        if scan == prefix_start || chars.get(scan) != Some(&':') {
            index += 1;
            continue;
        }
        let local_start = scan + 1;
        let mut matched_end = None;
        for name in LOCAL {
            let len = name.len();
            if local_start + len <= chars.len()
                && chars[local_start..local_start + len].iter().collect::<String>().eq_ignore_ascii_case(name)
            {
                let mut after = local_start + len;
                while after < chars.len() && js_space(chars[after]) {
                    after += 1;
                }
                if chars.get(after) == Some(&'=') {
                    after += 1;
                    while after < chars.len() && js_space(chars[after]) {
                        after += 1;
                    }
                    if let Some(&quote) = chars.get(after)
                        && (quote == '"' || quote == '\'')
                        && let Some(close) = chars[after + 1..].iter().position(|&c| c == quote)
                    {
                        let close = close + after + 1;
                        values.push(slice(chars, after, close + 1));
                        matched_end = Some(close + 1);
                        break;
                    }
                }
            }
        }
        index = matched_end.unwrap_or(index + 1);
    }
    values
}

// --- CSS --------------------------------------------------------------------------------------

/// The first `url(` in CSS whose target is javascript: or data:text/html (`findCssUnsafeUrl`).
pub(crate) fn find_css_unsafe_url(css: &str) -> Option<String> {
    let chars: Vec<char> = css.chars().collect();
    let mut index = 0;
    while index + 4 <= chars.len() {
        let is_call = chars[index..index + 4].iter().collect::<String>().eq_ignore_ascii_case("url(")
            && (index == 0 || {
                let before = chars[index - 1];
                !(before.is_ascii_alphanumeric() || before == '_' || before == '-')
            });
        if !is_call {
            index += 1;
            continue;
        }
        let mut at = index + 4;
        while at < chars.len() && js_space(chars[at]) {
            at += 1;
        }
        if chars.get(at) == Some(&'"') || chars.get(at) == Some(&'\'') {
            at += 1;
        }
        let target: String =
            chars[at.min(chars.len())..(at + 48).min(chars.len())].iter().filter(|c| !js_space(**c)).collect();
        let target = target.to_lowercase();
        if target.starts_with("javascript:") || target.starts_with("data:text/html") {
            let end = (at + 24).min(chars.len());
            let excerpt: String = chars[index..end].iter().collect();
            let cut = excerpt.find([';', '}']).map_or(excerpt.as_str(), |cut| &excerpt[..cut]);
            return Some(cut.to_owned());
        }
        index += 4;
    }
    None
}

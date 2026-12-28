//! What stands below a credential's name: the settings of an indented block (`credentials:`), and the
//! values of an object or a list that goes on over several lines.
//!
//! Those values have names that say nothing (`github: x`), so the name around them has to be remembered
//! from line to line. The names stay, and so does a value that only describes the credential (`user: bob`,
//! `type: basic`) or that does not look like a key. An object on one line is a value like any other
//! ([`crate::credential::extra`]).

use std::ops::Range;

use crate::credential::extra::is_key_word;
use crate::credential::value::{
    is_already_masked, is_mixed, is_opaque, is_quantity, mask_end, mixes_digits, placeholder_end,
};
use crate::credential_names::{describes_credential, is_constant, is_credential_name, is_listed_name, name_words};

/// The longest name of a block, in bytes.
const MAX_NAME_BYTES: usize = 64;

/// What the values below a name are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// `passwords:`: every value is one, below the name of its owner.
    Passwords,
    /// `credentials:`, `secret:`: settings, one of which holds the credential.
    Settings,
    /// `tokens:`: credentials, or numbers, words and colours. Only what looks like a key is one.
    Tokens,
}

fn kind(name: &str) -> Option<Kind> {
    let words = name_words(name);
    match words.last()?.as_str() {
        "passwords" => Some(Kind::Passwords),
        "string" if words.ends_with(&["connection".into(), "string".into()]) => Some(Kind::Passwords),
        "tokens" => Some(Kind::Tokens),
        _ => is_credential_name(name).then_some(Kind::Settings),
    }
}

/// The name in which `label` ends, when what stands below it is a credential: all of its few words, or
/// the last one.
fn named_kind(label: &str) -> Option<Kind> {
    let label = label.trim_end_matches(['"', '\'', '`', '*', '\\']);
    let run = |class: fn(u8) -> bool| {
        let length = label.bytes().rev().take(MAX_NAME_BYTES + 1).take_while(|byte| class(*byte)).count();
        &label[label.len() - length..]
    };
    let word = run(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'));
    let before = &label[..label.len() - word.len()];
    // `"node_modules/cookie": {` is a path, and `type Token = {` source code.
    let named =
        before.ends_with(['/', '@']) || ["type ", "class ", "enum ", ": "].iter().any(|kind| before.ends_with(kind));
    if word.is_empty() || word.len() > MAX_NAME_BYTES || named {
        return None;
    }
    let words = run(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-' | b' '));
    kind(word).or_else(|| if words.split(' ').count() <= 3 { kind(words.trim()) } else { None })
}

/// Whether a line that ends in `:` or `=` is a name and nothing more, as in a file of settings: `password:`,
/// `- "api_key":`, `Secret Access Key:`. `def next(self) -> Token:` and `if password:` are source code.
pub(crate) fn is_bare_key(line: &str) -> bool {
    const STATEMENTS: [&str; 18] = [
        "case", "class", "def", "elif", "else", "enum", "except", "for", "if", "lambda", "match", "return", "struct",
        "type", "unless", "when", "while", "with",
    ];
    let line = without_comment(line).trim_end().trim_end_matches([':', '=']);
    let label = line[Indent::of(line).text..].trim_start_matches(['{', '[', ',', '#', '>', ' ']).trim_end();
    let label = label.trim_matches(['"', '\'', '`', '*', '\\']);
    let words = label.split(' ').count();
    label.len() <= 2 * MAX_NAME_BYTES
        && words <= 3
        && label.split(' ').next().is_some_and(|first| !STATEMENTS.contains(&first))
        && label.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_')
        && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_.- ".contains(&byte))
}

/// Where the text of a line starts: behind its blanks, and behind a list's dash too. A diff's sign is a blank.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Indent {
    pub blanks: usize,
    pub text: usize,
}

impl Indent {
    pub fn of(line: &str) -> Self {
        let bytes = line.as_bytes();
        let sign = matches!(bytes.first(), Some(b'+')) || (line.starts_with('-') && line[1..].starts_with("  "));
        let run =
            |from: usize, marks: &[u8]| from + bytes[from..].iter().take_while(|byte| marks.contains(byte)).count();
        let blanks = run(usize::from(sign), b" \t");
        let dash = bytes.get(blanks) == Some(&b'-') && matches!(bytes.get(blanks + 1), Some(b' '));
        Self { blanks, text: if dash { run(blanks, b"- \t") } else { blanks } }
    }

    /// Whether a line of this indent stands below one of `header`.
    pub fn is_below(self, header: Self) -> bool {
        // The dashes of a list may stand right below its name.
        self.is_text_of(header)
            || (self.text > header.text && self.blanks == header.blanks && header.text == header.blanks)
    }

    /// The same for the text of `key: |`.
    pub fn is_text_of(self, header: Self) -> bool {
        self.text > header.text && self.blanks > header.blanks
    }
}

/// The object or list that is open.
#[derive(Debug, Clone, Copy)]
struct Brackets {
    depth: usize,
    /// The backslashes in front of its quotes, in JSON inside a JSON string.
    escapes: usize,
}

#[derive(Debug, Clone)]
struct Open {
    kind: Kind,
    indent: Indent,
    brackets: Option<Brackets>,
    /// The indent of `key: |`: every line below it is its value.
    text: Option<Indent>,
}

/// Finds the values below the names of credentials, line by line.
#[derive(Debug, Default, Clone)]
pub(crate) struct CredentialBlocks {
    open: Option<Open>,
}

impl CredentialBlocks {
    /// Add the values of the next line of the text. The start of a `continued` line was read before.
    pub fn read(&mut self, line: &str, continued: bool, values: &mut Vec<Range<usize>>) {
        // Most lines neither stand in a block nor open one.
        if self.open.is_none() && !line.contains(['{', '[']) && !ends_in_colon(line) {
            return;
        }
        let indent = Indent::of(line);
        if line[indent.blanks..].trim().is_empty() {
            return;
        }
        let mut at = 0;
        if let Some(open) = &mut self.open {
            let ends = line[indent.text..].starts_with(['}', ']', ')']);
            // `password:` with `{` on the next line.
            if open.brackets.is_none() && indent == open.indent && line[indent.text..].starts_with(['{', '[']) {
                open.brackets = Some(Brackets { depth: 0, escapes: 0 });
            }
            match open.brackets {
                None if continued => return,
                None if indent.is_below(open.indent) => {
                    open.read_setting(line, indent, values);
                    return;
                }
                Some(_) if continued || indent.text > open.indent.blanks || ends || indent == open.indent => {
                    match open.read_values(line, 0, values) {
                        Some(end) => at = end,
                        None => return,
                    }
                }
                _ => {}
            }
            self.open = None;
        }
        while let Some(bracket) = line[at..].find(['{', '[']).map(|found| at + found) {
            at = bracket + 1;
            let Some((kind, escapes)) = opens_brackets(&line[..bracket]) else { continue };
            if mask_end(&line[bracket..]).is_some() {
                continue;
            }
            let mut open = Open { kind, indent, brackets: Some(Brackets { depth: 0, escapes }), text: None };
            match open.read_values(line, bracket, values) {
                Some(end) => at = end,
                None => {
                    self.open = Some(open);
                    return;
                }
            }
        }
        if ends_in_colon(line)
            && is_bare_key(line)
            && let Some(kind) = named_kind(without_comment(line).trim_end().trim_end_matches(':'))
        {
            self.open = Some(Open { kind, indent, brackets: None, text: None });
        }
    }
}

/// `name: value  # why`
pub(crate) fn without_comment(line: &str) -> &str {
    line.find(" #").map_or(line, |at| &line[..at])
}

fn ends_in_colon(line: &str) -> bool {
    line.trim_end().ends_with(':') || (line.contains(" #") && without_comment(line).trim_end().ends_with(':'))
}

/// Whether a credential's name and its separator stand right in front of a bracket.
fn opens_brackets(before: &str) -> Option<(Kind, usize)> {
    let before = before.trim_end_matches([' ', '\t']);
    let map = before.strip_suffix("=>");
    let label = map.or_else(|| before.strip_suffix([':', '=']))?.trim_end_matches([' ', '\t']);
    let quoted = label.strip_suffix(['"', '\'']);
    // `token => {` starts a function.
    if map.is_some() && quoted.is_none() {
        return None;
    }
    let escapes = quoted.map_or(0, |name| name.bytes().rev().take_while(|byte| *byte == b'\\').count());
    Some((named_kind(label)?, escapes))
}

impl Open {
    /// Add the value of one line of an indented block.
    fn read_setting(&mut self, line: &str, indent: Indent, values: &mut Vec<Range<usize>>) {
        if self.text.is_some_and(|header| indent.is_text_of(header)) {
            let end = line.trim_end().len();
            if !is_already_masked(&line[indent.blanks..end]) {
                values.push(indent.blanks..end);
            }
            return;
        }
        self.text = None;
        let text = &line[indent.text..];
        let separator = [": ", ":\t", "="].iter().filter_map(|mark| text.find(mark)).min();
        // `q7Zp0=xW3vN8` is a password.
        let is_name = |name: &str| !mixes_digits(name) || !name.bytes().any(|byte| byte.is_ascii_lowercase());
        let separator =
            separator.filter(|at| *at <= MAX_NAME_BYTES && (!text[*at..].starts_with('=') || is_name(&text[..*at])));
        let (name, start) = match separator {
            Some(at) => (&text[..at], indent.text + at + 1),
            // `github:` has its values on the next lines.
            None if text.trim_end().ends_with(':') => return,
            // An item of a list, or the value of the block's own name. A sentence is neither.
            None if text.trim().contains(' ') => return,
            None => ("", indent.text),
        };
        let start = start + line[start..].bytes().take_while(|byte| matches!(byte, b' ' | b'\t')).count();
        let value = line[start..].trim_end();
        if value.starts_with(['|', '>']) {
            self.text = Some(indent);
        } else if value.starts_with(['{', '[']) && mask_end(value).is_none() {
            let brackets = Some(Brackets { depth: 0, escapes: 0 });
            Self { brackets, ..self.clone() }.read_values(line, start, values);
        } else {
            let string = value.bytes().next().filter(|quote| matches!(quote, b'"' | b'\''));
            let end = match string.and_then(|quote| string_end(line, start, quote, 0)) {
                Some(end) => end,
                None => start + without_comment(value).trim_end().len(),
            };
            if self.hides(name, &line[start..end]) {
                values.push(start..end);
            }
        }
    }

    /// Add the values of an object or a list from `from` on. Returns where it ends, if it does on this line.
    fn read_values(&mut self, line: &str, from: usize, values: &mut Vec<Range<usize>>) -> Option<usize> {
        let bytes = line.as_bytes();
        let Brackets { mut depth, escapes } = self.brackets?;
        let mut name = 0..0;
        let mut slashes = 0usize;
        let mut at = from;
        while let Some(&byte) = bytes.get(at) {
            let start = at;
            match byte {
                b'\\' => {
                    slashes += 1;
                    at += 1;
                    continue;
                }
                b'[' if at > from && mask_end(&line[at..]).is_some() => at += mask_end(&line[at..]).unwrap_or(1),
                b'{' | b'[' => {
                    depth += 1;
                    at += 1;
                }
                b'}' | b']' => {
                    depth = depth.saturating_sub(1);
                    at += 1;
                    if depth == 0 {
                        return Some(at);
                    }
                }
                b'"' | b'\'' | b'`' if slashes == escapes => {
                    at = string_end(line, at, byte, escapes).unwrap_or(bytes.len());
                }
                byte if is_bare(byte) => at += bytes[at..].iter().take_while(|byte| is_bare(**byte)).count(),
                _ => {
                    at = line.ceil_char_boundary(at + 1);
                    slashes = 0;
                    continue;
                }
            }
            slashes = 0;
            if matches!(byte, b'{' | b'[' | b'}' | b']') {
                continue;
            }
            let quoted = matches!(byte, b'"' | b'\'' | b'`');
            let next = at + bytes[at..].iter().take_while(|byte| matches!(byte, b' ' | b'\t')).count();
            if matches!(bytes.get(next), Some(b':' | b'=')) {
                name = start..at;
            } else {
                let start = start - if quoted { escapes } else { 0 };
                // `load(user1)` and `node.value2` are source code.
                let after = bytes.get(at);
                let code = !quoted
                    && (matches!(after, Some(b'(' | b'['))
                        // `passwords = [certPassword]`
                        || (self.kind == Kind::Passwords && name.is_empty() && !is_mixed(&line[start..at]))
                        || bytes[..start].ends_with(b"(")
                        || is_member(&line[start..at]));
                if !code && self.hides(&line[name.clone()], &line[start..at]) {
                    values.push(start..at);
                }
            }
        }
        self.brackets = Some(Brackets { depth, escapes });
        None
    }

    /// Whether the value of `name` in this block is hidden.
    fn hides(&self, name: &str, value: &str) -> bool {
        let value = value.trim_matches(['"', '\'', '`', '\\', ',']);
        if !value.contains(char::is_alphanumeric)
            || is_constant(value)
            || is_already_masked(value)
            || (value.starts_with(['$', '*', '&', '!']) && !mixes_digits(value))
            || placeholder_end(value).is_some()
            || (is_quantity(value) && self.kind != Kind::Passwords)
            || is_path(value)
            || (is_file_path(value) && self.kind != Kind::Passwords)
            || describes_credential(name)
        {
            return false;
        }
        match self.kind {
            Kind::Passwords => true,
            Kind::Settings => {
                // `secrets:` may be a list of names.
                let named = name.is_empty() && is_listed_name(value);
                !named && value.split_whitespace().any(is_key_word)
            }
            Kind::Tokens => is_key(value),
        }
    }
}

/// `node.value2`: names with a dot between them. A token with a dot mixes letters and digits (`q7Zp0.xW3`).
fn is_member(value: &str) -> bool {
    let value = value.trim_end_matches([',', ';']);
    value.contains('.') && !value.starts_with('.') && !value.split('.').any(mixes_digits)
}

/// A character of a value without quotes in an object.
fn is_bare(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || !byte.is_ascii() || b"_-+/.$#@!%&*~^|?;<>".contains(&byte)
}

/// Where the string ends whose quote is at `start`, with `escapes` backslashes in front of every quote.
fn string_end(line: &str, start: usize, quote: u8, escapes: usize) -> Option<usize> {
    let mut slashes = 0usize;
    for (offset, &byte) in line.as_bytes()[start + 1..].iter().enumerate() {
        match byte {
            b'\\' => slashes += 1,
            byte if byte == quote && slashes % (2 * (escapes + 1)) == escapes => return Some(start + offset + 2),
            _ => slashes = 0,
        }
    }
    None
}

/// An address, whose own credentials have a rule of their own, or the path of a file.
fn is_path(value: &str) -> bool {
    value.contains("://")
        || ["./", "../", "~/"].iter().any(|start| value.starts_with(start))
        || (value.starts_with('/') && value[1..].contains(['/', '.']))
}

/// The path of a key's file: `./ads-key.pem`, `/etc/app/key.json`. In a folder whose name is a word, a file with
/// an ending may have any name: `uploads/2026/a1b2c3d4.png`.
pub(crate) fn is_file_path(value: &str) -> bool {
    let is_ending = |ending: &str| {
        (2..=5).contains(&ending.len())
            && ending.starts_with(|ch: char| ch.is_ascii_lowercase())
            && ending.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    };
    // `src/{token => secret}/v1beta1.ts` in a list of renamed files.
    let is_word = |folder: &str| {
        let folder = folder.trim_end_matches('}');
        folder.len() >= 3 && folder.bytes().all(|byte| byte.is_ascii_alphabetic())
    };
    let named = || {
        let Some((folders, (_, ending))) =
            value.rsplit_once('/').and_then(|(folders, file)| Some((folders, file.rsplit_once('.')?)))
        else {
            return false;
        };
        is_ending(ending) && folders.split('/').any(is_word)
    };
    !value.contains("://") && (named() || (is_path(value) && !value.split(['/', '.', '-', '_']).any(is_opaque)))
}

/// One long word that no person wrote: digits between letters, or letters of both cases with digits.
fn is_key(value: &str) -> bool {
    let has = |class: fn(&u8) -> bool| value.as_bytes().iter().any(class);
    let word = value.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_-.+/=|:".contains(&byte));
    let cases = has(u8::is_ascii_uppercase) && has(u8::is_ascii_lowercase) && mixes_digits(value);
    let long = value.len() >= 20 && value.as_bytes().windows(2).filter(|pair| mixes(pair)).count() >= 2;
    word && value.len() >= 12 && (cases || long)
}

fn mixes(pair: &[u8]) -> bool {
    pair[0].is_ascii_digit() && pair[1].is_ascii_alphabetic()
}

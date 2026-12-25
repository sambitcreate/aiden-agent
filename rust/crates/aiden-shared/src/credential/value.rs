//! Where the value of a named credential starts and ends: one reader for every redactor.
//!
//! A credential's name ([`crate::credential_names`]) says little about what follows it: another
//! setting on the next line, an object, a string with quotes of its own, a word of an `env` print
//! that may hold `,` and `;`, source code, or a sentence. A value that is read too short shows the
//! rest of a secret, and one that is read too long hides ordinary text.
//!
//! No text is read twice for two names, or only up to a bound: the text may be hostile.

use std::ops::Range;

use crate::credential_names::{has_plain_words, is_ordinary_sentence, name_words};
use crate::js::is_js_whitespace;

/// The most bytes of an object or a list that are read to find its end.
const MAX_BRACKET_BYTES: usize = 16 * 1024;
/// Backslashes in front of a quote in JSON inside a JSON string, four levels deep. More is hostile
/// text, in which every deeper quote would be searched to the end again.
pub(crate) const MAX_ESCAPES: usize = 15;
/// The longest name or expression in source code that is looked at.
const MAX_CODE_BYTES: usize = 200;

/// The length of the longest escaped character, `\u0026`.
pub(crate) const MAX_ESCAPE_BYTES: usize = 6;

pub(crate) const LINE_ENDS: [char; 4] = ['\n', '\r', '\u{2028}', '\u{2029}'];

/// How many bytes at `start` belong to an escaped character (`\n`, `\u0026`, `\x0a`, `%26`) whose mark
/// is in front of them. The word behind it starts after them.
pub(crate) fn escape_rest(bytes: &[u8], start: usize) -> usize {
    let hex = |from: usize, digits: usize| {
        bytes.get(from..from + digits).is_some_and(|found| found.iter().all(u8::is_ascii_hexdigit))
    };
    let before = |back: usize| start.checked_sub(back).map(|at| bytes[at]);
    match (before(1), bytes.get(start)) {
        (Some(b'\\'), Some(b'n' | b'r' | b't')) => 1,
        (Some(b'\\'), Some(b'u')) if hex(start + 1, 4) => 5,
        (Some(b'\\'), Some(b'x')) if hex(start + 1, 2) => 3,
        (Some(b'%'), _) if hex(start, 2) => 2,
        (Some(_), _) if before(2) == Some(b'%') && hex(start - 1, 2) => 1,
        _ => 0,
    }
}

/// Whether a word starts at `at`: no letter or digit stands in front of it, except the end of an
/// escaped character (`HOST=a\ntoken=…` in a JSON string).
pub(crate) fn starts_word(bytes: &[u8], at: usize) -> bool {
    let Some(before) = at.checked_sub(1).map(|before| bytes[before]) else { return true };
    if !before.is_ascii_alphanumeric() {
        return true;
    }
    if !bytes[at.saturating_sub(MAX_ESCAPE_BYTES)..at].iter().any(|byte| matches!(byte, b'\\' | b'%')) {
        return false;
    }
    // From the shortest escape (`\n`) to the longest (`\u0026`).
    (1..=5).any(|length| at.checked_sub(length).is_some_and(|start| start > 0 && escape_rest(bytes, start) == length))
}

/// Where the word that ends in a name at `name` starts: `DB_PASSWORD` for `PASSWORD`.
fn word_start(bytes: &[u8], name: usize) -> usize {
    let run = bytes[..name].iter().rev().take(128).take_while(|byte| byte.is_ascii_alphanumeric() || **byte == b'_');
    let start = name - run.count();
    (start + escape_rest(bytes, start)).min(name)
}

/// The blanks at `at`, as a place behind them.
fn skip_blanks(text: &str, at: usize) -> usize {
    at + text.as_bytes()[at..].iter().take_while(|byte| matches!(byte, b' ' | b'\t')).count()
}

fn skip_whitespace(text: &str, at: usize) -> usize {
    text.len() - text[at..].trim_start_matches(is_js_whitespace).len()
}

pub(crate) fn line_end(text: &str, at: usize) -> usize {
    text[at..].find(LINE_ENDS).map_or(text.len(), |end| at + end)
}

/// What the masks of main and of this app say behind `[redacted `.
const MASK_KINDS: &[&str] = &[
    "absolute path",
    "authorization",
    "control-split text",
    "credential",
    "diagnostic",
    "email",
    "encoded text",
    "environment value",
    "id",
    "key material",
    "markdown content",
    "mcp credential",
    "path",
    "private key",
    "text",
    "token",
    "url",
];

/// `***`, `****d974` or a placeholder: what somebody masked already.
pub(crate) fn is_already_masked(value: &str) -> bool {
    let value = value.strip_prefix(['"', '\'']).unwrap_or(value);
    let shown = value.trim_start_matches('*');
    if value.len() - shown.len() >= 3 {
        // The last characters may be shown. A longer rest is not.
        let last = shown.bytes().take_while(u8::is_ascii_alphanumeric).count();
        let ends =
            |ch: char| is_js_whitespace(ch) || matches!(ch, '"' | '\'' | '`' | ',' | ';' | ')' | '}' | ']' | '<');
        let rest = &shown[last..];
        return last <= 6
            && (rest.is_empty() || rest.starts_with(ends) || rest.starts_with(['.', '&', '@', '\\', '|']));
    }
    mask_end(value).is_some()
}

/// Where the mask ends that `value` starts with.
pub(crate) fn mask_end(value: &str) -> Option<usize> {
    // The longest mask has 30 characters.
    let end = value.bytes().take(40).position(|byte| byte == b']')?;
    let mask = value[..end].strip_prefix('[')?;
    let kind = mask.split_at_checked("redacted ".len()).filter(|(word, _)| word.eq_ignore_ascii_case("redacted "));
    let known = match kind {
        Some((_, kind)) => MASK_KINDS.iter().any(|known| kind.eq_ignore_ascii_case(known)),
        None => ["redacted", "withheld", "credential redacted"].iter().any(|word| mask.eq_ignore_ascii_case(word)),
    };
    known.then_some(end + 1)
}

/// What stands behind the mask that a value starts with, in quotes or behind `Bearer`: the quote that was
/// opened, whether it is closed, and the rest.
fn behind_mask(value: &str) -> Option<(Option<char>, bool, &str)> {
    let quote = value.chars().next().filter(|first| matches!(first, '"' | '\''));
    let shown = &value[quote.map_or(0, char::len_utf8)..];
    let scheme = shown.split_at_checked("Bearer ".len()).filter(|(word, _)| word.eq_ignore_ascii_case("bearer "));
    let shown = scheme.map_or(shown, |(_, shown)| shown);
    let rest = &shown[mask_end(shown)?..];
    let closed = quote.and_then(|quote| rest.strip_prefix(quote));
    Some((quote, closed.is_some(), closed.unwrap_or(rest)))
}

/// A string that is closed has no more to hide. Its neighbours have names of their own.
fn is_ended(rest: &str) -> bool {
    rest.trim_start_matches([' ', '\t']).starts_with([',', '}', ']'])
}

fn has_no_word(ch: char) -> bool {
    ch.is_ascii_punctuation() || ch.is_whitespace()
}

/// Whether a value is a mask and nothing else.
pub(crate) fn is_only_mask(value: &str) -> bool {
    behind_mask(value).is_some_and(|(_, closed, rest)| closed && is_ended(rest) || rest.chars().all(has_no_word))
}

/// Whether the value that starts `text` is a mask, with nothing else on its line.
pub(crate) fn is_masked_line(text: &str) -> bool {
    behind_mask(text).is_some_and(|(quote, closed, rest)| {
        let mut line = rest.chars().take_while(|ch| !matches!(ch, '\r' | '\n'));
        closed && is_ended(rest) || closed == quote.is_some() && line.all(has_no_word)
    })
}

/// Whether the text at `at` starts with a setting of its own (`HOST=a`, `user: bob`, `- name: x`).
pub(crate) fn starts_setting(text: &str, at: usize) -> bool {
    let bytes = text.as_bytes();
    let mut at = at;
    for lead in ["- ", "export "] {
        if text[at..].starts_with(lead) {
            at = skip_blanks(text, at + lead.len());
        }
    }
    let quoted = matches!(bytes.get(at), Some(b'"' | b'\''));
    at += usize::from(quoted);
    if !bytes.get(at).is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_') {
        return false;
    }
    let mut end = at;
    for word in 0..3 {
        // `User name: bob`.
        let from = if word == 0 { at } else { end + 1 };
        let length = bytes[from.min(bytes.len())..]
            .iter()
            .take(65)
            .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-' | b'$'))
            .count();
        if length == 0 || length > 64 {
            return false;
        }
        end = from + length;
        if bytes.get(end) != Some(&b' ') || matches!(bytes.get(end + 1), Some(b'=' | b':' | b' ')) {
            break;
        }
    }
    let name = &text[at..end];
    if quoted {
        end += usize::from(matches!(bytes.get(end), Some(b'"' | b'\'')));
    }
    let separator = skip_blanks(text, end);
    let next = bytes.get(separator + 1);
    match bytes.get(separator) {
        Some(b':') => quoted || next.is_none_or(u8::is_ascii_whitespace),
        // `cTdacDB4=` and `cTdacA==` are Base64, `HOST=` is an empty setting.
        Some(b'=') if !name.contains(' ') => match next {
            Some(b'=') => false,
            None | Some(b'\n' | b'\r') => !name.bytes().any(|byte| byte.is_ascii_lowercase()),
            Some(_) => true,
        },
        _ => false,
    }
}

/// The marks and tags between a separator and its value: `**Password:** x`, `!!str x`, `&anchor x`.
pub(crate) fn skip_marks(text: &str, value: usize, yaml: bool) -> usize {
    for mark in ["**", "__", "~~", "*", "_"] {
        if let Some(rest) = text[value..].strip_prefix(mark)
            && rest.starts_with(is_js_whitespace)
        {
            return skip_whitespace(text, value + mark.len());
        }
    }
    let mut at = value;
    // `<b>Password:</b> <code>x</code>`, but not `<password>`, which waits for a value.
    while let Some(length) = text[at..].strip_prefix('<').and_then(html_tag_end) {
        let next = at + 1 + length;
        if text[at..].starts_with("</") {
            at = skip_blanks(text, next);
            continue;
        }
        if text[next..].is_empty() || text[next..].starts_with(is_js_whitespace) {
            break;
        }
        at = next;
    }
    while yaml && text[at..].starts_with(['!', '&']) && !is_reference_type(&text[at..]) {
        let anchor = text[at..].starts_with('&');
        let class = |byte: &u8| {
            if anchor { byte.is_ascii_alphanumeric() || b"&_-".contains(byte) } else { byte.is_ascii_graphic() }
        };
        let tag = text[at..].bytes().take(65).take_while(class).count();
        let next = skip_blanks(text, at + tag);
        if !(2..=64).contains(&tag) || next == at + tag {
            break;
        }
        at = next;
    }
    at
}

/// Where a tag without attributes ends whose `<` is in front of `rest`: `/b>`, `br/>`.
fn html_tag_end(rest: &str) -> Option<usize> {
    const TAGS: [&str; 14] =
        ["b", "br", "code", "dd", "dt", "em", "i", "kbd", "p", "pre", "span", "strong", "td", "tt"];
    let end = rest.bytes().take(9).position(|byte| byte == b'>')?;
    TAGS.contains(&rest[..end].trim_matches('/')).then_some(end + 1)
}

/// `false` and `null` at the end of a setting: no credential (`persist-credentials: false`).
fn is_truth_value(value: &str) -> bool {
    ["true", "false", "null", "undefined", "None"].iter().any(|word| {
        value.strip_prefix(word).is_some_and(|rest| {
            let behind = rest.trim_start_matches([' ', '\t']);
            behind.is_empty()
                || behind.starts_with(['\r', '\n', ',', ';', '}', ')', ']'])
                || (behind.len() < rest.len() && behind.starts_with('#'))
        })
    })
}

/// The members of a type in source code: `{ path; kind; parts?: Parts }`.
fn is_type_literal(text: &str, start: usize) -> bool {
    let inside = &text[start..text.floor_char_boundary(start + MAX_CODE_BYTES)];
    let inside = inside.split_inclusive('}').next().unwrap_or_default();
    inside.starts_with('{') && inside.contains(';') && !inside.contains(['"', '\'', '`', '=']) && !is_mixed(inside)
}

/// Whether the value is source code that names a type, a function or a path instead of a secret.
fn is_code(text: &str, separator: &str, value: usize) -> bool {
    const TYPES: [&str; 12] = [
        "any",
        "bool",
        "boolean",
        "never",
        "number",
        "str",
        "string",
        "String",
        "undefined",
        "unknown",
        "void",
        "usize",
    ];
    let rest = &text[value..];
    // `typeof token === "string"`
    if separator.contains("==")
        && let Some(word) = rest.strip_prefix(['"', '\''])
    {
        let end = word.bytes().take_while(u8::is_ascii_lowercase).count();
        if TYPES.contains(&&word[..end]) && word[end..].starts_with(['"', '\'']) {
            return true;
        }
    }
    // `Token::new()` is a path.
    if separator.ends_with(':') && rest.starts_with(':') {
        return true;
    }
    // Code has a blank behind the separator, `DB_PASSWORD=pw(1)` has none.
    if !separator.ends_with([' ', '\t']) {
        return false;
    }
    let rest = &rest[..rest.floor_char_boundary(MAX_CODE_BYTES)];
    let word = rest.bytes().take_while(|byte| byte.is_ascii_alphabetic()).count();
    let after = &rest[word..];
    if separator.contains(':')
        && TYPES.contains(&&rest[..word])
        && (after.is_empty()
            || after.starts_with([';', ',', ')', '}', '\n', '\r', '['])
            || after.starts_with(" |")
            || after.starts_with(" }"))
    {
        return true;
    }
    let mut rest = rest;
    if rest.starts_with("typeof ") || is_generic_type(separator, rest) {
        return true;
    }
    // `"a".repeat(64)`
    if rest.starts_with(['"', '\'']) && rest.get(3..).is_some_and(|call| call.starts_with(".repeat(")) {
        return true;
    }
    for keyword in ["await ", "async ", "new "] {
        rest = rest.strip_prefix(keyword).unwrap_or(rest);
    }
    // `Some(Arc::new(move || call()))`, but not `Some("x")`.
    rest = rest.strip_prefix("Some(").filter(|inner| inner.contains("::")).unwrap_or(rest);
    let path = rest.bytes().take_while(|byte| byte.is_ascii_alphabetic() || matches!(byte, b'.' | b'_' | b':')).count();
    let Some(call) = rest[path..].strip_prefix('(') else { return false };
    let name = &rest[..path];
    let long = name.contains(['.', '_', ':']) || name[1.min(path)..].bytes().any(|byte| byte.is_ascii_uppercase());
    let line = &call[..line_end(call, 0)];
    // `createSender({` goes on in the next lines.
    let open = || long.then_some((line, ""));
    let Some((arguments, after)) = line.split_once(')').or_else(open).or_else(|| call.split_once(')')) else {
        return false;
    };
    if path == 0 {
        // `() => {}` and `(id: string) => id`.
        return after.trim_start().starts_with("=>");
    }
    // `hunter(q7Zp0)` is a password.
    // `path.join(root, "id")` works on something else than its strings.
    let member = name.contains(['.', ':']) && !arguments.starts_with(['"', '\'', '`']);
    let plain = name == "Symbol"
        || (member || !arguments.contains(['"', '\'', '`', '(']))
            && !arguments.split(|ch: char| !ch.is_ascii_alphanumeric()).any(mixes_digits);
    path >= 3 && plain && (after.is_empty() || after.starts_with([';', ',', ')', '}', '.', '\n', '\r', '?', ' ']))
}

/// `LazyLock<Option<Regex>> =`: a type with parameters, behind the colon of a declaration.
fn is_generic_type(separator: &str, rest: &str) -> bool {
    let name = rest.bytes().take_while(|byte| byte.is_ascii_alphabetic() || matches!(byte, b'_' | b':')).count();
    let class = |byte: &u8| byte.is_ascii_alphanumeric() || b"_:<>, &[]()'".contains(byte);
    let length = rest.bytes().take_while(class).count();
    let written = rest[..length].trim_end();
    let behind = &rest[length..];
    let ends = behind.is_empty() || behind.starts_with(['=', ';', '{', '}', '\r', '\n']);
    let generic = name > 0 && rest[name..].starts_with('<') && written.ends_with(['>', ',', ')']) && ends;
    separator.contains(':') && (generic || is_reference_type(rest)) && !mixes_digits(written)
}

/// `&str`, `&[u8]`, `&mut Token`: the type of a parameter in Rust.
fn is_reference_type(rest: &str) -> bool {
    let Some(kind) = rest.strip_prefix('&') else { return false };
    let kind = kind.strip_prefix("mut ").unwrap_or(kind).trim_start_matches('[');
    let length = kind.bytes().take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b':')).count();
    let known =
        matches!(&kind[..length], "str" | "u8" | "dyn" | "impl" | "self") || kind.starts_with(char::is_uppercase);
    let behind = kind[length..].trim_start_matches(']');
    known && (behind.is_empty() || behind.starts_with([',', ')', ';', '<', ' ', '\r', '\n']))
}

/// Whether a letter follows a digit, as in no name of a variable that is not generated: `q7Zp0`, not `user1`.
pub(crate) fn mixes_digits(word: &str) -> bool {
    word.as_bytes().windows(2).any(|pair| pair[0].is_ascii_digit() && pair[1].is_ascii_alphabetic())
}

/// Whether letters and digits stand in one word: what a value looks like and a word of a sentence does not.
pub(crate) fn is_mixed(value: &str) -> bool {
    value.split(|ch: char| !ch.is_ascii_alphanumeric()).any(|word| {
        word.bytes().any(|byte| byte.is_ascii_digit()) && word.bytes().any(|byte| byte.is_ascii_alphabetic())
    })
}

/// `<your password here>`: words in angle brackets that ask for a value. `${{ secrets.DEPLOY_TOKEN }}` names one.
pub(crate) fn placeholder_end(value: &str) -> Option<usize> {
    if let Some(inside) = value.strip_prefix("${{") {
        let named = |byte: &u8| byte.is_ascii_alphabetic() || matches!(byte, b' ' | b'_' | b'.' | b'-');
        let length = inside.bytes().take(128).take_while(named).count();
        return (inside[..length].contains('.') && inside[length..].starts_with("}}")).then_some(length + 5);
    }
    let inside = value.strip_prefix('<')?;
    let length = inside
        .bytes()
        .take(65)
        .take_while(|byte| byte.is_ascii_alphabetic() || matches!(byte, b' ' | b'_' | b'-' | b'.' | b'\''))
        .count();
    ((2..=64).contains(&length) && inside[length..].starts_with('>')).then_some(length + 2)
}

/// Whether the text behind a `,` or `;` in a bare value is something else than the rest of the value: a
/// setting (`Password=a;Timeout=3`), an address, a string, or the next statement of source code.
/// `compact` says that the value's own name has no blank behind its `:`, so its neighbour has none either.
fn starts_neighbour(text: &str, at: usize, value: &str, compact: bool) -> bool {
    let bytes = text.as_bytes();
    let rest = &text[at..];
    if rest.is_empty()
        || rest.starts_with(is_js_whitespace)
        || rest.starts_with(['"', '\'', '`', '\\', '[', '{', '(', ']', '}', ')'])
        || starts_setting(text, at)
    {
        return true;
    }
    let run =
        |from: usize, class: fn(&u8) -> bool| bytes[from..].iter().take(65).take_while(|byte| class(byte)).count();
    let name = run(at, |byte| byte.is_ascii_alphanumeric() || b"_.-$".contains(byte));
    let first = bytes[at];
    if name > 64 || !(first.is_ascii_alphabetic() || matches!(first, b'_' | b'$')) {
        return false;
    }
    let word = &rest[..name];
    match bytes.get(at + name) {
        // `https://…`, and `host:a` beside `token:b`.
        Some(b':') => compact || rest[name..].starts_with("://"),
        // `;User Id=sa`, `;Initial Catalog=x`.
        Some(b' ') => {
            let second = run(at + name + 1, u8::is_ascii_alphabetic);
            let named = bytes.get(at + name + 1 + second) == Some(&b'=');
            let title = first.is_ascii_uppercase() || word.eq_ignore_ascii_case("user");
            (named && title && second > 0) || (is_statement(word) && !mixes_digits(value))
        }
        // `t.token=e;r(n)`
        Some(b'(') => !is_mixed(value) && !is_mixed(word),
        _ => is_statement(word) && !is_mixed(value),
    }
}

fn is_statement(word: &str) -> bool {
    ["break", "case", "const", "continue", "delete", "else", "function", "let", "new", "return", "throw", "var", "void"]
        .contains(&word)
}

/// The end of a bare value that the name of a credential owns. A password holds every character, so `,`,
/// `;`, `<` and `>` end it only where something else starts behind them.
fn owned_value_end(text: &str, name: &Range<usize>, value: usize) -> usize {
    let bytes = text.as_bytes();
    let compact = text[name.end..value].ends_with(':');
    for (offset, ch) in text[value..].char_indices() {
        let at = value + offset;
        let next = at + ch.len_utf8();
        let rest = &text[next..];
        // The start of a long value says enough: it may have thousands of these marks.
        let start = || &text[value..text.floor_char_boundary(at.min(value + MAX_CODE_BYTES))];
        let ends = match ch {
            ',' | ';' => offset == 0 || starts_neighbour(text, next, start(), compact),
            '<' => starts_tag(rest),
            '>' => {
                offset == 0
                    || rest.is_empty()
                    || rest.starts_with(is_js_whitespace)
                    || rest.starts_with(['<', ',', ';', ')', ']', '}', '"', '\'', '`', '|'])
            }
            '&' => {
                let name =
                    rest.bytes().take_while(|byte| byte.is_ascii_alphanumeric() || b"_.%+-".contains(byte)).count();
                name > 0 && bytes.get(next + name) == Some(&b'=')
            }
            ch => is_js_whitespace(ch),
        };
        if ends {
            return at;
        }
    }
    text.len()
}

/// Whether the value of a string `NAME=value` is all of it: an environment variable's, an argument's, and a
/// password's when no other setting follows. A token has no blanks.
fn may_hold_blanks(text: &str, name: &Range<usize>, value: &str) -> bool {
    let start = word_start(text.as_bytes(), name.start);
    let word = &text[start..name.end];
    let environment = !word.bytes().any(|byte| byte.is_ascii_lowercase());
    if environment || text[..start].ends_with("--") || text[start..].starts_with("--") {
        return true;
    }
    let last = name_words(word).pop().unwrap_or_default();
    let phrase = ["pass", "password", "passphrase", "passwd", "pwd"].iter().any(|kind| last.ends_with(kind));
    phrase && value.len() <= 80 && !value.contains(['=', ':']) && value.split_whitespace().count() <= 7
}

/// Whether `rest` is a tag behind its `<`: `/password>`, `br>`.
fn starts_tag(rest: &str) -> bool {
    let name = rest.trim_start_matches('/');
    let length = name.bytes().take(17).take_while(u8::is_ascii_alphanumeric).count();
    rest.starts_with('/')
        || ((1..=16).contains(&length)
            && !mixes_digits(&name[..length])
            && name[length..].trim_start_matches('/').starts_with('>'))
}

/// The end of the string that opens right in front of the name of `value`: `"DB_PASSWORD=a b"`,
/// `'--password=a b'`. `None` without such a quote, or when the string does not end on this line.
fn enclosing_string_end(text: &str, name: &Range<usize>, value: usize) -> Option<(usize, bool)> {
    let bytes = text.as_bytes();
    let word = bytes[..name.start]
        .iter()
        .rev()
        .take(128)
        .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        .count();
    let opening = name.start - word;
    let quote = opening.checked_sub(1).map(|at| bytes[at]).filter(|byte| matches!(byte, b'"' | b'\''))?;
    let depth = bytes[..opening - 1].iter().rev().take(MAX_ESCAPES + 1).take_while(|byte| **byte == b'\\').count();
    // `"cookie": "a=1"` quotes the name alone.
    if depth > MAX_ESCAPES || !text[name.end..value].trim_start().starts_with([':', '=']) {
        return None;
    }
    let mut slashes = 0usize;
    for (offset, ch) in text[value..].char_indices() {
        let at = value + offset;
        if ch == '\\' {
            slashes += 1;
            continue;
        }
        if ch == char::from(quote) && slashes <= depth {
            return Some((at - slashes, true));
        }
        if LINE_ENDS.contains(&ch) {
            return Some((at, false));
        }
        slashes = 0;
    }
    Some((text.len(), false))
}

/// Where the string around a header ends: `-H 'Cookie: a=1'`.
pub(crate) fn header_string_end(text: &str, name: &Range<usize>, value: usize) -> Option<usize> {
    // In `'Cookie: 'a=1''` the shell joins two strings.
    let joined =
        text[value..].starts_with(['"', '\'']) && text[value + 1..].starts_with(|ch: char| ch.is_alphanumeric());
    enclosing_string_end(text, name, value).filter(|(_, closed)| *closed && !joined).map(|(end, _)| end)
}

/// The end of a run of bare value characters: up to whitespace, `,;<>`, or a new `&name=`.
pub(crate) fn bare_value_end(text: &str, start: usize) -> usize {
    for (offset, ch) in text[start..].char_indices() {
        let at = start + offset;
        if is_js_whitespace(ch) || matches!(ch, ',' | ';' | '<' | '>') {
            return at;
        }
        if ch == '&' {
            let name = text[at + 1..]
                .bytes()
                .take_while(|byte| byte.is_ascii_alphanumeric() || b"_.%+-".contains(byte))
                .count();
            if name > 0 && text.as_bytes().get(at + 1 + name) == Some(&b'=') {
                return at;
            }
        }
    }
    text.len()
}

/// The end of the value of an environment variable (`DB_PASSWORD=a,b;c`): it may hold everything but
/// white space. `None` for another kind of assignment, such as a URL's or a connection string's.
fn environment_value_end(text: &str, name: &Range<usize>, value: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let start = word_start(bytes, name.start);
    let word = &bytes[start..name.end];
    if &text[name.end..value] != "="
        || word.iter().any(u8::is_ascii_lowercase)
        || (start > 0 && matches!(bytes[start - 1], b'?' | b'&' | b';' | b','))
    {
        return None;
    }
    let mut end = text.len();
    for (offset, ch) in text[value..].char_indices() {
        let next = bytes.get(value + offset + ch.len_utf8());
        // The quote of a string around the assignment.
        let closes = matches!(ch, '"' | '\'')
            && next.is_none_or(|next| next.is_ascii_whitespace() || matches!(next, b',' | b';' | b'}' | b']' | b')'));
        if is_js_whitespace(ch) || closes {
            end = value + offset;
            break;
        }
    }
    // The backslash belongs to the quote behind it.
    if bytes.get(end).is_some_and(|byte| matches!(byte, b'"' | b'\'')) {
        end = value + text[value..end].trim_end_matches('\\').len();
    }
    let kept = text[value..end].trim_end_matches([',', ';']).len();
    Some(value + if kept == 0 { end - value } else { kept })
}

/// The end of the plain string whose quote is at `start`, also when it goes on in the next line.
fn quoted_value_end(text: &str, start: usize) -> Option<usize> {
    let mut chars = text[start..].char_indices();
    let (_, quote) = chars.next().filter(|(_, ch)| matches!(ch, '"' | '\''))?;
    while let Some((offset, ch)) = chars.next() {
        if ch == '\\' {
            // `\\.` does not cross a line end.
            chars.next().filter(|(_, ch)| !LINE_ENDS.contains(ch))?;
        } else if ch == quote {
            return Some(start + offset + 1);
        }
    }
    None
}

/// The end of a quoted value whose quotes carry backslashes, as in JSON inside a JSON string.
fn escaped_quoted_value_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let depth = bytes[start..].iter().take_while(|byte| **byte == b'\\').count();
    let quote =
        *bytes.get(start + depth).filter(|byte| (1..=MAX_ESCAPES).contains(&depth) && matches!(byte, b'"' | b'\''))?;
    let mut slashes = 0usize;
    for (offset, &byte) in bytes[start + depth + 1..].iter().enumerate() {
        let at = start + depth + 1 + offset;
        if byte == b'\\' {
            slashes += 1;
            continue;
        }
        // Fewer backslashes close a string around this one, which stays readable. More belong to a quote
        // inside it, or are backslashes of the value.
        if byte == quote && slashes < depth {
            return Some(at - slashes);
        }
        if byte == quote && slashes % (2 * (depth + 1)) == depth {
            return Some(at + 1);
        }
        if matches!(byte, b'\n' | b'\r') {
            return None;
        }
        slashes = 0;
    }
    None
}

/// Whether a string opens at `start`, and where its quote is. Languages write letters in front of it:
/// `b'…'`, `$'…'`, `Some("…")`.
fn string_quote(text: &str, start: usize) -> Option<usize> {
    let rest = &text.as_bytes()[start..];
    let lead = rest.iter().take(8).position(|byte| matches!(byte, b'"' | b'\'' | b'`'))?;
    let letters = lead <= 2 && rest[..lead].iter().all(|byte| b"bBrRfFuU".contains(byte));
    (letters || [b"$".as_slice(), b"@", b"r#", b"Some("].contains(&&rest[..lead])).then_some(start + lead)
}

/// The quote of the string that `text` opens at `value`, when the string does not end in it.
pub(crate) fn open_quote(text: &str, value: usize) -> Option<&str> {
    let at = string_quote(text, value).filter(|at| text.as_bytes()[*at] != b'`')?;
    if ValueReader::default().string_end(text, value).is_some() {
        return None;
    }
    let quote = &text[at..=at];
    Some(if text[at..].starts_with(&quote.repeat(3)) { &text[at..at + 3] } else { quote })
}

fn rest_opens(text: &str, at: usize) -> bool {
    matches!(text.as_bytes().get(at), Some(b'{' | b'['))
}

/// Reads the values of one text.
#[derive(Default)]
pub(crate) struct ValueReader {
    /// The text was cut, so a string or an object without an end goes on behind it.
    cut: bool,
    /// Bytes that were read for a bracket without an end.
    wasted: usize,
    /// The last escaped string line that was measured: its depth and its place.
    line: (usize, Range<usize>),
}

impl ValueReader {
    pub fn new(cut: bool) -> Self {
        Self { cut, ..Self::default() }
    }

    /// Where the value of `name` starts, when the text behind its separator starts at `value`. `None`
    /// when there is no value: another setting on the next line, source code, or a sentence.
    pub fn start(&self, text: &str, name: &Range<usize>, value: usize) -> Option<usize> {
        let separator = &text[name.end..value];
        let on_next_line = |from: usize, to: usize| text[from..to].contains(LINE_ENDS);
        if value >= text.len() || (on_next_line(name.end, value) && starts_setting(text, value)) {
            return None;
        }
        // `these secrets:` with a table below.
        let statement = || {
            let letters = text.as_bytes()[value..].iter().take(9).take_while(|byte| byte.is_ascii_lowercase()).count();
            is_statement(&text[value..value + letters]) && !text[value + letters..].starts_with(['-', '_', '\r', '\n'])
        };
        if on_next_line(name.end, value) && (text[value..].starts_with("| ") || statement()) {
            return None;
        }
        let start = skip_marks(text, value, separator.contains(':'));
        if start >= text.len() || (on_next_line(value, start) && starts_setting(text, start)) {
            return None;
        }
        // `"node_modules/cookie": {` is a path.
        if rest_opens(text, start) && text[..word_start(text.as_bytes(), name.start)].ends_with(['/', '@']) {
            return None;
        }
        // `type DesignToken = { name: string }`, `const grant: Credential = { … }`
        let before = &text[..word_start(text.as_bytes(), name.start)];
        let is_type = before.ends_with("type ") || (before.ends_with(": ") && separator.trim() == "=");
        if rest_opens(text, start) && (is_type || is_type_literal(text, start)) {
            return None;
        }
        // `DB_PASSWORD=<your password here>` waits for a value.
        if placeholder_end(&text[start..]).is_some() || is_truth_value(&text[start..]) {
            return None;
        }
        let sentence = || {
            let words = name_words(&text[word_start(text.as_bytes(), name.start)..name.end]);
            let last = words.last().map_or("", String::as_str);
            let text = &text[start..text.floor_char_boundary(start + MAX_CODE_BYTES)];
            !last.starts_with("pass")
                && !matches!(last, "cookie" | "authorization")
                && (is_ordinary_sentence(text) || (separator.contains("**") && has_plain_words(text)))
        };
        // `resolveFieldSecrets: resolveStoredFieldSecrets,` names a function.
        let function = || {
            const VERBS: [&str; 8] = ["create", "fetch", "find", "get", "load", "make", "read", "resolve"];
            let rest = &text[start..text.floor_char_boundary(start + MAX_CODE_BYTES)];
            let length = rest.bytes().take_while(|byte| byte.is_ascii_alphabetic() || *byte == b'_').count();
            let words = name_words(&text[word_start(text.as_bytes(), name.start)..name.end]);
            words.first().is_some_and(|word| VERBS.contains(&word.as_str()))
                && name_words(&rest[..length]).len() > 1
                && rest[length..].starts_with([',', ';', ')', '}'])
        };
        let sentence = text.as_bytes()[start].is_ascii_alphabetic() && (sentence() || function());
        (!sentence && !is_code(text, separator, start)).then_some(start)
    }

    /// Where the value that starts at `value` ends, or `None` when it has no text, or is an object whose
    /// own names have to be read.
    pub fn end(&mut self, text: &str, name: &Range<usize>, value: usize) -> Option<usize> {
        let rest = &text[value..];
        if rest.starts_with(['"', '\'', '`', '\\', '[', '{']) || !text[name.end..value].contains(['=', ':']) {
            return self.value_end(text, name, value);
        }
        // `"DB_PASSWORD=a b"`, `'--password=a b'`: the value ends with the string around it.
        let around = enclosing_string_end(text, name, value).filter(|(_, closed)| *closed || self.cut);
        let Some((close, _)) = around.filter(|(close, _)| *close > value) else {
            return self.value_end(text, name, value);
        };
        if &text[name.end..value] == "=" && may_hold_blanks(text, name, &text[value..close]) {
            return Some(close);
        }
        self.value_end(text, name, value).map(|end| end.min(close))
    }

    fn value_end(&mut self, text: &str, name: &Range<usize>, value: usize) -> Option<usize> {
        let rest = &text[value..];
        let scheme = [5usize, 6]
            .into_iter()
            .zip(["basic", "bearer"])
            .find(|(length, name)| rest.get(..*length).is_some_and(|head| head.eq_ignore_ascii_case(name)));
        if let Some((length, _)) = scheme {
            let gap = skip_whitespace(text, value + length);
            let separator = text[gap..].starts_with([':', '=']);
            let credential = if separator { skip_whitespace(text, gap + 1) } else { gap };
            let end = bare_value_end(text, credential);
            if end > credential {
                return Some(end);
            }
            if separator {
                return Some(gap + 1);
            }
        }
        if let Some(end) = self.string_end(text, value) {
            return Some(end);
        }
        if rest.starts_with("- ")
            && text[name.end..value].contains(LINE_ENDS)
            && let Some(end) = list_lines_end(text, value)
        {
            return Some(end);
        }
        if rest.starts_with(['{', '[']) {
            if let Some(end) = self.bracket_end(text, value) {
                // `[a]b` is one word.
                let goes_on = text[end..].starts_with(|ch: char| {
                    !is_js_whitespace(ch) && !matches!(ch, ',' | ';' | '<' | '>' | ')' | '}' | ']' | '"' | '\'' | '\\')
                });
                return Some(if goes_on { bare_value_end(text, end) } else { end });
            }
            // Too long to be read as a whole: the names in it are read one by one.
            let stop = bare_value_end(text, value);
            if stop == value + 1 || text[value..stop].contains(':') || text[skip_blanks(text, stop)..].starts_with(':')
            {
                return None;
            }
        }
        let end = environment_value_end(text, name, value).unwrap_or_else(|| {
            let end = owned_value_end(text, name, value);
            password_words_end(text, name, end).unwrap_or(end)
        });
        (end > value).then_some(end)
    }

    /// The next value of the same name behind one that ends at `end`: `"old" -> "new"` in a plan, a diff or a
    /// map.
    pub fn changed_value(&mut self, text: &str, name: &Range<usize>, end: usize) -> Option<Range<usize>> {
        let arrow = skip_blanks(text, end);
        if arrow == end || !text.get(arrow..arrow + 2).is_some_and(|arrow| matches!(arrow, "->" | "=>")) {
            return None;
        }
        let start = skip_blanks(text, arrow + 2);
        if start == arrow + 2 || start == text.len() || text[start..].starts_with(['(', '{', '\r', '\n']) {
            return None;
        }
        let value = start..self.value_end(text, name, start)?;
        let word = &text[value.clone()];
        (!matches!(word, "null" | "true" | "false") && !is_already_masked(word)).then_some(value)
    }

    /// The end of the string that opens at `start`, with every part that is joined to it: `'a''b'`,
    /// `'a'\''b'`, `"a"b`.
    pub fn string_end(&self, text: &str, start: usize) -> Option<usize> {
        let bytes = text.as_bytes();
        if bytes.get(start) == Some(&b'\\') {
            let end = escaped_quoted_value_end(text, start);
            let open = || {
                let quote = bytes[start..].iter().position(|byte| *byte != b'\\').map(|at| bytes[start + at]);
                self.cut && matches!(quote, Some(b'"' | b'\'')) && !text[start..].contains(['\n', '\r'])
            };
            return end.or_else(|| open().then_some(text.len()));
        }
        let quote_at = string_quote(text, start)?;
        let quote = bytes[quote_at];
        let mut end = self.quoted_end(text, quote_at)?;
        loop {
            let next = match bytes.get(end..).unwrap_or_default() {
                [b'\\', after, ..] if *after == quote && quote == b'\'' => Some(end + 2),
                // `"token":"a""user":"b"`: the next string is a name.
                [after, ..] if *after == quote && quote != b'`' => {
                    self.quoted_end(text, end).filter(|next| !text[*next..].trim_start().starts_with([':', '=']))
                }
                [after, ..] if after.is_ascii_alphanumeric() => Some(bare_value_end(text, end)),
                _ => None,
            };
            match next {
                Some(next) => end = next,
                None => break,
            }
        }
        let wrapped = text[start..quote_at].ends_with('(') && bytes.get(end) == Some(&b')');
        Some(end + usize::from(wrapped))
    }

    fn quoted_end(&self, text: &str, start: usize) -> Option<usize> {
        let quote = &text[start..=start];
        let end = if quote == "`" {
            text[start + 1..line_end(text, start)].find('`').map(|at| start + at + 2)
        } else if text[start..].starts_with(&quote.repeat(3)) {
            // TOML and Python: up to three quotes, on this line or a later one.
            let close = text[start + 3..].find(&quote.repeat(3)).map(|at| start + at + 6);
            close.map(|end| end + text[end..].bytes().take_while(|byte| *byte == quote.as_bytes()[0]).count())
        } else {
            quoted_value_end(text, start)
        };
        end.or_else(|| (self.cut && quote != "`").then_some(text.len()))
    }

    /// The end of the object or list that opens at `start`.
    fn bracket_end(&mut self, text: &str, start: usize) -> Option<usize> {
        // Hostile text opens thousands that do not end.
        if self.wasted > text.len() + MAX_BRACKET_BYTES {
            return None;
        }
        let bytes = &text.as_bytes()[start..];
        let read = &bytes[..bytes.len().min(MAX_BRACKET_BYTES)];
        let (mut depth, mut slashes) = (0usize, 0usize);
        // The quote and the backslashes in front of it, inside a string.
        let mut string: Option<(u8, usize)> = None;
        for (at, &byte) in read.iter().enumerate() {
            match (string, byte) {
                (_, b'\\') => {
                    slashes += 1;
                    continue;
                }
                (Some((quote, escapes)), _) if byte == quote && slashes <= escapes => string = None,
                (Some(_), _) => {}
                (None, b'"' | b'`') => string = Some((byte, slashes)),
                (None, b'\'') if at > 0 && !read[at - 1].is_ascii_alphanumeric() => string = Some((byte, slashes)),
                (None, b'{' | b'[') => depth += 1,
                (None, b'}' | b']') => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(start + at + 1);
                    }
                }
                (None, _) => {}
            }
            slashes = 0;
        }
        self.wasted += read.len();
        // The text ends inside the object.
        let data = text[start + 1..].trim_start().trim_start_matches('\\').starts_with(['"', '\'']);
        (read.len() == bytes.len() && (self.cut || data)).then_some(text.len())
    }

    /// Where the text around a value ends, for a name behind an escaped line break (`…\r\nCookie: a=1`):
    /// at the next one, or at the quote that closes the string. Every other line has no such end.
    pub fn escaped_line_end(&mut self, text: &str, name: &Range<usize>, value: usize) -> usize {
        let bytes = text.as_bytes();
        let word = bytes[..name.start]
            .iter()
            .rev()
            .take(64)
            .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            .count();
        let start = name.start - word;
        let escape = escape_rest(bytes, start);
        if escape == 0 || start + escape > name.start || bytes[start - 1] != b'\\' {
            return text.len();
        }
        let depth = bytes[..start].iter().rev().take(MAX_ESCAPES + 1).take_while(|byte| **byte == b'\\').count();
        let (measured, line) = &self.line;
        if *measured == depth && line.contains(&name.start) && line.contains(&value) {
            return line.end;
        }
        let mut slashes = 0usize;
        let mut end = text.len();
        for (offset, &byte) in bytes[value..].iter().enumerate() {
            let at = value + offset;
            match byte {
                b'\\' => {
                    slashes += 1;
                    continue;
                }
                b'"' if slashes < depth => end = at - slashes,
                b'n' | b'r' if slashes == depth => end = at - slashes,
                b'\n' | b'\r' => end = at,
                _ => {
                    slashes = 0;
                    continue;
                }
            }
            break;
        }
        self.line = (depth, start..end);
        end
    }
}

/// The end of the lines `- item` at `start`, when every item is one word or one string.
pub(crate) fn list_lines_end(text: &str, start: usize) -> Option<usize> {
    let (mut at, mut end) = (start, None);
    while text[at..].starts_with("- ") {
        let stop = line_end(text, at);
        let item = text[at + 2..stop].trim();
        let one_word = !item.contains(is_js_whitespace) || item.starts_with(['"', '\'']);
        if item.is_empty() || !one_word || starts_setting(text, skip_blanks(text, at + 2)) {
            break;
        }
        end = Some(stop);
        at = skip_whitespace(text, stop);
    }
    end
}

/// `password: correct horse battery` at the start of a line: the words up to its end. `end` is where the
/// first one ends.
fn password_words_end(text: &str, name: &Range<usize>, end: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if !bytes.get(end).is_some_and(|byte| *byte == b' ') || !text[name.end..].starts_with([':', '"', '\'']) {
        return None;
    }
    let start = word_start(bytes, name.start);
    let last = name_words(&text[start..name.end]).pop()?;
    let lead =
        bytes[..start].iter().rev().take(64).take_while(|byte| matches!(byte, b' ' | b'\t' | b'-' | b'"' | b'\''));
    let line_start = start - lead.count();
    let leads = line_start == 0 || matches!(bytes[line_start - 1], b'\n' | b'\r');
    if leads { phrase_end(text, &last, end) } else { None }
}

/// Where the words of a password end whose first one ends at `end`: with their line. `last` is the last word
/// of its name.
pub(crate) fn phrase_end(text: &str, last: &str, end: usize) -> Option<usize> {
    if !["password", "passphrase", "passwd"].iter().any(|kind| last.ends_with(kind)) {
        return None;
    }
    let stop = line_end(text, end);
    let rest = &text[end..stop];
    // More settings on the line, or a sentence: a passphrase is one, and no sentence has `xW3vN8` in it.
    let whole = last.ends_with("passphrase") || (rest.len() <= 200 && is_mixed(rest));
    let ends = rest.contains([':', '=', '"', '\'', '(', '{', '}']);
    let short = rest.len() <= 80 && !rest.contains(',') && rest.split_whitespace().count() <= 7;
    (!ends && (whole || short)).then(|| stop - (rest.len() - rest.trim_end().len()))
}

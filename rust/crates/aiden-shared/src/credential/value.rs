//! What a value looks like and where it ends: the readers that the rules of this app share.
//!
//! These rules only add to what main hides ([`crate::credential::floor`]), so a reader that is not sure
//! answers that there is nothing. What was read for one name is read again for another one only until the
//! budget of the line is spent: the text may be hostile.

use std::ops::Range;

use crate::js::is_js_whitespace;

/// The most bytes of an object or a list that are read to find its end.
const MAX_BRACKET_BYTES: usize = 16 * 1024;
/// Backslashes in front of a quote in JSON inside a JSON string, four levels deep. More is hostile
/// text, in which every deeper quote would be searched to the end again.
pub(crate) const MAX_ESCAPES: usize = 15;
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

/// The blanks at `at`, as a place behind them.
pub(crate) fn skip_blanks(text: &str, at: usize) -> usize {
    at + text.as_bytes()[at..].iter().take_while(|byte| matches!(byte, b' ' | b'\t')).count()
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

/// Where the mask ends that `value` starts with.
pub(crate) fn mask_end(value: &str) -> Option<usize> {
    let stars = value.len() - value.trim_start_matches('*').len();
    if stars >= 3 {
        return Some(stars);
    }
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

/// Whether nothing but masks stands in this part of the text, or a part of one: `[REDACTED` is what main reads
/// of `password=[REDACTED PATH]`. Marks around a mask are no value.
pub(crate) fn is_part_of_mask(text: &str, part: &Range<usize>) -> bool {
    let is_mark = |ch: char| is_js_whitespace(ch) || (ch.is_ascii_punctuation() && !matches!(ch, '*' | '['));
    let mut at = part.start;
    let mut masked = false;
    while at < part.end {
        let shown = &text[at..part.end];
        let next = shown.trim_start_matches(is_mark);
        if next.len() < shown.len() {
            at = part.end - next.len();
        } else if let Some(length) = mask_end(&text[at..]) {
            at += length;
            masked = true;
        } else if let Some(length) = scheme_end(shown).filter(|_| !masked) {
            at += length;
        } else {
            return false;
        }
    }
    masked
}

/// `****d974`, or a mask alone: what somebody masked already.
pub(crate) fn is_already_masked(value: &str) -> bool {
    let value = value.trim_start_matches(['"', '\'', '\\']);
    let Some(end) = mask_end(value) else { return false };
    let last = value[end..].bytes().take_while(u8::is_ascii_alphanumeric).count();
    // The last characters may be shown. A longer rest is a value.
    (last == 0 || (last <= 6 && value.starts_with('*'))) && !value[end + last..].contains(char::is_alphanumeric)
}

/// Where the credential starts behind `Bearer ` or `Basic `.
pub(crate) fn scheme_end(value: &str) -> Option<usize> {
    let length = ["bearer", "basic"]
        .iter()
        .find(|scheme| value.get(..scheme.len()).is_some_and(|head| head.eq_ignore_ascii_case(scheme)))?
        .len();
    let end = skip_blanks(value, length);
    (end > length).then_some(end)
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
        // `q7Zp0=xW3vN8` is a password, `cTdacA==` is Base64, and `HOST=` is an empty setting.
        Some(b'=')
            if name.contains(' ') || mixes_digits(name) && name.bytes().any(|byte| byte.is_ascii_lowercase()) =>
        {
            false
        }
        Some(b'=') => match next {
            Some(b'=') => false,
            None | Some(b'\n' | b'\r') => !name.bytes().any(|byte| byte.is_ascii_lowercase()),
            Some(_) => true,
        },
        _ => false,
    }
}

/// The marks and tags between a separator and its value: `**Password:** x`, `<code>x`.
pub(crate) fn skip_marks(text: &str, value: usize) -> usize {
    for mark in ["**", "__", "~~", "*", "_"] {
        if let Some(rest) = text[value..].strip_prefix(mark)
            && rest.starts_with([' ', '\t'])
        {
            return skip_blanks(text, value + mark.len());
        }
    }
    const TAGS: [&str; 14] =
        ["b", "br", "code", "dd", "dt", "em", "i", "kbd", "p", "pre", "span", "strong", "td", "tt"];
    let mut at = value;
    while let Some(inside) = text[at..].strip_prefix('<')
        && let Some(end) = inside.bytes().take(9).position(|byte| byte == b'>')
        && TAGS.contains(&inside[..end].trim_matches('/'))
    {
        at = skip_blanks(text, at + end + 2);
    }
    at
}

/// Where the value starts behind the tag or the anchor of a YAML value: `!!str x`, `&pw x`.
pub(crate) fn behind_yaml_marks(text: &str, value: usize) -> usize {
    let mut at = value;
    // A tag and an anchor.
    for _ in 0..2 {
        if !text[at..].starts_with(['!', '&']) {
            break;
        }
        let in_mark = |byte: &u8| byte.is_ascii_alphanumeric() || b"!&_-./:".contains(byte);
        let end = at + text.as_bytes()[at..].iter().take(64).take_while(|byte| in_mark(byte)).count();
        let next = skip_blanks(text, end);
        if next == end || next >= text.len() || text[next..].starts_with(LINE_ENDS) || mixes_digits(&text[at..end]) {
            break;
        }
        at = next;
    }
    at
}

/// Whether a letter follows a digit, as in no name of a variable that a person wrote: `q7Zp0`, not `user1`.
pub(crate) fn mixes_digits(word: &str) -> bool {
    next_mixed(word.as_bytes(), 0) < word.len()
}

/// The next digit from `from` on that a letter follows, or the end.
fn next_mixed(bytes: &[u8], from: usize) -> usize {
    let pairs = bytes.get(from..).unwrap_or_default().windows(2);
    let found = pairs.enumerate().find(|(_, pair)| pair[0].is_ascii_digit() && pair[1].is_ascii_alphabetic());
    found.map_or(bytes.len(), |(at, _)| from + at)
}

/// Whether letters and digits stand in one word: what a value looks like and a word of a sentence does not.
pub(crate) fn is_mixed(value: &str) -> bool {
    value.split(|ch: char| !ch.is_ascii_alphanumeric()).any(|word| {
        word.bytes().any(|byte| byte.is_ascii_digit()) && word.bytes().any(|byte| byte.is_ascii_alphabetic())
    })
}

/// `parseX509Token`, `Aes256Gcm`, `v1beta1`, `min8chars1digit`: a name of source code with numbers in it. Every
/// part between them is a word, and only in front of a number may stand one or two letters.
pub(crate) fn is_identifier(word: &str) -> bool {
    const MAX_IDENTIFIER: usize = 40;
    let bytes = word.as_bytes();
    if bytes.len() > MAX_IDENTIFIER || !bytes.iter().all(u8::is_ascii_alphanumeric) {
        return false;
    }
    let mut words = 0;
    let mut start = 0;
    for at in 1..=bytes.len() {
        let next = bytes.get(at);
        let ends = next.is_none_or(|next| {
            next.is_ascii_digit()
                || (next.is_ascii_uppercase()
                    && (!bytes[at - 1].is_ascii_uppercase() || bytes.get(at + 1).is_some_and(u8::is_ascii_lowercase)))
        });
        if bytes[at - 1].is_ascii_digit() {
            start = at;
        } else if ends {
            let short = at - start < 3;
            // The `O` of `OAuth2Token`.
            let capital = at - start == 1 && bytes[start].is_ascii_uppercase() && next.is_some();
            if short && !capital && !next.is_some_and(u8::is_ascii_digit) {
                return false;
            }
            words += usize::from(!short);
            start = at;
        }
    }
    words > 0
}

/// Whether a word looks like a key and like nothing that a person wrote: digits and letters alternate, or stand
/// beside letters of both cases.
pub(crate) fn is_opaque(word: &str) -> bool {
    let bytes = word.as_bytes();
    let first = next_mixed(bytes, 0);
    let cases =
        || bytes.len() >= 6 && bytes.iter().any(u8::is_ascii_uppercase) && bytes.iter().any(u8::is_ascii_lowercase);
    first < bytes.len()
        && (next_mixed(bytes, first + 1) < bytes.len() || cases())
        // `test_rfc6265bis_x509Name`
        && word.split(|ch: char| !ch.is_ascii_alphanumeric()).any(|part| mixes_digits(part) && !is_identifier(part))
}

/// `exports.findX509OAuthError`: names of source code with dots between them. A key with a dot has a digit in
/// its first part, or a part in which digits and letters alternate (`q7Zp0.xW3`, `v.q7Zp0x`).
pub(crate) fn is_dotted_name(word: &str) -> bool {
    let alternates = |part: &str| {
        let bytes = part.as_bytes();
        next_mixed(bytes, next_mixed(bytes, 0) + 1) < bytes.len()
    };
    let Some((first, _)) = word.split_once('.') else { return false };
    !first.is_empty()
        && first.bytes().all(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && !word.split('.').any(alternates)
}

/// `12345678`: a number that is no count.
pub(crate) fn is_long_number(value: &str) -> bool {
    value.len() >= 8 && value.bytes().all(|byte| byte.is_ascii_digit())
}

/// `30d`, `512Mi`, `2026-12-25T02:26`.
pub(crate) fn is_quantity(value: &str) -> bool {
    let digits = value.bytes().take_while(|byte| byte.is_ascii_digit() || *byte == b'.').count();
    let unit = &value[digits..];
    let date = value.get(..10).is_some_and(|date| {
        date.bytes()
            .enumerate()
            .all(|(at, byte)| if matches!(at, 4 | 7) { byte == b'-' } else { byte.is_ascii_digit() })
    });
    date || (digits > 0 && unit.len() <= 3 && unit.bytes().all(|byte| byte.is_ascii_alphabetic() || byte == b'%'))
}

/// `<your password here>`: words in angle brackets that ask for a value. `${{ secrets.DEPLOY_TOKEN }}` names one.
pub(crate) fn placeholder_end(value: &str) -> Option<usize> {
    if let Some(inside) = value.strip_prefix("${{") {
        let named = |byte: &u8| byte.is_ascii_alphanumeric() || matches!(byte, b' ' | b'_' | b'.' | b'-');
        let length = inside.bytes().take(128).take_while(named).count();
        return inside[length..].starts_with("}}").then_some(length + 5);
    }
    let inside = value.strip_prefix('<')?;
    let named = |byte: &u8| byte.is_ascii_alphabetic() || matches!(byte, b' ' | b'_' | b'-' | b'.' | b'\'');
    let length = inside.bytes().take(65).take_while(named).count();
    ((2..=64).contains(&length) && inside[length..].starts_with('>')).then_some(length + 2)
}

/// Whether a string opens at `start`, and where its quote is. Languages write letters in front of it:
/// `b'…'`, `$'…'`, `Some("…")`.
pub(crate) fn string_quote(text: &str, start: usize) -> Option<usize> {
    let rest = &text.as_bytes()[start..];
    let lead = rest.iter().take(8).position(|byte| matches!(byte, b'"' | b'\'' | b'`'))?;
    let letters = lead <= 2 && rest[..lead].iter().all(|byte| b"bBrRfFuU".contains(byte));
    (letters || [b"$".as_slice(), b"@", b"r#", b"Some("].contains(&&rest[..lead])).then_some(start + lead)
}

/// The end of the plain string whose quote is at `start`, also when it goes on in the next line.
fn quoted_end(text: &str, start: usize) -> Option<usize> {
    let mut chars = text[start..].char_indices();
    let (_, quote) = chars.next()?;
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
fn escaped_quoted_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let depth = bytes[start..].iter().take(MAX_ESCAPES + 1).take_while(|byte| **byte == b'\\').count();
    let quote = *bytes.get(start + depth).filter(|byte| depth <= MAX_ESCAPES && matches!(byte, b'"' | b'\''))?;
    let mut slashes = 0usize;
    for (at, &byte) in bytes.iter().enumerate().skip(start + depth + 1) {
        match byte {
            b'\\' => {
                slashes += 1;
                continue;
            }
            // Fewer backslashes close a string around this one, which stays readable. More belong to a quote
            // inside it, or are backslashes of the value.
            byte if byte == quote && slashes < depth => return Some(at - slashes),
            byte if byte == quote && slashes % (2 * (depth + 1)) == depth => return Some(at + 1),
            b'\n' | b'\r' => return None,
            _ => slashes = 0,
        }
    }
    None
}

/// The start of a value that is long enough to say what it is: hostile text has words of any length.
pub(crate) fn head(value: &str) -> &str {
    &value[..value.floor_char_boundary(512)]
}

/// Reads the values of one line, with one budget for all rules.
pub(crate) struct Reader<'t> {
    pub text: &'t str,
    /// The text was cut, so a string or an object without an end goes on behind it.
    pub cut: bool,
    /// Bytes that may still be read without finding a value.
    budget: usize,
    /// The end of the line and of the word that were read last, and the last escaped string line that was
    /// measured: its depth and its place.
    line: Range<usize>,
    word: Range<usize>,
    escaped: (usize, Range<usize>),
}

impl<'t> Reader<'t> {
    pub fn new(text: &'t str, cut: bool) -> Self {
        let budget = 8 * text.len() + 4 * MAX_BRACKET_BYTES;
        Self { text, cut, budget, line: 0..0, word: 0..0, escaped: (0, 0..0) }
    }

    /// Whether something is left of the budget.
    #[cfg(test)]
    pub fn is_rich(&self) -> bool {
        self.budget > 0
    }

    /// Pay for `bytes` that were read. `false` when nothing is left.
    fn pays(&mut self, bytes: usize) -> bool {
        self.budget = self.budget.saturating_sub(bytes);
        self.budget > 0
    }

    pub fn line_end(&mut self, at: usize) -> usize {
        if !(self.line.start <= at && at < self.line.end) {
            self.line = at..line_end(self.text, at);
        }
        self.line.end
    }

    /// The next white space.
    pub fn word_end(&mut self, at: usize) -> usize {
        if !(self.word.start <= at && at < self.word.end) {
            self.word = at..self.text[at..].find(is_js_whitespace).map_or(self.text.len(), |end| at + end);
        }
        self.word.end
    }

    /// The end of a value without quotes: up to white space, a new `&name=`, or one of `,;<>`. Behind such a
    /// mark it goes on when the next part looks like the rest of a key: `q7Zp0,xW3vN8`.
    pub fn bare_end(&mut self, start: usize) -> usize {
        const MARKS: [char; 5] = [',', ';', '<', '>', '&'];
        let stop = self.word_end(start);
        let text = &self.text[..stop];
        // `<q7Zp0xW3>`
        let mut at = start + usize::from(text[start..].starts_with(['<', '>', ',', ';']));
        let next_mark = |from: usize| text[from..].find(MARKS).map_or(stop, |mark| from + mark);
        loop {
            let mark = next_mark(at);
            if mark == stop || !self.pays(mark - at + 1) {
                return stop;
            }
            let part = &text[mark + 1..next_mark(mark + 1)];
            let name = part.split(['=', ':']).next().unwrap_or_default();
            let setting = name.len() < part.len() && !mixes_digits(name);
            let goes_on = match text.as_bytes()[mark] {
                b'&' => !(name.len() < part.len() && part[name.len()..].starts_with('=')),
                _ => is_mixed(part) && !setting && !part.starts_with(['"', '\'', '`', '\\', '[', '{', '(', '/']),
            };
            if !goes_on {
                // The mark that closes `<q7Zp0xW3>`.
                let closes = text[start..].starts_with('<') && text.as_bytes()[mark] == b'>';
                return mark + usize::from(closes);
            }
            at = mark + 1;
        }
    }

    /// The end of the string that opens at `start`, with every part that is joined to it: `'a''b'`,
    /// `'a'\''b'`, `"a"b`.
    pub fn string_end(&mut self, start: usize) -> Option<usize> {
        let (text, bytes) = (self.text, self.text.as_bytes());
        if bytes.get(start) == Some(&b'\\') {
            let run = bytes[start..].iter().take_while(|byte| **byte == b'\\').count();
            if run > MAX_ESCAPES || !matches!(bytes.get(start + run), Some(b'"' | b'\'')) {
                return None;
            }
            if self.budget == 0 {
                return Some(self.line_end(start));
            }
            let end = escaped_quoted_end(text, start);
            let stop = end.unwrap_or_else(|| self.line_end(start));
            self.pays(stop - start);
            return end.or_else(|| (self.cut && stop == text.len()).then_some(stop));
        }
        let quote_at = string_quote(text, start)?;
        let quote = bytes[quote_at];
        let mut end = self.plain_string_end(quote_at)?;
        loop {
            let next = match bytes.get(end..).unwrap_or_default() {
                [b'\\', after, ..] if *after == quote && quote == b'\'' => Some(end + 2),
                // `"token":"a""user":"b"`: the next string is a name.
                [after, ..] if *after == quote && quote != b'`' => {
                    self.plain_string_end(end).filter(|next| !text[*next..].trim_start().starts_with([':', '=']))
                }
                [after, ..] if after.is_ascii_alphanumeric() => Some(self.bare_end(end)),
                _ => None,
            };
            match next {
                Some(next) if next > end => end = next,
                _ => break,
            }
        }
        let wrapped = text[start..quote_at].ends_with('(') && bytes.get(end) == Some(&b')');
        Some(end + usize::from(wrapped))
    }

    fn plain_string_end(&mut self, start: usize) -> Option<usize> {
        let text = self.text;
        let quote = &text[start..=start];
        if self.budget == 0 {
            return Some(self.line_end(start).max(start + 1));
        }
        let end = if quote == "`" {
            // A string on one line.
            let stop = text[start + 1..].find(['`', '\r', '\n']).map(|at| start + 1 + at);
            stop.filter(|stop| text.as_bytes()[*stop] == b'`').map(|stop| stop + 1)
        } else if text[start..].starts_with(&quote.repeat(3)) {
            // TOML and Python: up to three quotes, on this line or a later one.
            let close = text[start + 3..].find(&quote.repeat(3)).map(|at| start + at + 6);
            close.map(|end| end + text[end..].bytes().take_while(|byte| *byte == quote.as_bytes()[0]).count())
        } else {
            quoted_end(text, start)
        };
        self.pays(end.unwrap_or(text.len()) - start);
        end.or_else(|| (self.cut && quote != "`").then_some(text.len()))
    }

    /// The end of the object or list that opens at `start`, with a word that is joined to it: `[a]b`.
    pub fn bracket_end(&mut self, start: usize) -> Option<usize> {
        if self.budget == 0 {
            return None;
        }
        let bytes = &self.text.as_bytes()[start..];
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
                        self.pays(at);
                        let end = start + at + 1;
                        let goes_on = self.text[end..].starts_with(char::is_alphanumeric);
                        return Some(if goes_on { self.bare_end(end) } else { end });
                    }
                }
                (None, _) => {}
            }
            slashes = 0;
        }
        self.pays(read.len());
        // The text ends inside the object.
        let data = self.text[start + 1..].trim_start().trim_start_matches('\\').starts_with(['"', '\'']);
        (read.len() == bytes.len() && (self.cut || data)).then_some(self.text.len())
    }

    /// Where the text around a value ends, for a name behind an escaped line break (`…\r\nCookie: a=1`):
    /// at the next one, or at the quote that closes the string. Every other line has no such end.
    pub fn escaped_line_end(&mut self, name: usize, value: usize) -> usize {
        let bytes = self.text.as_bytes();
        let word = bytes[..name]
            .iter()
            .rev()
            .take(64)
            .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            .count();
        let start = name - word;
        let escape = escape_rest(bytes, start);
        let (start, escape) = if escape == 0 && start > 1 && bytes[start - 2] == b'\\' && word == 0 {
            (start - 1, escape_rest(bytes, start - 1))
        } else {
            (start, escape)
        };
        if escape == 0 || start + escape > name || bytes[start - 1] != b'\\' {
            return self.text.len();
        }
        let depth = bytes[..start].iter().rev().take(MAX_ESCAPES + 1).take_while(|byte| **byte == b'\\').count();
        let (measured, line) = &self.escaped;
        if *measured == depth && line.contains(&name) && line.contains(&value) {
            return line.end;
        }
        let mut slashes = 0usize;
        let mut end = self.text.len();
        for (at, &byte) in bytes.iter().enumerate().skip(value) {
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
        self.escaped = (depth, start..end);
        end
    }
}

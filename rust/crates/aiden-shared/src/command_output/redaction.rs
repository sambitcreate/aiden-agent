//! Streaming credential redaction for live command output
//! (`main/shared/command-output-redaction.ts`).
//!
//! `env`, `cat .env`, headers, bare vendor tokens, URL credentials and private keys are masked
//! before anything is shortened, kept or sent, also when a secret arrives in several pieces.
//!
//! A line is redacted again for as long as it grows, so [`CommandOutputRedactor`] keeps the last
//! line apart ([`CommandOutputRedactor::open_line`]) and hands out only lines that can no longer
//! change. Main returns a delta that may rewrite what it returned before; a reader that ignores
//! the rewrite (its Bot adapter), or applies it after text of the other stream (its hub), shows
//! the first part of the secret.
//!
//! Which names own a secret is the rule of every other redactor ([`crate::credential_names`]), so
//! `PGPASSWORD=` and `botToken:` are masked here too. What differs is where a value ends: an `env`
//! print's is the rest of its line. A name whose value is on a later line is remembered
//! ([`crate::credential::carried`]), so nothing has to wait for that line.

use std::sync::LazyLock;

use regex::Regex;

use super::trim_command_output_tail;
use crate::credential::carried::CarriedCredential;
use crate::credential::value::{ValueReader, is_already_masked, is_only_mask, mask_end};
use crate::credential_text::is_putty_sentence;
use crate::redaction::{
    CredentialNames, mask_open_address, redact_credential_tokens, redact_cut_secret, redact_registered_secrets,
    redact_url_credentials,
};

/// Replacement marker for single-line secrets in command output.
pub const REDACTED: &str = "[REDACTED]";
/// Replacement marker for PEM / PuTTY private-key blocks in command output.
pub const REDACTED_PRIVATE_KEY: &str = "[REDACTED PRIVATE KEY]";
/// The most characters of an unfinished line that are kept to redact it again
/// (`MAX_OPEN_LINE_CHARS`).
pub const MAX_OPEN_LINE_CHARS: usize = 64 * 1024;

/// What is kept of an unfinished line inside a key block: enough to recognise its END marker.
const MAX_PEM_END_CARRY_BYTES: usize = 128;
/// Where to look for a place to cut a line that is too long, in bytes from its end. The nearest one
/// leaves enough text to see what the words at the cut belong to.
const CUT_DISTANCES: [usize; 5] = [1024, 2 * 1024, 4 * 1024, 8 * 1024, 16 * 1024];
/// Places tried at each distance, so that text that repeats itself does not refuse all of them.
const CUTS_PER_DISTANCE: usize = 3;

struct Patterns {
    /// Where a private key starts: group 1 is a PuTTY key's header, everything else a PEM marker.
    key_begin: Regex,
    pem_end: Regex,
    /// The last lines of a PuTTY key file.
    putty_end: Regex,
    /// What may stand between the start of a line and a name whose value is the rest of the line.
    line_lead: Regex,
    /// `STANDALONE_AUTH_SCHEME`.
    auth_scheme: Regex,
}

fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|_| unreachable!("a pattern of this module is a constant"))
}

fn patterns() -> &'static Patterns {
    static PATTERNS: LazyLock<Patterns> = LazyLock::new(|| Patterns {
        key_begin: compile(concat!(
            r"(?i)----[- ]BEGIN (?:[^-\r\n]+ )?PRIVATE KEY(?: BLOCK)?[- ]----",
            r"|(PuTTY-User-Key-File-[123]:)",
        )),
        pem_end: compile(r"(?i)----[- ]END (?:[^-\r\n]+ )?PRIVATE KEY(?: BLOCK)?[- ]----"),
        putty_end: compile(r"(?i)^Private-(?:MAC|Hash):"),
        line_lead: compile(concat!(
            // A diff's sign, a list's dash.
            r"^[ \t]*(?:[+<>-]+[ \t]*)?",
            // `grep`'s `file:12:` or `file:`, or the first part of a file name or dotted name.
            r#"(?:[^\s"'=]+:[0-9]+:[ \t]*|[^\s"'=]*[:./])?"#,
            // The shell's and a Dockerfile's words in front of an assignment.
            r"(?:(?:export|set|setenv|declare|typeset|readonly|local|ENV|ARG)[ \t]+(?:-[A-Za-z]+[ \t]+)*)?$",
        )),
        auth_scheme: compile(r"(?i)(Bearer|Basic)[ \t]+[A-Za-z0-9._~+/=-]{8,}"),
    });
    &PATTERNS
}

/// The first line break after `start`, or the end of `line`.
fn line_end(line: &str, start: usize) -> usize {
    line[start..].find(['\r', '\n']).map_or(line.len(), |at| start + at)
}

/// How a string opened: its quote, and the backslashes in front of it. A string that is quoted
/// inside another one starts and ends with `\"`.
#[derive(Clone, Copy)]
struct Quote {
    byte: u8,
    escapes: usize,
}

impl Quote {
    /// The quote that ends right before `end`.
    fn before(line: &str, end: usize) -> Option<Self> {
        let (byte, rest) = line.as_bytes()[..end].split_last()?;
        let escapes = rest.iter().rev().take_while(|byte| **byte == b'\\').count();
        matches!(byte, b'"' | b'\'').then_some(Self { byte: *byte, escapes })
    }

    /// Where the string's text from `start` on ends, and where its closing quote does. Both are the
    /// end of the line when the rest is on another line or has not arrived yet.
    ///
    /// Reads no further than that: many strings on one long line must not each read all of it.
    fn close(self, line: &str, start: usize) -> (usize, usize) {
        let bytes = line.as_bytes();
        let mut escapes = 0;
        for (at, byte) in bytes.iter().enumerate().skip(start) {
            match byte {
                b'\\' => escapes += 1,
                b'\r' | b'\n' => return (at, at),
                // More backslashes belong to a quote inside the string, fewer to a string around it.
                byte if *byte == self.byte && escapes < self.escapes => return (at - escapes, at - escapes),
                byte if *byte == self.byte && escapes % (2 * (self.escapes + 1)) == self.escapes => {
                    return (at - self.escapes, at + 1);
                }
                _ => escapes = 0,
            }
        }
        (line.len(), line.len())
    }
}

/// Where the list that opens at `start` ends (`"set-cookie": ["a=1; b=2", "c=3"]`).
fn list_end(line: &str, start: usize) -> usize {
    let bytes = line.as_bytes();
    let mut at = start + 1;
    while let Some(byte) = bytes.get(at) {
        match byte {
            b']' => return at + 1,
            b'\r' | b'\n' => return at,
            b'"' | b'\'' => at = Quote::before(line, at + 1).map_or(at + 1, |quote| quote.close(line, at + 1).1),
            _ => at += 1,
        }
    }
    line.len()
}

/// A secret's name with its prefix, and the separator behind it.
struct Keyed {
    name: std::ops::Range<usize>,
    /// The name has quotes of its own (`"token": …`).
    quoted: bool,
    separator: std::ops::Range<usize>,
}

impl Keyed {
    /// Where the value ends, or `None` when nothing follows. `text` ends where the line of the name
    /// does, and `leads` tells whether the name is the first thing on it.
    fn value_end(&self, text: &str, values: &mut ValueReader, leads: impl FnOnce() -> bool) -> Option<usize> {
        let start = self.separator.end;
        let next = text.get(start..)?.chars().next()?;
        if crate::js::is_js_whitespace(next) || matches!(next, ',' | ';' | '&') {
            return None;
        }
        let name = text[self.name.clone()].to_ascii_lowercase();
        let separator = &text[self.separator.clone()];
        let header = separator.contains(':') && (name.ends_with("cookie") || name.ends_with("authorization"));
        if !self.quoted && (header || separator == "=") {
            // Name and value stand in one string (`-H "Authorization: Token abc" https://…`): the value
            // ends with it.
            if let Some(quote) = Quote::before(text, self.name.start).filter(|_| header) {
                let (end, behind) = quote.close(text, start);
                // `'Cookie: 'a=1''` is two strings that the shell joins.
                if end > start || !text[behind..].starts_with(|ch: char| ch.is_alphanumeric()) {
                    return (end > start).then_some(end);
                }
            }
            // A header holds several words (`Token abc`, `a=1; b=2`).
            if header {
                return Some(text.len());
            }
        }
        if let Some(end) = values.string_end(text, start) {
            return Some(end);
        }
        // One line of `env` or of a dotenv file (not a `--db-password=` flag; one dash is a diff's):
        // the rest of the line is the value, whatever it holds.
        let quoted = Quote::before(text, self.name.start).is_some();
        if separator == "=" && !quoted && !name.starts_with("--") && leads() {
            // `password=[REDACTED], port=1` was read already.
            let mask = mask_end(&text[start..]).map(|length| start + length);
            return mask.filter(|end| text[*end..].starts_with(", ")).or(Some(text.len()));
        }
        match next {
            '[' => Some(list_end(text, start)),
            // Its names are on the next lines.
            '{' if text[start + 1..].trim().is_empty() => None,
            _ => values.end(text, &self.name, start),
        }
    }
}

/// `ENV_OR_KEYED_SECRET_ASSIGNMENT`: keep the name, mask the value.
///
/// `continued` says that the text does not start where its line does.
fn redact_assignments(line: &str, continued: bool) -> String {
    let word = |ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-');
    let mut out = String::with_capacity(line.len());
    let (mut copied, mut search) = (0usize, 0usize);
    // Where the line of the current name starts, until a name on it was asked whether it leads.
    let (mut lead, mut seen) = ((!continued).then_some(0usize), 0usize);
    // Where it ends.
    let mut stop = line_end(line, 0);
    // The end of the text may be a cut, or the rest has not arrived yet: a value without an end is open.
    let (mut names, mut values) = (CredentialNames::default(), ValueReader::new(true));
    while let Some((name, value)) = names.next(line, search) {
        search = value;
        // The whole word, with the prefix that the name was found without.
        let start = line[copied..name.start].trim_end_matches(word).len() + copied;
        // `?token=` and `&token=` belong to a URL, whose other parameters stay readable.
        if line[..start].ends_with(['?', '&']) {
            continue;
        }
        if let Some(at) = line[seen..start.max(seen)].rfind(['\r', '\n']) {
            lead = Some(seen + at + 1);
        }
        seen = start.max(seen);
        if stop < name.end {
            stop = line_end(line, name.end);
        }
        // A value on the next line is not one that this redactor could wait for.
        let Some(value) = values.start(line, &name, value).filter(|value| *value < stop) else { continue };
        let behind = &line[name.end..value];
        let closed = behind.trim_start_matches(['\\', '"', '\'', '`', ']']);
        let separator = value - closed.len()..value;
        let keyed = Keyed { name: start..name.end, quoted: closed.len() < behind.len(), separator };
        let end = keyed.value_end(&line[..stop], &mut values, || {
            lead.take().is_some_and(|from| patterns().line_lead.is_match(&line[from..start.max(from)]))
        });
        // `****d974` shows the last characters only.
        let masked = |shown: &str| shown.starts_with('*') && is_already_masked(shown) && !shown.contains([' ', ';']);
        let Some(mut end) = end else { continue };
        if !masked(&line[value..end]) && !is_only_mask(&line[value..end]) {
            out.push_str(&line[copied..value]);
            out.push_str(REDACTED);
            copied = end;
            search = end;
        }
        // `password = "old" -> "new"`
        while let Some(next) = values.changed_value(&line[..stop.max(end)], &name, end) {
            out.push_str(&line[copied..next.start]);
            out.push_str(REDACTED);
            end = next.end;
            copied = end;
            search = end;
        }
    }
    out.push_str(&line[copied..]);
    out
}

/// `STANDALONE_AUTH_SCHEME`: keep the scheme, mask the credential.
fn redact_auth_schemes(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let (mut copied, mut search) = (0usize, 0usize);
    while let Some(captures) = patterns().auth_scheme.captures_at(line, search) {
        let (Some(found), Some(scheme)) = (captures.get(0), captures.get(1)) else { break };
        if line[..found.start()].ends_with(|ch: char| ch.is_ascii_alphanumeric()) {
            search = scheme.end();
            continue;
        }
        out.push_str(&line[copied..scheme.end()]);
        out.push(' ');
        out.push_str(REDACTED);
        copied = found.end();
        search = found.end();
    }
    out.push_str(&line[copied..]);
    out
}

/// `redactCommandOutputLine`: mask the secrets of one line. Idempotent.
///
/// Main's order, after the registered secrets: a later rule would otherwise mask part of a
/// registered value, and the rest would no longer match it.
pub fn redact_command_output_line(line: &str) -> String {
    redact_line_part(line, false)
}

fn redact_line_part(line: &str, continued: bool) -> String {
    if line.is_empty() {
        return String::new();
    }
    let line = redact_registered_secrets(line, REDACTED);
    let line = redact_url_credentials(&line);
    let line = redact_assignments(&line, continued);
    let line = redact_auth_schemes(&line);
    redact_credential_tokens(&line, REDACTED)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Block {
    #[default]
    None,
    PrivateKey,
    Putty,
}

/// Redacts one output stream of a command as it arrives (`CommandOutputRedactor`).
#[derive(Debug, Default, Clone)]
pub struct CommandOutputRedactor {
    block: Block,
    open_raw: String,
    open_chars: usize,
    open: String,
    /// The start of the open line was handed out already.
    continued: bool,
    /// The open line was cut inside a masked value: nothing more of it is shown.
    hidden: bool,
    /// The credentials' names on the lines before, whose values the open line may hold.
    carried: CarriedCredential,
}

impl CommandOutputRedactor {
    pub fn new() -> Self {
        Self::default()
    }

    /// The last, unfinished line as it may be shown now. The next [`push`](Self::push) returns it
    /// as part of its finished line, or changes it here.
    pub fn open_line(&self) -> &str {
        &self.open
    }

    /// Take one decoded piece of the stream and return the lines it finishes, redacted.
    pub fn push(&mut self, chunk: &str) -> String {
        let mut done = String::new();
        for piece in chunk.split_inclusive('\n') {
            self.open_raw.push_str(piece);
            let complete = piece.ends_with('\n');
            let (text, block, carried) = self.read(&self.open_raw, complete);
            if complete {
                done.push_str(if self.hidden { "\n" } else { &text });
                *self = Self { block, carried, ..Self::default() };
                continue;
            }
            self.open_chars += piece.chars().count();
            // Text says that the key ended, also when another one began behind it.
            if self.hidden || (self.block != Block::None && text.is_empty() && block == self.block) {
                self.keep_marker(block);
            } else if self.open_chars > MAX_OPEN_LINE_CHARS {
                done.push_str(&self.cut(text, block));
            } else {
                self.open = mask_open_address(&text, REDACTED);
            }
        }
        done
    }

    /// Redact the open line, or the start of it.
    fn read(&self, line: &str, complete: bool) -> (String, Block, CarriedCredential) {
        // A private key has a rule of its own.
        if self.block != Block::None || patterns().key_begin.is_match(line) {
            let (text, block) = redact_line(self.block, line, complete, self.continued);
            return (text, block, self.carried.clone());
        }
        let (masked, carried) = self.carried.mask_line(line, complete, self.continued, REDACTED);
        let (text, block) = redact_line(self.block, masked.as_deref().unwrap_or(line), complete, self.continued);
        (text, block, carried)
    }

    /// Keep only what may be the start of the marker that begins or ends a key.
    fn keep_marker(&mut self, block: Block) {
        // The END of an earlier key on this line must not end the one that is open.
        let begun = patterns().key_begin.find_iter(&self.open_raw).last().filter(|_| block != Block::None);
        let raw = &self.open_raw[begun.map_or(0, |begun| begun.end())..];
        self.open_raw = trim_command_output_tail(raw, MAX_PEM_END_CARRY_BYTES).text;
        self.open_chars = self.open_raw.len();
        self.block = block;
        self.open.clear();
    }

    /// The open line, redacted as `text`, is too long to be kept: hand out its start.
    ///
    /// Main hands out all of it and starts again, so the rest of a secret at the cut is shown. Here
    /// the line is cut where both parts, redacted alone, give the same text as the whole. Without
    /// such a place its end lies in a long masked value, and the rest of the line stays hidden.
    fn cut(&mut self, text: String, block: Block) -> String {
        if block != Block::None {
            self.keep_marker(block);
            self.continued = true;
            return text;
        }
        let raw = std::mem::take(&mut self.open_raw);
        let mut first = None;
        for at in cuts(&raw) {
            first.get_or_insert(at);
            // A carriage return starts a new line on the screen.
            let continued = !raw[..at].ends_with('\r');
            let (start, start_block, carried) = self.read(&raw[..at], false);
            let rest = Self { continued, carried, ..Self::default() };
            let (end, end_block, _) = rest.read(&raw[at..], false);
            if start_block == Block::None
                && end_block == Block::None
                && text.ends_with(&end)
                && start.len() + end.len() == text.len()
                && text.starts_with(&start)
                && redact_cut_secret(&raw[..at], REDACTED) == raw[..at]
            {
                self.block = Block::None;
                self.open_raw.push_str(&raw[at..]);
                self.open_chars = self.open_raw.chars().count();
                self.open = end;
                self.continued = continued;
                self.carried = rest.carried;
                return start;
            }
        }
        let (mut start, _, carried) = self.read(&raw[..first.unwrap_or(0)], false);
        self.carried = carried;
        if !start.ends_with(REDACTED) {
            start = redact_cut_secret(&start, REDACTED);
            start.push_str(REDACTED);
        }
        self.open_raw = raw;
        self.hidden = true;
        self.continued = true;
        self.keep_marker(Block::None);
        start
    }
}

/// Places to cut `raw`, best first: between two words, and inside a word that is longer than any
/// secret should be.
fn cuts(raw: &str) -> impl Iterator<Item = usize> {
    let boundary = |ch: char| crate::js::is_js_whitespace(ch) || matches!(ch, ',' | ';');
    let between =
        CUT_DISTANCES.into_iter().filter_map(|distance| raw.len().checked_sub(distance)).flat_map(move |from| {
            let head = &raw[..raw.floor_char_boundary(from)];
            head.rmatch_indices(boundary)
                .take(CUTS_PER_DISTANCE)
                .map(|(at, found)| at + found.len())
                .collect::<Vec<_>>()
        });
    let nearest = CUT_DISTANCES[CUT_DISTANCES.len() - 1];
    let inside = raw.len().checked_sub(CUT_DISTANCES[0]).map(|from| raw.floor_char_boundary(from));
    let long_word = move |at: &usize| !raw[raw.floor_char_boundary(at.saturating_sub(nearest))..*at].contains(boundary);
    between.chain(inside.filter(long_word))
}

/// Redact one line, which starts inside `block`. Returns the block the line ends in.
fn redact_line(block: Block, line: &str, complete: bool, continued: bool) -> (String, Block) {
    let patterns = patterns();
    match block {
        Block::None => redact_outside_block(line, complete, continued),
        Block::PrivateKey => match patterns.pem_end.find(line).map(|found| &line[found.end()..]) {
            None => (String::new(), Block::PrivateKey),
            Some("" | "\n" | "\r\n") => (String::new(), Block::None),
            Some(after) => redact_outside_block(after, complete, true),
        },
        // An empty line ends a PuTTY key, and so does the last line of its file.
        Block::Putty if complete && matches!(line, "\n" | "\r\n") => (line.to_owned(), Block::None),
        Block::Putty if complete && patterns.putty_end.is_match(line) => (String::new(), Block::None),
        Block::Putty => (String::new(), Block::Putty),
    }
}

fn redact_outside_block(line: &str, complete: bool, continued: bool) -> (String, Block) {
    let patterns = patterns();
    let mut out = String::new();
    let mut rest = line;
    let mut continued = continued;
    loop {
        // `PuTTY-User-Key-File-3: is not supported` is a message about the format.
        let is_key =
            |found: &regex::Captures<'_>| found.get(1).is_none_or(|header| !is_putty_sentence(&rest[header.end()..]));
        let Some(begin) = patterns.key_begin.captures_iter(rest).find(is_key) else {
            out.push_str(&redact_line_part(rest, continued));
            return (out, Block::None);
        };
        let (at, found_end) = begin.get(0).map_or((0, 0), |found| (found.start(), found.end()));
        let block = if begin.get(1).is_some() { Block::Putty } else { Block::PrivateKey };
        out.push_str(&redact_line_part(&rest[..at], continued));
        out.push_str(REDACTED_PRIVATE_KEY);
        if block == Block::PrivateKey
            && let Some(end) = patterns.pem_end.find(&rest[found_end..])
        {
            rest = &rest[found_end + end.end()..];
            continued = true;
            continue;
        }
        if complete {
            out.push('\n');
        }
        return (out, block);
    }
}

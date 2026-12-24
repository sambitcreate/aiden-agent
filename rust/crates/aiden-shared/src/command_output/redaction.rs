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

use std::sync::LazyLock;

use regex::Regex;

use super::trim_command_output_tail;
use crate::redaction::{
    redact_credential_tokens, redact_cut_secret, redact_registered_secrets, redact_url_credentials,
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

struct Patterns {
    pem_begin: Regex,
    pem_end: Regex,
    putty_header: Regex,
    /// The last lines of a PuTTY key file.
    putty_end: Regex,
    /// Name and separator of `ENV_OR_KEYED_SECRET_ASSIGNMENT`. The left boundary and the value are
    /// checked by hand, because the TS pattern does both with lookarounds and backtracking.
    keyed_name: Regex,
    /// `STANDALONE_AUTH_SCHEME`.
    auth_scheme: Regex,
}

fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|_| unreachable!("a pattern of this module is a constant"))
}

fn patterns() -> &'static Patterns {
    static PATTERNS: LazyLock<Patterns> = LazyLock::new(|| Patterns {
        pem_begin: compile(r"(?i)-----BEGIN (?:[^-\r\n]+ )?PRIVATE KEY(?: BLOCK)?-----"),
        pem_end: compile(r"(?i)-----END (?:[^-\r\n]+ )?PRIVATE KEY(?: BLOCK)?-----"),
        putty_header: compile(r"(?i)PuTTY-User-Key-File-[123]:"),
        putty_end: compile(r"(?i)^Private-(?:MAC|Hash):"),
        // Main allows 48 characters before the keyword so that its engine cannot backtrack for
        // long. This engine is linear, so a longer prefix does not hide a name.
        keyed_name: compile(concat!(
            r"(?i)((?:[A-Za-z0-9_-]*[_-])?(?:access[._ -]?token|api[._ -]?key|auth(?:orization)?[._ -]?token",
            r"|authorization|aws[._ -]?(?:access[._ -]?key[._ -]?id|secret[._ -]?access[._ -]?key|session[._ -]?token)",
            r"|client[._ -]?secret|connection[._ -]?string|cookie|credential(?:s)?|database[._ -]?url|db[._ -]?url",
            r"|encryption[._ -]?key|github[._ -]?token|id[._ -]?token|passwd|password|private[._ -]?key",
            r"|private[._ -]?token|pwd|refresh[._ -]?token|secret(?:[._ -]?(?:key|token))?",
            r"|session[._ -]?(?:id|key|secret|token)|set[._ -]?cookie|signing[._ -]?key|token))",
            r#"(?:\\*["'])?([ \t]*[:=][ \t]*)"#,
        )),
        auth_scheme: compile(r"(?i)(Bearer|Basic)[ \t]+[A-Za-z0-9._~+/=-]{8,}"),
    });
    &PATTERNS
}

/// The first line break after `start`, or the end of `line`.
fn line_end(line: &str, start: usize) -> usize {
    line[start..].find(['\r', '\n']).map_or(line.len(), |at| start + at)
}

/// `[^\s,;&\r\n]+`
fn word_end(line: &str, start: usize) -> usize {
    line[start..]
        .char_indices()
        .find(|(_, ch)| crate::js::is_js_whitespace(*ch) || matches!(ch, ',' | ';' | '&'))
        .map_or(line.len(), |(offset, _)| start + offset)
}

/// The closing quote of the string that starts at `start`, or the end of the line when the rest of
/// the string is on another line or has not arrived yet.
fn quoted_end(line: &str, start: usize) -> Option<usize> {
    let bytes = line.as_bytes();
    let quote = *bytes.get(start).filter(|byte| matches!(byte, b'"' | b'\''))?;
    let end = line_end(line, start);
    let mut at = start + 1;
    while at < end {
        match bytes[at] {
            b'\\' => at += 1,
            byte if byte == quote => return Some(at + 1),
            _ => {}
        }
        at += 1;
    }
    Some(end)
}

/// Where the value ends that follows `name` and `separator`, or `None` when nothing follows.
fn value_end(line: &str, name: std::ops::Range<usize>, separator: std::ops::Range<usize>) -> Option<usize> {
    let start = separator.end;
    let bytes = line.as_bytes();
    if word_end(line, start) == start {
        return None;
    }
    let lower = line[name.clone()].to_ascii_lowercase();
    if line[separator.clone()].contains(':') && (lower.ends_with("cookie") || lower.ends_with("authorization")) {
        // A header holds several words (`Token abc`, `a=1; b=2`). It ends with the line, or with
        // the string it is written in (`-H "Authorization: Token abc" https://…`).
        let quote = name.start.checked_sub(1).map(|at| bytes[at]).filter(|byte| matches!(byte, b'"' | b'\''));
        let line_end = line_end(line, start);
        let Some(quote) = quote else { return Some(line_end) };
        let end = bytes[start..line_end].iter().position(|byte| *byte == quote);
        if let Some(end) = end.filter(|end| *end > 0) {
            return Some(start + end);
        }
    }
    if let Some(end) = quoted_end(line, start) {
        return Some(end);
    }
    // One line of `env` or of a dotenv file (not a `--db-password=` flag): the rest of the line is
    // the value, whatever it holds.
    let assigned = &line[separator.clone()] == "=" && !lower.starts_with('-');
    let before = line[..name.start].rsplit(['\r', '\n']).next().unwrap_or_default();
    if assigned && matches!(before.trim_matches([' ', '\t']), "" | "export") {
        return Some(line_end(line, start));
    }
    let first = word_end(line, start);
    if ["basic", "bearer"].iter().any(|scheme| line[start..first].eq_ignore_ascii_case(scheme)) {
        let next = first + bytes[first..].iter().take_while(|byte| matches!(byte, b' ' | b'\t')).count();
        let end = word_end(line, next);
        if next > first && end > next {
            return Some(end);
        }
    }
    Some(first)
}

/// `ENV_OR_KEYED_SECRET_ASSIGNMENT`: keep the name, mask the value.
fn redact_assignments(line: &str) -> String {
    let word = |ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-');
    let mut out = String::with_capacity(line.len());
    let (mut copied, mut search) = (0usize, 0usize);
    while let Some(captures) = patterns().keyed_name.captures_at(line, search) {
        let (Some(name), Some(separator)) = (captures.get(1), captures.get(2)) else { break };
        // `?token=` and `&token=` belong to a URL, whose other parameters stay readable.
        let boundary = !line[..name.start()].ends_with(|ch: char| word(ch) || matches!(ch, '?' | '&'));
        let end = if boundary { value_end(line, name.range(), separator.range()) } else { None };
        if let Some(end) = end {
            out.push_str(&line[copied..separator.end()]);
            out.push_str(REDACTED);
            copied = end;
            search = end;
            continue;
        }
        // Go on at the next word of the refused name (`xaccess token=`), or after it.
        let mut chars = line[name.range()].char_indices().skip_while(|(_, ch)| word(*ch));
        search = chars.find(|(_, ch)| word(*ch)).map_or(name.end(), |(offset, _)| name.start() + offset);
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
    if line.is_empty() {
        return String::new();
    }
    let line = redact_registered_secrets(line, REDACTED);
    let line = redact_url_credentials(&line);
    let line = redact_assignments(&line);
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
        let mut lines = chunk.split_inclusive('\n').peekable();
        while let Some(piece) = lines.next() {
            self.open_raw.push_str(piece);
            if piece.ends_with('\n') {
                let raw = std::mem::take(&mut self.open_raw);
                let (text, block) = redact_line(self.block, &raw, true);
                done.push_str(&text);
                self.block = block;
                self.open_chars = 0;
                self.open.clear();
                continue;
            }
            debug_assert!(lines.peek().is_none());
            self.open_chars += piece.chars().count();
            let (text, block) = redact_line(self.block, &self.open_raw, false);
            self.open = text;
            if self.block != Block::None && block == self.block {
                self.open_raw = trim_command_output_tail(&self.open_raw, MAX_PEM_END_CARRY_BYTES).text;
                self.open_chars = self.open_raw.len();
            } else if self.open_chars > MAX_OPEN_LINE_CHARS {
                // A line without an end: hand out what there is, and start again after it.
                self.open_raw.clear();
                self.open_chars = 0;
                self.block = block;
                done.push_str(&redact_cut_secret(&std::mem::take(&mut self.open), REDACTED));
            }
        }
        done
    }
}

/// Redact one line, which starts inside `block`. Returns the block the line ends in.
fn redact_line(block: Block, line: &str, complete: bool) -> (String, Block) {
    let patterns = patterns();
    match block {
        Block::None => redact_outside_block(line, complete),
        Block::PrivateKey => match patterns.pem_end.find(line).map(|found| &line[found.end()..]) {
            None => (String::new(), Block::PrivateKey),
            Some("" | "\n" | "\r\n") => (String::new(), Block::None),
            Some(after) => redact_outside_block(after, complete),
        },
        // An empty line ends a PuTTY key, and so does the last line of its file.
        Block::Putty if complete && matches!(line, "\n" | "\r\n") => (line.to_owned(), Block::None),
        Block::Putty if complete && patterns.putty_end.is_match(line) => (String::new(), Block::None),
        Block::Putty => (String::new(), Block::Putty),
    }
}

fn redact_outside_block(line: &str, complete: bool) -> (String, Block) {
    let patterns = patterns();
    let mut out = String::new();
    let mut rest = line;
    loop {
        let pem = patterns.pem_begin.find(rest);
        let putty = patterns.putty_header.find(rest);
        let (at, block) = match (pem, putty) {
            (Some(pem), putty) if putty.is_none_or(|putty| pem.start() <= putty.start()) => {
                (pem.start(), Block::PrivateKey)
            }
            (_, Some(putty)) => (putty.start(), Block::Putty),
            _ => {
                out.push_str(&redact_command_output_line(rest));
                return (out, Block::None);
            }
        };
        out.push_str(&redact_command_output_line(&rest[..at]));
        out.push_str(REDACTED_PRIVATE_KEY);
        if block == Block::PrivateKey
            && let Some(end) = patterns.pem_end.find(&rest[at..])
        {
            rest = &rest[at + end.end()..];
            continue;
        }
        if complete {
            out.push('\n');
        }
        return (out, block);
    }
}

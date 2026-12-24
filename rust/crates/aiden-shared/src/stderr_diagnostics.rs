//! Bounded stderr records of child processes: stdio MCP servers and ACP agents
//! (`main/shared/stderr-diagnostics.ts`).
//!
//! Strips ANSI escapes, groups multiline JSON, Node `util.inspect` and private-key blocks into one
//! record, bounds the buffer, and redacts credentials before anything is handed out.
//!
//! Three places are stricter than the TypeScript, where a secret could straddle a forced cut:
//! the unread rest of an oversized line is dropped instead of becoming its own record, a
//! registered secret cut by the bound is masked, and a private key may start anywhere in a line.

use std::sync::LazyLock;

use regex::Regex;

use crate::redaction::{redact_cut_secret, redact_diagnostic_text};

pub const DEFAULT_STDERR_MAX_BUFFER_BYTES: usize = 64 * 1024;
const MIN_BUFFER_BYTES: usize = 256;
const PLACEHOLDER: &str = "[redacted]";

/// `stripAnsi`: remove CSI, OSC and two-byte escape sequences.
pub fn strip_ansi(text: &str) -> String {
    static ESCAPE: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[@-Z\\-_])").ok());
    match ESCAPE.as_ref() {
        Some(escape) if text.contains('\u{1b}') => escape.replace_all(text, "").into_owned(),
        _ => text.to_owned(),
    }
}

/// `new StringDecoder("utf8")`: lossy decoding that keeps a character split across reads whole.
#[derive(Debug, Default)]
pub struct Utf8Decoder {
    pending: Vec<u8>,
}

impl Utf8Decoder {
    pub fn decode(&mut self, chunk: &[u8]) -> String {
        self.pending.extend_from_slice(chunk);
        let keep = incomplete_tail(&self.pending);
        let ready = self.pending.len() - keep;
        let text = String::from_utf8_lossy(&self.pending[..ready]).into_owned();
        self.pending.drain(..ready);
        text
    }

    pub fn finish(&mut self) -> String {
        let text = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        text
    }
}

/// The length of an unfinished but so far valid UTF-8 sequence at the end of `bytes`.
fn incomplete_tail(bytes: &[u8]) -> usize {
    (1..=bytes.len().min(3))
        .find(|length| {
            std::str::from_utf8(&bytes[bytes.len() - length..])
                .is_err_and(|error| error.valid_up_to() == 0 && error.error_len().is_none())
        })
        .unwrap_or(0)
}

fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    &text[..text.floor_char_boundary(max_bytes)]
}

/// Net `{}`/`[]` nesting of a line, ignoring delimiters inside quoted strings.
fn delimiter_delta(line: &str) -> i64 {
    let mut delta = 0;
    let mut quote = None;
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        match (quote, ch) {
            (Some(_), '\\') => {
                chars.next();
            }
            (Some(open), _) if ch == open => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(ch),
            (None, '{' | '[') => delta += 1,
            (None, '}' | ']') => delta -= 1,
            (None, _) => {}
        }
    }
    delta
}

/// The nesting a line leaves open when it starts a multiline JSON or `util.inspect` block.
fn opens_multiline_block(line: &str) -> i64 {
    let trimmed = line.trim();
    if trimmed.ends_with(['{', '[']) || trimmed.starts_with(['{', '[']) { delimiter_delta(trimmed).max(0) } else { 0 }
}

fn pem_marker(kind: &'static str) -> Option<Regex> {
    Regex::new(&format!(r"(?i)-----{kind} (?:[^-\n]+ )?PRIVATE KEY-----")).ok()
}

fn ends_private_key(line: &str) -> bool {
    static END: LazyLock<Option<Regex>> = LazyLock::new(|| pem_marker("END"));
    END.as_ref().is_some_and(|end| end.is_match(line))
}

/// The text around the last private key that starts in `text` and does not end in it.
fn open_private_key(text: &str) -> Option<(&str, &str)> {
    static BEGIN: LazyLock<Option<Regex>> = LazyLock::new(|| pem_marker("BEGIN"));
    let begin = BEGIN.as_ref()?.find_iter(text).last()?;
    let (before, after) = (&text[..begin.start()], &text[begin.end()..]);
    (!ends_private_key(after)).then_some((before, after))
}

/// A line of a private-key body, bare or as a quoted string continuation.
fn is_key_material(line: &str) -> bool {
    let line = line.trim();
    let body = line.trim_matches(|ch: char| ch.is_whitespace() || matches!(ch, '"' | '\'' | ',' | '|'));
    line.is_empty()
        || ["Proc-Type:", "DEK-Info:"].iter().any(|header| body.starts_with(header))
        || (body.len() >= 16 && body.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"+/=\\".contains(&byte)))
}

/// Lines of one unfinished record.
#[derive(Default)]
struct Block {
    lines: Vec<String>,
    bytes: usize,
    depth: i64,
}

impl Block {
    fn push(&mut self, line: String) {
        self.bytes += line.len() + 1;
        self.lines.push(line);
    }

    fn fits(&self, line: &str, max: usize) -> bool {
        self.bytes + line.len() < max
    }

    fn is_open(&self) -> bool {
        !self.lines.is_empty()
    }

    fn take(&mut self) -> String {
        std::mem::take(self).lines.join("\n")
    }
}

/// `StderrDiagnosticFramer`: turns raw stderr into redacted, bounded records.
pub struct StderrDiagnosticFramer {
    on_record: Box<dyn FnMut(String) + Send>,
    max_buffer_bytes: usize,
    decoder: Utf8Decoder,
    partial: String,
    block: Block,
    pem: Block,
    /// The open private key began in the middle of a line, so its next line decides if it is one.
    pem_unsure: bool,
    discarding_pem: bool,
    discarding_line: bool,
}

impl StderrDiagnosticFramer {
    pub fn new(on_record: impl FnMut(String) + Send + 'static) -> Self {
        Self::with_max_buffer_bytes(DEFAULT_STDERR_MAX_BUFFER_BYTES, on_record)
    }

    pub fn with_max_buffer_bytes(max_buffer_bytes: usize, on_record: impl FnMut(String) + Send + 'static) -> Self {
        Self {
            on_record: Box::new(on_record),
            max_buffer_bytes: max_buffer_bytes.max(MIN_BUFFER_BYTES),
            decoder: Utf8Decoder::default(),
            partial: String::new(),
            block: Block::default(),
            pem: Block::default(),
            pem_unsure: false,
            discarding_pem: false,
            discarding_line: false,
        }
    }

    /// Feed raw bytes. A character split across chunks is decoded once whole.
    pub fn push_bytes(&mut self, chunk: &[u8]) {
        let text = self.decoder.decode(chunk);
        self.push(&text);
    }

    /// Feed decoded text.
    pub fn push(&mut self, text: &str) {
        let mut rest = text;
        while let Some(newline) = rest.find('\n') {
            self.partial.push_str(&rest[..newline]);
            rest = &rest[newline + 1..];
            if self.discarding_line {
                self.scan_discarded_line();
                self.partial.clear();
                self.discarding_line = false;
            } else {
                let line = std::mem::take(&mut self.partial);
                self.handle_line(line.strip_suffix('\r').unwrap_or(&line));
            }
        }
        self.partial.push_str(rest);
        if self.discarding_line {
            self.scan_discarded_line();
        } else {
            self.enforce_buffer_bound();
        }
    }

    /// Emit the trailing incomplete line and any open block. Called when the stream ends.
    pub fn flush(&mut self) {
        let tail = self.decoder.finish();
        self.push(&tail);
        let line = std::mem::take(&mut self.partial);
        if !std::mem::take(&mut self.discarding_line) && !line.is_empty() {
            self.handle_line(line.strip_suffix('\r').unwrap_or(&line));
        }
        self.emit_pem();
        self.discarding_pem = false;
        self.emit_block();
    }

    fn handle_line(&mut self, raw: &str) {
        let line = strip_ansi(raw);
        if self.discarding_pem {
            self.discarding_pem = !ends_private_key(&line);
        } else if self.pem.is_open() {
            let ends = ends_private_key(&line);
            if std::mem::take(&mut self.pem_unsure) && !ends && !is_key_material(&line) {
                // Prose that only mentioned the marker.
                self.emit_pem();
                self.start_record(line);
            } else if self.pem.fits(&line, self.max_buffer_bytes) {
                self.pem.push(line);
                if ends {
                    self.emit_pem();
                }
            } else {
                // Emit the redacted beginning and drop key material up to the END line.
                self.emit_pem();
                self.discarding_pem = !ends;
            }
        } else if self.block.is_open() {
            if self.block.fits(&line, self.max_buffer_bytes) {
                self.block.depth += delimiter_delta(&line);
                self.block.push(line);
                if self.block.depth <= 0 {
                    self.emit_block();
                }
            } else {
                self.cut_block();
                if self.discarding_pem {
                    self.discarding_pem = !ends_private_key(&line);
                } else {
                    self.start_record(line);
                }
            }
        } else {
            self.start_record(line);
        }
    }

    fn start_record(&mut self, line: String) {
        if line.trim().is_empty() {
            return;
        }
        let fits = line.len() < self.max_buffer_bytes;
        let depth = opens_multiline_block(&line);
        if depth > 0 && fits {
            self.block.depth = depth;
            self.block.push(line);
        } else if let Some((before, after)) = open_private_key(&line)
            && (before.trim().is_empty() || after.trim().is_empty())
        {
            if fits {
                self.pem_unsure = !before.trim().is_empty();
                self.pem.push(line);
            } else {
                self.emit(&line);
                self.discarding_pem = true;
            }
        } else {
            self.emit(&line);
        }
    }

    /// The dropped rest of a line can still start or end a private key.
    fn scan_discarded_line(&mut self) {
        let line = strip_ansi(&self.partial);
        if open_private_key(&line).is_some() {
            self.discarding_pem = true;
        } else if ends_private_key(&line) {
            self.discarding_pem = false;
        }
        self.keep_partial_tail();
    }

    /// Keep the end of the line: it may turn out to hold part of a key marker.
    fn keep_partial_tail(&mut self) {
        let keep = self.partial.ceil_char_boundary(self.partial.len().saturating_sub(MIN_BUFFER_BYTES));
        self.partial.drain(..keep);
    }

    fn enforce_buffer_bound(&mut self) {
        if self.block.bytes + self.pem.bytes + self.partial.len() <= self.max_buffer_bytes {
            return;
        }
        if self.pem.is_open() || self.discarding_pem {
            self.emit_pem();
            self.discarding_pem = true;
            self.keep_partial_tail();
            return;
        }
        self.cut_block();
        if self.partial.len() > self.max_buffer_bytes {
            let line = strip_ansi(&self.partial);
            self.discarding_line = true;
            self.keep_partial_tail();
            if self.discarding_pem {
                return;
            }
            self.discarding_pem = open_private_key(&line).is_some();
            self.emit(&redact_cut_secret(&line, PLACEHOLDER));
        }
    }

    fn emit_pem(&mut self) {
        if self.pem.is_open() {
            let record = self.pem.take();
            self.emit(&record);
        }
    }

    fn emit_block(&mut self) {
        if self.block.is_open() {
            let record = self.block.take();
            self.emit(&record);
        }
    }

    /// End a block that outgrew the bound. A private key open in it goes on in the next lines.
    fn cut_block(&mut self) {
        self.discarding_pem |= open_private_key(&self.block.lines.join("\n")).is_some();
        self.emit_block();
    }

    /// Redact the whole record before bounding it, so the cut can never leave half a secret.
    fn emit(&mut self, record: &str) {
        if !record.trim().is_empty() {
            let redacted = redact_diagnostic_text(record);
            (self.on_record)(truncate_utf8(&redacted, self.max_buffer_bytes).to_owned());
        }
    }
}

/// The last records of a child's stderr, already redacted, joined by newlines and bounded.
#[derive(Debug, Clone)]
pub struct StderrTail {
    text: String,
    max_bytes: usize,
}

impl StderrTail {
    pub fn new(max_bytes: usize) -> Self {
        Self { text: String::new(), max_bytes }
    }

    pub fn push(&mut self, record: &str) {
        if !self.text.is_empty() {
            self.text.push('\n');
        }
        self.text.push_str(record);
        let cut = self.text.len() - last_bytes(&self.text, self.max_bytes).len();
        self.text.drain(..cut);
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// At most the last `max_bytes` bytes.
    pub fn last(&self, max_bytes: usize) -> &str {
        last_bytes(&self.text, max_bytes)
    }
}

fn last_bytes(text: &str, max_bytes: usize) -> &str {
    &text[text.ceil_char_boundary(text.len().saturating_sub(max_bytes))..]
}

#[cfg(test)]
mod tests {
    use super::*;

    // rust-only: Node's StringDecoder does this for the TypeScript.
    #[test]
    fn the_decoder_joins_split_characters_and_replaces_invalid_bytes() {
        let mut decoder = Utf8Decoder::default();
        let bytes = "aé漢😀".as_bytes();
        let text: String = bytes.chunks(1).map(|byte| decoder.decode(byte)).collect();
        assert_eq!(text + &decoder.finish(), "aé漢😀");
        assert_eq!(decoder.decode(b"x\xffy\xe6"), "x\u{fffd}y");
        assert_eq!(decoder.finish(), "\u{fffd}");
    }
}

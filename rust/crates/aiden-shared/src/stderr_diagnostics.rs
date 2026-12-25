//! Bounded stderr records of child processes: stdio MCP servers and ACP agents
//! (`main/shared/stderr-diagnostics.ts`).
//!
//! Strips ANSI escapes, groups multiline JSON, Node `util.inspect` and private-key blocks into one
//! record, bounds the buffer, and redacts credentials before anything is handed out.
//!
//! It is stricter than the TypeScript where a secret could straddle two records: the unread rest of
//! an oversized line is dropped instead of becoming its own record, a registered secret cut by the
//! bound is masked, a private key may start anywhere in a line and be a PuTTY or PGP key, and a line
//! that ends in a credential's name (`password:`, `token: |`) or in the middle of its value
//! (`password: "a`) waits for the rest. A line that starts with another setting is not that value.

use std::sync::LazyLock;

use regex::Regex;

use crate::credential::value::starts_setting;
use crate::credential_names::{is_credential_flag, is_credential_name};
use crate::credential_text::is_putty_sentence;
use crate::redaction::{leaves_credential_open, redact_cut_diagnostic_text, redact_diagnostic_text};

pub const DEFAULT_STDERR_MAX_BUFFER_BYTES: usize = 64 * 1024;
const MIN_BUFFER_BYTES: usize = 256;
/// The most lines of a quoted value. A quote that closes later belongs to other text.
const MAX_STRING_LINES: usize = 20;

/// The most settings between `name: DB_PASSWORD` and its `value: x`.
const MAX_PAIR_LINES: usize = 2;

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

/// The first or last line of a private key: PEM, PGP or PuTTY's own format.
fn key_marker(kind: &'static str, putty: &'static str) -> Option<Regex> {
    Regex::new(&format!(r"(?i)----[- ]{kind} (?:[^-\n]+ )?PRIVATE KEY(?: BLOCK)?[- ]----|{putty}")).ok()
}

fn ends_private_key(line: &str) -> bool {
    static END: LazyLock<Option<Regex>> = LazyLock::new(|| key_marker("END", r"\bPrivate-MAC:"));
    END.as_ref().is_some_and(|end| end.is_match(line))
}

/// The text around the last private key that starts in `text` and does not end in it.
fn open_private_key(text: &str) -> Option<(&str, &str)> {
    static BEGIN: LazyLock<Option<Regex>> = LazyLock::new(|| key_marker("BEGIN", r"PuTTY-User-Key-File-\d:[^\n]*"));
    let is_key =
        |begin: &regex::Match<'_>| !begin.as_str().split_once(':').is_some_and(|(_, after)| is_putty_sentence(after));
    let begin = BEGIN.as_ref()?.find_iter(text).filter(is_key).last()?;
    let (before, after) = (&text[..begin.start()], &text[begin.end()..]);
    (!ends_private_key(after)).then_some((before, after))
}

/// Whether the line after this first line of a key has to show that it is one: a log line may name the
/// format of a PuTTY key without holding one.
fn key_is_unsure(before: &str, line: &str) -> bool {
    !before.trim().is_empty() || line.to_ascii_lowercase().contains("putty")
}

const KEY_HEADERS: [&str; 9] = [
    "Proc-Type:",
    "DEK-Info:",
    "Version:",
    "Comment:",
    "Hash:",
    "Charset:",
    "Encryption:",
    "Public-Lines:",
    "Private-Lines:",
];

/// What a record that names a credential still waits for.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Awaited {
    /// The value, on the next line with text.
    #[default]
    Value,
    /// More lines `- item`.
    List,
    /// A setting `value: x` close behind `name: DB_PASSWORD`.
    Pair,
    /// Every indented line of a YAML block.
    Block,
    /// The end of a quoted value.
    String,
}

/// What a line leaves open when it ends in a credential's name or in its value.
fn awaits_value(line: &str) -> Option<Awaited> {
    static NAMED: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(concat!(
            r#"([A-Za-z][A-Za-z0-9_.-]*(?: [A-Za-z]+){0,2})(?:\\*["'])?\s*[:=]\s*"#,
            r"(?:[!&]\S+\s+)*([|>][-+0-9]{0,2})?(?:\s+#.*)?\s*$",
        ))
        .ok()
    });
    let trimmed = line.trim_end();
    let header = trimmed.strip_suffix("Bearer").or_else(|| trimmed.strip_suffix("bearer"));
    if header.is_some_and(|before| before.trim().is_empty() || before.to_ascii_lowercase().contains("authorization")) {
        return Some(Awaited::Value);
    }
    static PAIR: LazyLock<Option<Regex>> = LazyLock::new(|| {
        let name = r"[A-Za-z][A-Za-z0-9_.-]*";
        Regex::new(&format!(
            r#"(?i)\b(?:name|key|header|variable)["']?\s*[:=]\s*["']?({name})["']?\s*,?$|\s--?({name})\s*\\$"#
        ))
        .ok()
    });
    if let Some(found) = PAIR.as_ref()?.captures(trimmed) {
        // `tool --password \` has its value on the next line of the command.
        if found.get(2).is_some_and(|flag| is_credential_flag(flag.as_str())) {
            return Some(Awaited::Value);
        }
        if found.get(1).is_some_and(|name| is_credential_name(name.as_str())) {
            return Some(Awaited::Pair);
        }
    }
    if let Some(found) = NAMED.as_ref()?.captures(trimmed)
        && is_credential_name(&found[1])
    {
        return Some(if found.get(2).is_some() { Awaited::Block } else { Awaited::Value });
    }
    leaves_credential_open(line).then_some(Awaited::String)
}

fn ends_in_separator(line: &str) -> bool {
    line.trim_end().ends_with([':', '='])
}

/// A line of a private-key body, bare or as a quoted string continuation.
fn is_key_material(line: &str) -> bool {
    let line = line.trim();
    let body = line.trim_matches(|ch: char| ch.is_whitespace() || matches!(ch, '"' | '\'' | ',' | '|'));
    line.is_empty()
        || KEY_HEADERS.iter().any(|header| body.starts_with(header))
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
    /// A line that ends in a credential's name, and its value so far.
    named: Block,
    awaited: Awaited,
    /// The rest of a YAML block that outgrew the bound.
    discarding_named: bool,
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
            named: Block::default(),
            awaited: Awaited::default(),
            discarding_named: false,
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
        self.discarding_named = false;
        self.emit_named();
        self.emit_block();
    }

    fn handle_line(&mut self, raw: &str) {
        let line = strip_ansi(raw);
        if self.discarding_named {
            if line.trim().is_empty() || line.starts_with([' ', '\t']) {
                self.discarding_pem &= !ends_private_key(&line);
                return;
            }
            self.discarding_named = false;
        }
        if self.named.is_open() {
            self.continue_named(line);
        } else if self.discarding_pem {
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

    /// The line after a credential's name.
    fn continue_named(&mut self, line: String) {
        let blank = line.trim().is_empty();
        let ends = match self.awaited {
            Awaited::Block => !blank && !line.starts_with([' ', '\t']),
            // The value is empty: this line is a setting of its own.
            Awaited::Value => starts_setting(&line, line.len() - line.trim_start().len()),
            Awaited::List => !line.trim_start().starts_with("- "),
            Awaited::Pair => {
                let text = line.len() - line.trim_start().len();
                self.named.lines.len() > MAX_PAIR_LINES
                    || line[text..].starts_with("- ")
                    || !starts_setting(&line, text)
            }
            Awaited::String => self.named.lines.len() >= MAX_STRING_LINES,
        };
        if ends {
            if self.awaited == Awaited::Block && open_private_key(&self.named.lines.join("\n")).is_some() {
                // The key in the block is not over: this line decides if it goes on.
                self.pem = std::mem::take(&mut self.named);
                self.pem_unsure = true;
                self.handle_line(&line);
            } else {
                self.emit_named();
                self.start_record(line);
            }
            return;
        }
        if !self.named.fits(&line, self.max_buffer_bytes) {
            self.cut_named(&line);
            return;
        }
        if self.awaited == Awaited::Value && !blank {
            // A value of several lines stays one record with its name.
            let depth = opens_multiline_block(&line);
            if depth > 0 {
                self.block = std::mem::take(&mut self.named);
                self.block.depth = depth;
                self.block.push(line);
                return;
            }
            if let Some((before, _)) = open_private_key(&line) {
                self.pem_unsure = key_is_unsure(before, &line);
                self.pem = std::mem::take(&mut self.named);
                self.pem.push(line);
                return;
            }
            let next = if line.trim_start().starts_with("- ") { Some(Awaited::List) } else { awaits_value(&line) };
            self.named.push(line);
            match next {
                Some(next) => self.awaited = next,
                None => self.emit_named(),
            }
            return;
        }
        if self.awaited == Awaited::Pair && line.to_ascii_lowercase().contains("value") {
            let next = awaits_value(&line).or_else(|| ends_in_separator(&line).then_some(Awaited::Value));
            self.named.push(line);
            match next {
                Some(next) => self.awaited = next,
                None => self.emit_named(),
            }
            return;
        }
        self.named.push(line);
        if self.awaited == Awaited::String && !leaves_credential_open(&self.named.lines.join("\n")) {
            self.emit_named();
        }
    }

    /// End a value that outgrew the bound: `line` and the rest of it are dropped, and so is the rest
    /// of a private key that is open in it.
    fn cut_named(&mut self, line: &str) {
        self.discarding_pem = open_private_key(&format!("{}\n{line}", self.named.lines.join("\n"))).is_some();
        self.discarding_named = self.awaited == Awaited::Block;
        let record = self.named.take();
        self.emit_cut(&record);
    }

    fn emit_named(&mut self) {
        if self.named.is_open() {
            let record = self.named.take();
            self.emit(&record);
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
                self.pem_unsure = key_is_unsure(before, &line);
                self.pem.push(line);
            } else {
                self.emit_cut(&line);
                self.discarding_pem = true;
            }
        } else if let Some(awaited) = fits.then_some(&line).and_then(|line| awaits_value(line)) {
            self.awaited = awaited;
            self.named.push(line);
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
        if self.block.bytes + self.pem.bytes + self.named.bytes + self.partial.len() <= self.max_buffer_bytes {
            return;
        }
        if self.named.is_open() {
            // The line in progress belongs to the value: drop it with the rest of the value.
            let line = strip_ansi(&self.partial);
            self.cut_named(&line);
            self.discarding_line = true;
            self.keep_partial_tail();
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
            self.emit_cut(&line);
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
        let record = self.block.take();
        self.discarding_pem |= open_private_key(&record).is_some();
        self.emit_cut(&record);
    }

    /// Redact the whole record before bounding it, so the cut can never leave half a secret.
    fn emit(&mut self, record: &str) {
        self.hand_out(record, redact_diagnostic_text);
    }

    /// [`emit`](Self::emit) for a record whose rest is dropped: the cut may be inside a credential.
    fn emit_cut(&mut self, record: &str) {
        self.hand_out(record, redact_cut_diagnostic_text);
    }

    fn hand_out(&mut self, record: &str, redact: fn(&str) -> String) {
        if !record.trim().is_empty() {
            (self.on_record)(truncate_utf8(&redact(record), self.max_buffer_bytes).to_owned());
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

    fn records(text: &str, max: usize) -> Vec<String> {
        let records = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = std::sync::Arc::clone(&records);
        let mut framer = StderrDiagnosticFramer::with_max_buffer_bytes(max, move |record| {
            sink.lock().expect("records").push(record);
        });
        framer.push(text);
        framer.flush();
        records.lock().expect("records").clone()
    }

    // rust-only: main redacts line by line, which leaves the value (.orch/ELECTRON-DEFECTS.md).
    #[test]
    fn a_value_on_another_line_than_its_name_is_masked() {
        let secret = "q7Zp0xW3vN8mT2";
        for text in [
            format!("db:\n  password: |\n    {secret}\n    {secret}\nhost: a"),
            format!("botToken: >-\n  {secret}\nhost: a"),
            format!("Password:\n{secret}\nhost: a"),
            format!("Enter your api key:\n\n{secret}\nhost: a"),
            format!("Authorization: Bearer\n{secret}\nhost: a"),
            format!(
                "PuTTY-User-Key-File-2: ssh-rsa\nComment: me\nPrivate-Lines: 1\n{secret}\nPrivate-MAC: 12\nhost: a"
            ),
            format!("loaded PuTTY-User-Key-File-3: ssh-rsa\nEncryption: none\n{secret}\nPrivate-MAC: 12\nhost: a"),
            format!("-----BEGIN PGP PRIVATE KEY BLOCK-----\n\n{secret}\n-----END PGP PRIVATE KEY BLOCK-----\nhost: a"),
        ] {
            let shown = records(&text, DEFAULT_STDERR_MAX_BUFFER_BYTES).join("\n");
            assert!(!shown.contains(secret), "{text}: {shown}");
            assert!(shown.ends_with("host: a"), "{text}: {shown}");
        }
        // A value longer than the buffer is dropped, and what follows is still read.
        for text in [
            format!("token: |\n{}host: a", format!("  {secret} {}\n", "a".repeat(60)).repeat(40)),
            format!("token: |\n  {}{secret}\n  {secret}\nhost: a", "a".repeat(600)),
            format!("token:\n{}{secret}\nhost: a", "a".repeat(600)),
        ] {
            let shown = records(&text, 256).join("\n");
            assert!(!shown.contains(secret) && shown.ends_with("host: a"), "{shown}");
        }
        // A private key on the lines after its name, also one that outgrows the buffer.
        let body = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7Zp0xW3vN8mT2";
        for (name, kind) in [
            ("Private key:", "PRIVATE KEY"),
            ("Using private key:", "RSA PRIVATE KEY"),
            ("SSH_PRIVATE_KEY=", "OPENSSH PRIVATE KEY"),
            ("privateKey:\n", "PRIVATE KEY"),
            ("ssh_key: |\n ", "PRIVATE KEY"),
            ("private_key:\nloaded", "PRIVATE KEY"),
        ] {
            for lines in [1, 3, 40] {
                let text = format!(
                    "{name}\n-----BEGIN {kind}-----\n{}{secret}\n-----END {kind}-----\nhost: a",
                    format!("{body}\n").repeat(lines)
                );
                for (text, max) in [(text.clone(), DEFAULT_STDERR_MAX_BUFFER_BYTES), (text, 256)] {
                    let shown = records(&text, max).join("\n");
                    assert!(!shown.contains(body) && !shown.contains(secret), "{text}: {shown}");
                    assert!(shown.ends_with("host: a"), "{text}: {shown}");
                }
            }
        }
        assert_eq!(
            records(
                &format!("Private key:\n-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\ndone"),
                4096
            ),
            ["Private key:\n[redacted]", "done"]
        );
        // The first line of the key alone is longer than the buffer.
        for name in ["Private key:", "private_key: |"] {
            let text = format!(
                "{name}\n  -----BEGIN PRIVATE KEY-----{}\n  {body}\n{body}\n  -----END PRIVATE KEY-----\nhost: a",
                "a".repeat(900)
            );
            let shown = records(&text, 256).join("\n");
            assert!(!shown.contains(body) && shown.ends_with("host: a"), "{shown}");
        }
        // An object after a credential's name is one record, and all of it is the value.
        let shown = records(&format!("password:\n{{\n  \"value\": \"{secret}\"\n}}\nhost: a"), 4096);
        assert_eq!(shown, ["password:\n[redacted]", "host: a"]);
        // A sentence that names a key format, and a block nobody calls a credential.
        assert_eq!(
            records("PuTTY-User-Key-File-3: unsupported\nretrying\nnotes: |\n  one\nend", 4096),
            ["[redacted]", "retrying", "notes: |", "  one", "end"]
        );
    }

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

//! Bounded stderr records of child processes: stdio MCP servers and ACP agents
//! (`main/shared/stderr-diagnostics.ts`).
//!
//! Strips ANSI escapes, groups multiline JSON, Node `util.inspect` and private-key blocks into one
//! record, bounds the buffer, and redacts credentials before anything is handed out.
//!
//! It is stricter than the TypeScript where a secret could straddle two records: the unread rest of
//! an oversized line is dropped instead of becoming its own record, a registered secret cut by the
//! bound is masked, and a private key may start anywhere in a line and be a PuTTY or PGP key. What the
//! rules of this app find in a line ([`LineRules`]) is kept with it until its record is handed out, so a
//! value may be in another record than its name.

use std::sync::LazyLock;

use regex::Regex;

use crate::credential::extra::{Extra, LineRules, Place, is_putty_sentence, key_blocks};
use crate::redaction::redact_diagnostic_record;

pub const DEFAULT_STDERR_MAX_BUFFER_BYTES: usize = 64 * 1024;
const MIN_BUFFER_BYTES: usize = 256;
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

/// How a private key ends: with its own END line (PEM, PGP), or with the last line of a PuTTY file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyKind {
    Pem,
    Putty,
}

/// The key that is open behind `text`: its kind, and where its first line starts and ends if that is in `text`.
/// `open` is the key that is open in front of it. Only its own END line ends a PEM key, so a PuTTY file inside a
/// damaged one ends nothing.
fn key_behind(text: &str, open: Option<KeyKind>) -> Option<(KeyKind, Option<std::ops::Range<usize>>)> {
    static MARKER: LazyLock<Option<Regex>> = LazyLock::new(|| {
        let pem = |kind| format!(r"----[- ]{kind} (?:[^-\n]+ )?PRIVATE KEY(?: BLOCK)?[- ]----");
        let (begin, end) = (pem("BEGIN"), pem("END"));
        Regex::new(&format!(r"(?i)({begin})|({end})|(PuTTY-User-Key-File-\d:)|(\bPrivate-MAC:)")).ok()
    });
    let mut open = open.map(|kind| (kind, None));
    let mut from = 0;
    while let Some(found) = MARKER.as_ref().and_then(|marker| marker.captures_at(text, from)) {
        let range = found.get_match().range();
        from = range.end;
        let in_pem = matches!(open, Some((KeyKind::Pem, _)));
        if found.get(1).is_some() {
            open = Some((KeyKind::Pem, Some(range)));
        } else if found.get(2).is_some() {
            open = None;
        } else if in_pem {
            // Whatever a PEM key holds, only its end line ends it.
        } else if found.get(4).is_some() {
            open = None;
        } else if !is_putty_sentence(&text[range.end..]) {
            from = text[range.end..].find('\n').map_or(text.len(), |end| range.end + end);
            open = Some((KeyKind::Putty, Some(range.start..from)));
        }
    }
    open
}

/// The kind of the last private key that starts in `text` and does not end in it, and the text around its first line.
fn open_private_key(text: &str) -> Option<(KeyKind, &str, &str)> {
    let (kind, begin) = key_behind(text, None)?;
    begin.map(|begin| (kind, &text[..begin.start], &text[begin.end..]))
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

/// A line of a private-key body, bare or as a quoted string continuation.
fn is_key_material(line: &str) -> bool {
    let line = line.trim();
    let body = line.trim_matches(|ch: char| ch.is_whitespace() || matches!(ch, '"' | '\'' | ',' | '|'));
    line.is_empty()
        || KEY_HEADERS.iter().any(|header| body.starts_with(header))
        || (body.len() >= 16 && body.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"+/=\\".contains(&byte)))
}

/// A line, or the lines of one unfinished record, with what the rules of this app hide in them.
#[derive(Default)]
struct Record {
    text: String,
    extra: Vec<Extra>,
    open: bool,
    /// How many brackets are open.
    depth: i64,
}

impl Record {
    fn push(&mut self, line: Self) {
        if self.open {
            self.text.push('\n');
        }
        let start = self.text.len();
        self.extra
            .extend(line.extra.into_iter().map(|(range, hidden)| (range.start + start..range.end + start, hidden)));
        self.text.push_str(&line.text);
        self.open = true;
    }

    fn fits(&self, line: &str, max: usize) -> bool {
        self.bytes() + line.len() < max
    }

    fn bytes(&self) -> usize {
        self.text.len() + usize::from(self.open)
    }
}

/// `StderrDiagnosticFramer`: turns raw stderr into redacted, bounded records.
pub struct StderrDiagnosticFramer {
    on_record: Box<dyn FnMut(String) + Send>,
    max_buffer_bytes: usize,
    decoder: Utf8Decoder,
    partial: String,
    block: Record,
    pem: Record,
    /// The private key that is open, in `pem` or in the text that is dropped.
    key: Option<KeyKind>,
    /// The open private key began in the middle of a line, so its next line decides if it is one.
    pem_unsure: bool,
    discarding_pem: bool,
    discarding_line: bool,
    rules: LineRules,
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
            block: Record::default(),
            pem: Record::default(),
            key: None,
            pem_unsure: false,
            discarding_pem: false,
            discarding_line: false,
            rules: LineRules::default(),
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

    /// Whether the open private key ends in this line and no other one begins behind it: a key file may have no
    /// line end.
    fn ends_private_key(&mut self, line: &str) -> bool {
        self.key = key_behind(line, self.key).map(|(kind, _)| kind);
        self.key.is_none()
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
        self.key = None;
        self.emit_block();
    }

    fn handle_line(&mut self, raw: &str) {
        let line = strip_ansi(raw);
        if self.discarding_pem {
            self.discarding_pem = !self.ends_private_key(&line);
        } else if self.pem.open {
            let ends = self.ends_private_key(&line);
            if std::mem::take(&mut self.pem_unsure) && !ends && !is_key_material(&line) {
                // Prose that only mentioned the marker.
                self.key = None;
                self.emit_pem();
                self.start_record(line);
            } else if self.pem.fits(&line, self.max_buffer_bytes) {
                self.pem.push(Record { text: line, ..Record::default() });
                if ends {
                    self.emit_pem();
                }
            } else {
                // Emit the redacted beginning and drop key material up to the END line.
                self.emit_pem();
                self.discarding_pem = !ends;
            }
        } else if self.block.open {
            if self.block.fits(&line, self.max_buffer_bytes) {
                self.block.depth += delimiter_delta(&line);
                let line = self.read(line, Place::WHOLE);
                self.block.push(line);
                if self.block.depth <= 0 {
                    self.emit_block();
                }
            } else {
                self.cut_block();
                if self.discarding_pem {
                    self.discarding_pem = !self.ends_private_key(&line);
                } else {
                    self.start_record(line);
                }
            }
        } else {
            self.start_record(line);
        }
    }

    /// What the rules of this app hide in the next line.
    fn read(&mut self, text: String, place: Place) -> Record {
        let extra = self.rules.read(&text, place);
        Record { text, extra, ..Record::default() }
    }

    fn start_record(&mut self, line: String) {
        let line = self.read(line, Place::WHOLE);
        if line.text.trim().is_empty() {
            return;
        }
        let fits = line.text.len() < self.max_buffer_bytes;
        let depth = opens_multiline_block(&line.text);
        if depth > 0 && fits {
            self.block.depth = depth;
            self.block.push(line);
        } else if let Some((kind, before, after)) = open_private_key(&line.text)
            && (before.trim().is_empty() || after.trim().is_empty())
        {
            self.key = Some(kind);
            if fits {
                self.pem_unsure = key_is_unsure(before, &line.text);
                self.pem.push(line);
            } else {
                self.emit(line, true);
                self.discarding_pem = true;
            }
        } else {
            self.emit(line, false);
        }
    }

    /// The dropped rest of a line can still start or end a private key.
    fn scan_discarded_line(&mut self) {
        let line = strip_ansi(&self.partial);
        self.discarding_pem = !self.ends_private_key(&line);
        self.keep_partial_tail();
    }

    /// Keep the end of the line: it may turn out to hold part of a key marker.
    fn keep_partial_tail(&mut self) {
        let keep = self.partial.ceil_char_boundary(self.partial.len().saturating_sub(MIN_BUFFER_BYTES));
        self.partial.drain(..keep);
    }

    fn enforce_buffer_bound(&mut self) {
        if self.block.bytes() + self.pem.bytes() + self.partial.len() <= self.max_buffer_bytes {
            return;
        }
        if self.pem.open || self.discarding_pem {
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
            self.discarding_pem = !self.ends_private_key(&line);
            // The rest of the line is dropped, also when it holds the value of the last name.
            let line = self.read(line, Place { complete: false, cut: true, ..Place::WHOLE });
            self.emit(line, true);
        }
    }

    fn emit_pem(&mut self) {
        let record = std::mem::take(&mut self.pem);
        self.emit(record, false);
    }

    fn emit_block(&mut self) {
        let record = std::mem::take(&mut self.block);
        self.emit(record, false);
    }

    /// End a block that outgrew the bound. A private key open in it goes on in the next lines.
    fn cut_block(&mut self) {
        let record = std::mem::take(&mut self.block);
        if let Some((kind, ..)) = open_private_key(&record.text) {
            (self.key, self.discarding_pem) = (Some(kind), true);
        }
        self.emit(record, true);
    }

    /// Redact the whole record before bounding it, so that no cut can leave half a secret. The rest of a `cut`
    /// record was dropped: it may end inside a credential.
    fn emit(&mut self, Record { text, mut extra, .. }: Record, cut: bool) {
        if !text.trim().is_empty() {
            extra.extend(key_blocks(&text));
            let shown = redact_diagnostic_record(&text, extra, cut);
            (self.on_record)(truncate_utf8(&shown, self.max_buffer_bytes).to_owned());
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
        // Key files without a line end: the next key begins on the last line of the one before.
        let (pem, ppk) = ("-----BEGIN PRIVATE KEY-----\n", "PuTTY-User-Key-File-3: ssh-rsa\nPrivate-Lines: 1\n");
        let (pem_end, ppk_end) = ("\n-----END PRIVATE KEY-----", "\nPrivate-MAC: 3f2a1b9c");
        for text in [
            format!("{ppk}abcd{ppk_end}{pem}{secret}{pem_end}\nhost: a"),
            format!("{ppk}abcd{ppk_end}{ppk}{secret}{ppk_end}\nhost: a"),
            format!("{pem}abcd{pem_end}{ppk}{secret}{ppk_end}\nhost: a"),
            format!("{pem}abcd\n{ppk}abcd{ppk_end}{pem}{secret}{pem_end}\nhost: a"),
        ] {
            for max in [DEFAULT_STDERR_MAX_BUFFER_BYTES, 256] {
                let shown = records(&text, max).join("\n");
                assert!(!shown.contains(secret) && shown.ends_with("host: a"), "{text}: {shown}");
            }
        }
        // A key without its end goes on behind a whole PuTTY key: only its own end line ends it.
        let damaged = format!("{pem}abcd\n{ppk}abcd{ppk_end}\nCookie: a\n{{\"role\": \"{secret}\"}}\n{secret}");
        for max in [DEFAULT_STDERR_MAX_BUFFER_BYTES, 256] {
            let shown = records(&damaged, max).join("\n");
            assert!(!shown.contains(secret), "{shown}");
            let shown = records(&format!("{damaged}{pem_end}\nhost: a"), max).join("\n");
            assert!(!shown.contains(secret) && shown.ends_with("host: a"), "{shown}");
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
            // Every line outside a block or key is a record of its own (`main/shared/stderr-diagnostics.ts:206`).
            ["Private key:", "[redacted]", "done"]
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
        // An object after a credential's name is a record of its own, as in main, and holds the value.
        let shown = records(&format!("password:\n{{\n  \"value\": \"{secret}\"\n}}\nhost: a"), 4096);
        assert_eq!(shown, ["password:", "{\n  \"value\": [redacted]\n}", "host: a"]);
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

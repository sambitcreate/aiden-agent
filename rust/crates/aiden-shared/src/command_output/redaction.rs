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
//! A line shows what main shows of it ([`crate::credential::floor`]), less what the rules of this app hide
//! ([`crate::credential::extra`]): names such as `PGPASSWORD=` and `botToken:`, the whole of an `env` line. A
//! name whose value is on a later line is remembered, so nothing has to wait for that line.

use std::sync::LazyLock;

use regex::Regex;

use super::trim_command_output_tail;
use crate::credential::extra::{Hidden, LineRules, Masks, Place, is_putty_sentence};
use crate::credential::floor;
use crate::credential::marks::Tracked;
use crate::redaction::{redact_cut_secret, registered_forms};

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
/// How often the start of a long line is redacted to find the place of a cut.
const MAX_START_READS: usize = 3;

struct Patterns {
    /// Where a private key starts: group 1 is a PuTTY key's header, everything else a PEM marker.
    key_begin: Regex,
    pem_end: Regex,
    /// The last line of a PuTTY key file, up to the end of its number.
    putty_end: Regex,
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
        putty_end: compile(r"(?i)^Private-(?:MAC|Hash):[ \t]*[0-9a-f]*[ \t]*"),
    });
    &PATTERNS
}

/// `redactCommandOutputLine`: mask the secrets of one line. Idempotent.
pub fn redact_command_output_line(line: &str) -> String {
    let place = Place { output: true, ..Place::WHOLE };
    redact_line_part(&mut LineRules::default(), line, place)
}

fn redact_line_part(rules: &mut LineRules, line: &str, place: Place) -> String {
    if line.is_empty() {
        return String::new();
    }
    let registered = registered_forms();
    let mut extra = rules.read(line, place);
    // Another rule would mask a part of a registered value, and the rest would no longer be found.
    if let Some(forms) = &registered {
        extra.extend(forms.ranges(line).map(|range| (range, Hidden::Key)));
    }
    let mut tracked = Tracked::new(line);
    floor::redact_command_line(&mut tracked, REDACTED, registered.as_deref());
    tracked.finish(extra, Masks { address: "***", ..Masks::all(REDACTED) }, false)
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
    /// The start of the open line was handed out already, or dropped inside a key.
    continued: bool,
    /// The open line was cut inside a masked value: nothing more of it is shown.
    hidden: bool,
    /// What the lines before say about the open line.
    rules: LineRules,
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
            let (text, block, rules) = self.read(&self.open_raw, complete);
            if complete {
                done.push_str(if self.hidden { "\n" } else { &text });
                *self = Self { block, rules, ..Self::default() };
                continue;
            }
            self.open_chars += piece.chars().count();
            // Text says that the key ended, also when another one began behind it.
            if self.hidden || (self.block != Block::None && text.is_empty() && block == self.block) {
                self.keep_marker(block);
            } else if self.open_chars > MAX_OPEN_LINE_CHARS {
                done.push_str(&self.cut(text, block));
            } else {
                self.open = text;
            }
        }
        done
    }

    /// Redact the open line, or the start of it. Returns the block it ends in and what the next line has to know.
    fn read(&self, line: &str, complete: bool) -> (String, Block, LineRules) {
        let mut rules = self.rules.clone();
        let (text, block) = redact_line(&mut rules, self.block, line, complete, self.continued);
        (text, block, rules)
    }

    /// Keep only what may be the start of the marker that begins or ends a key.
    fn keep_marker(&mut self, block: Block) {
        let kept = trim_command_output_tail(&self.open_raw, MAX_PEM_END_CARRY_BYTES).text;
        // Only a line that is really empty ends a PuTTY key.
        self.continued |= kept.len() < self.open_raw.len();
        self.open_raw = kept;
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
        let mut starts_read = 0;
        for at in cuts(&raw) {
            first.get_or_insert(at);
            // A carriage return starts a new line on the screen.
            let continued = !raw[..at].ends_with('\r');
            let mut rules = self.rules.clone();
            rules.read(&raw[..at], Place { continued: self.continued, ..OPEN });
            let rest = Self { continued, rules, ..Self::default() };
            let (end, end_block, _) = rest.read(&raw[at..], false);
            // The rest is short and shows most places that are wrong. The start is long.
            if end_block != Block::None || !text.ends_with(&end) {
                continue;
            }
            if starts_read == MAX_START_READS {
                break;
            }
            starts_read += 1;
            let (start, start_block, _) = self.read(&raw[..at], false);
            if start_block == Block::None
                && start.len() + end.len() == text.len()
                && text.starts_with(&start)
                && redact_cut_secret(&raw[..at], REDACTED) == raw[..at]
            {
                self.block = Block::None;
                self.open_raw.push_str(&raw[at..]);
                self.open_chars = self.open_raw.chars().count();
                self.open = end;
                self.continued = continued;
                self.rules = rest.rules;
                return start;
            }
        }
        let (mut start, _, rules) = self.read(&raw[..first.unwrap_or(0)], false);
        self.rules = rules;
        let shown = start.trim_end().len();
        if start[..shown].ends_with(REDACTED) {
            start.truncate(shown);
        } else {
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

/// The place of a line that is still arriving.
const OPEN: Place = Place { complete: false, continued: false, cut: true, output: true };

/// Redact one line, which starts inside `block`. Returns the block the line ends in.
fn redact_line(rules: &mut LineRules, block: Block, line: &str, complete: bool, continued: bool) -> (String, Block) {
    let patterns = patterns();
    let place = Place { complete, continued, cut: !complete, output: true };
    match block {
        Block::None => redact_outside_block(rules, line, place),
        Block::PrivateKey => match patterns.pem_end.find(line).map(|found| &line[found.end()..]) {
            None => (String::new(), Block::PrivateKey),
            Some("" | "\n" | "\r\n") => (String::new(), Block::None),
            Some(after) => redact_outside_block(rules, after, Place { continued: true, ..place }),
        },
        // An empty line ends a PuTTY key, and so does the last line of its file.
        Block::Putty if complete && !continued && matches!(line, "\n" | "\r\n") => (line.to_owned(), Block::None),
        Block::Putty => {
            let end = patterns.putty_end.find(line).filter(|_| complete && !continued);
            match end.map(|found| &line[found.end()..]) {
                Some("" | "\n" | "\r\n") => (String::new(), Block::None),
                // The file has no line end, and the next one begins here: `cat a.ppk b.pem`.
                Some(next) => match key_start(next) {
                    Some(key) => redact_outside_block(rules, &next[key.start..], Place { continued: true, ..place }),
                    None => (String::new(), Block::Putty),
                },
                None => (String::new(), Block::Putty),
            }
        }
    }
}

/// Where the first private key in `text` starts, its first line ends, and what it is.
struct KeyStart {
    start: usize,
    end: usize,
    block: Block,
}

fn key_start(text: &str) -> Option<KeyStart> {
    // `PuTTY-User-Key-File-3: is not supported` is a message about the format.
    let is_key =
        |found: &regex::Captures<'_>| found.get(1).is_none_or(|header| !is_putty_sentence(&text[header.end()..]));
    let begin = patterns().key_begin.captures_iter(text).find(is_key)?;
    let block = if begin.get(1).is_some() { Block::Putty } else { Block::PrivateKey };
    begin.get(0).map(|found| KeyStart { start: found.start(), end: found.end(), block })
}

fn redact_outside_block(rules: &mut LineRules, line: &str, mut place: Place) -> (String, Block) {
    let patterns = patterns();
    let mut out = String::new();
    let mut rest = line;
    loop {
        let Some(KeyStart { start: at, end: found_end, block }) = key_start(rest) else {
            out.push_str(&redact_line_part(rules, rest, place));
            return (out, Block::None);
        };
        // The key is the value of the name in front of it.
        out.push_str(&redact_line_part(rules, &rest[..at], Place { complete: false, cut: false, ..place }));
        out.push_str(REDACTED_PRIVATE_KEY);
        if block == Block::PrivateKey
            && let Some(end) = patterns.pem_end.find(&rest[found_end..])
        {
            rest = &rest[found_end + end.end()..];
            place.continued = true;
            continue;
        }
        if place.complete {
            out.push('\n');
        }
        return (out, block);
    }
}

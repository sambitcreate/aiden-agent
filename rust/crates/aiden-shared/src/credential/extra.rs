//! What this app hides beyond main's rules ([`crate::credential::floor`]). Main leaks these forms
//! (`.orch/ELECTRON-DEFECTS.md`).
//!
//! Every rule reads the original text, line by line, and says which parts of it to hide. No rule can show
//! something, and none has to know what another one or main hides. So each one is strict: it hides a value that
//! looks like a key (`q7Zp0xW3`), one that stands in quotes behind a name and holds a digit, what follows a
//! flag, a header or an environment name, and else nothing. A form that is not here is not hidden: that is
//! better than a rule that has to guess.
//!
//! The rules of a text share one reading budget ([`Reader`]), so that no hostile text makes them read the same
//! bytes for every name again.

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use crate::credential::blocks::is_file_path;
use crate::credential::carried::CarriedCredential;
use crate::credential::pairs::{Command, pairs};
use crate::credential::value::{
    MAX_ESCAPES, Reader, behind_yaml_marks, escape_rest, head, is_already_masked, is_dotted_name, is_identifier,
    is_long_number, is_mixed, is_opaque, is_quantity, mask_end, mixes_digits, placeholder_end, scheme_end, skip_blanks,
    skip_marks,
};
use crate::credential_names::{Owner, flag_values, is_constant, is_plain_word, owner};
use crate::redaction;

/// What a hidden part was: it chooses the mask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hidden {
    Value,
    Address,
    Token,
    Key,
}

pub(crate) type Extra = (Range<usize>, Hidden);

/// The words that stand for a hidden part.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Masks<'a> {
    pub value: &'a str,
    pub address: &'a str,
    pub token: &'a str,
    pub key: &'a str,
}

impl<'a> Masks<'a> {
    pub fn all(mask: &'a str) -> Self {
        Self { value: mask, address: mask, token: mask, key: mask }
    }

    pub fn of(self, hidden: Hidden) -> &'a str {
        match hidden {
            Hidden::Value => self.value,
            Hidden::Address => self.address,
            Hidden::Token => self.token,
            Hidden::Key => self.key,
        }
    }
}

/// How a line stands in its text.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Place {
    /// Its end has arrived. An unfinished line leaves no name to the next one.
    pub complete: bool,
    /// Its start was read before.
    pub continued: bool,
    /// The text was cut here, or the rest has not arrived yet: a value without an end is one.
    pub cut: bool,
    /// The output of a command, where `NAME=value` at the start of a line is a line of `env`.
    pub output: bool,
}

impl Place {
    pub const WHOLE: Self = Self { complete: true, continued: false, cut: false, output: false };
}

/// Reads a text line by line, and remembers the names whose values are on later lines.
#[derive(Debug, Clone, Default)]
pub(crate) struct LineRules {
    carried: CarriedCredential,
    /// The command that goes on in the next line.
    command: Option<Command>,
}

impl LineRules {
    /// What to hide in the next line.
    pub fn read(&mut self, line: &str, place: Place) -> Vec<Extra> {
        let line = line.trim_end_matches(['\r', '\n']);
        let mut rules = Rules::new(line, place);
        rules.assignments();
        let (mut values, command) = pairs(&mut rules.reader, self.command.filter(|_| !place.continued));
        self.command = command.filter(|_| place.complete);
        values.append(&mut rules.values);
        values.extend(flag_values(line));
        self.carried.read(&mut rules.reader, place, rules.open.take(), &mut values);
        let mut extra: Vec<Extra> = values.into_iter().map(|value| (value, Hidden::Value)).collect();
        redaction::extra_tokens(line, place.cut, &mut extra);
        redaction::extra_addresses(line, place.cut && !place.output, place.cut && place.output, &mut extra);
        extra
    }
}

/// What to hide in a whole text.
pub(crate) fn read_text(text: &str, cut: bool) -> Vec<Extra> {
    let mut rules = LineRules::default();
    let mut extra = key_blocks(text);
    let mut block = BlockEnd::default();
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let end = start + line.len();
        extra.extend(block.read(&rules.carried, line, start));
        let place = Place { cut: cut && end == text.len(), ..Place::WHOLE };
        extra.extend(rules.read(line, place).into_iter().map(|(range, hidden)| (moved(range, start), hidden)));
        start = end;
    }
    extra
}

/// Only what goes over several lines: the text below `password: |`, and private keys.
pub(crate) fn read_blocks(text: &str) -> Vec<Extra> {
    let mut extra = key_blocks(text);
    let mut carried = CarriedCredential::default();
    let mut block = BlockEnd::default();
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        extra.extend(block.read(&carried, line, start));
        carried.read_block(line.trim_end_matches(['\r', '\n']));
        start += line.len();
    }
    extra
}

/// Where the last line with text ends. A block of several lines is one part of the text.
#[derive(Default)]
struct BlockEnd(usize);

impl BlockEnd {
    fn read(&mut self, carried: &CarriedCredential, line: &str, start: usize) -> Option<Extra> {
        let line = line.trim_end();
        let mark = carried.continues_block(line);
        let from = self.0;
        if !line.is_empty() {
            self.0 = start + line.len();
        }
        mark.map(|mark| (from - mark..self.0, Hidden::Value))
    }
}

fn moved(range: Range<usize>, by: usize) -> Range<usize> {
    range.start + by..range.end + by
}

/// The private keys whose format main does not know: PGP, ssh.com and PuTTY.
pub(crate) fn key_blocks(text: &str) -> Vec<Extra> {
    static KEY: LazyLock<Option<[Regex; 3]>> = LazyLock::new(|| {
        let name = r"(?:[A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?)";
        // ssh.com writes four dashes and a blank.
        let pem = format!(r"(?is)----[- ]BEGIN {name}[- ]----.*?(?:----[- ]END {name}[- ]----|\z)");
        let putty = r"(?i)PuTTY-User-Key-File-[123]:";
        Some([Regex::new(&pem).ok()?, Regex::new(putty).ok()?, Regex::new(r"(?i)Private-MAC:").ok()?])
    });
    let Some([pem, putty, putty_end]) = KEY.as_ref().filter(|_| text.contains("----") || text.contains("-Key-File-"))
    else {
        return Vec::new();
    };
    let mut keys: Vec<Range<usize>> = pem.find_iter(text).map(|key| key.range()).collect();
    let headers = putty.find_iter(text).map(|header| header.range());
    let headers = headers.filter(|header| !is_putty_sentence(&text[header.end..]));
    keys.extend(putty_keys(text, headers, |from| putty_end.find_at(text, from).map(|found| found.start())).0);
    keys.into_iter().map(|key| (key, Hidden::Key)).collect()
}

/// The keys that start at `headers` and go to the end of the line of the next `end_mark`, and how many bytes were
/// read for that. A hostile line has many headers and ends, so no part of the text is read once for each of them.
fn putty_keys(
    text: &str,
    headers: impl Iterator<Item = Range<usize>>,
    end_mark: impl Fn(usize) -> Option<usize>,
) -> (Vec<Range<usize>>, usize) {
    let mut keys: Vec<Range<usize>> = Vec::new();
    let (mut mark, mut line_end, mut bytes) = (0, 0, 0);
    for header in headers {
        // The next file may begin on the last line, when this one has no line end.
        if header.start < mark {
            continue;
        }
        mark = end_mark(header.end).unwrap_or(text.len());
        bytes += mark - header.end;
        if mark >= line_end {
            line_end = text[mark..].find(['\r', '\n']).map_or(text.len(), |end| mark + end);
            bytes += line_end - mark;
        }
        match keys.last_mut().filter(|last| header.start < last.end) {
            Some(last) => last.end = line_end,
            None => keys.push(header.start..line_end),
        }
    }
    (keys, bytes)
}

/// Whether what follows `PuTTY-User-Key-File-3:` is a message about the format (`is not supported`): a key
/// has one word there, its algorithm (`ssh-ed25519`).
pub(crate) fn is_putty_sentence(after: &str) -> bool {
    // The longest name of an algorithm has 19 characters. A hostile line has this header many times.
    let line = after[..after.floor_char_boundary(64)].split(['\r', '\n', '\\']).next().unwrap_or_default();
    let mut words = line.split_whitespace();
    words.next().is_some_and(|first| first.bytes().all(|byte| byte.is_ascii_lowercase())) && words.next().is_some()
}

/// A name with a separator behind it.
struct Named {
    name: Range<usize>,
    owner: Owner,
    /// The name has quotes of its own (`"token": …`).
    quoted: bool,
    /// `:`, `=`, `=>` and the like, without blanks.
    separator: Range<usize>,
    /// Where the text behind the separator starts.
    value: usize,
}

struct Rules<'t> {
    line: &'t str,
    place: Place,
    reader: Reader<'t>,
    /// Where the first text of the line starts, behind blanks, a dash, the sign of a diff, and quotes.
    lead: usize,
    values: Vec<Range<usize>>,
    /// The quote of the last credential on the line, when it does not close.
    open: Option<String>,
    /// No name on this line was asked yet whether it is the first thing on it.
    first: bool,
}

/// The quotes and backslashes that end right before `end`: the quote, and how many backslashes it has.
fn quote_before(line: &str, end: usize) -> Option<(u8, usize)> {
    let (quote, rest) = line.as_bytes()[..end].split_last()?;
    let escapes = rest.iter().rev().take(MAX_ESCAPES + 1).take_while(|byte| **byte == b'\\').count();
    matches!(quote, b'"' | b'\'').then_some((*quote, escapes))
}

/// Where the text of a string ends that `quote` opened, and where its closing quote does. A string that is
/// quoted inside another one starts and ends with `\"`.
fn quote_closes(line: &str, from: usize, (quote, depth): (u8, usize)) -> Option<Range<usize>> {
    let mut escapes = 0;
    for (at, &byte) in line.as_bytes().iter().enumerate().skip(from) {
        match byte {
            b'\\' => escapes += 1,
            // More backslashes belong to a quote inside the string, fewer to a string around it.
            byte if byte == quote && escapes < depth => return Some(at - escapes..at - escapes),
            byte if byte == quote && escapes % (2 * (depth + 1)) == depth => return Some(at - depth..at + 1),
            _ => escapes = 0,
        }
    }
    None
}

impl<'t> Rules<'t> {
    fn new(line: &'t str, place: Place) -> Self {
        let marks = [' ', '\t', '-', '+', '>', '<', '~', '#', '"', '\'', '`', '*'];
        let lead = line.len() - line.trim_start_matches(marks).len();
        let lead = if place.continued { 0 } else { lead };
        let reader = Reader::new(line, place.cut);
        Self { line, place, reader, lead, values: Vec::new(), open: None, first: !place.continued }
    }

    /// `name = value` in all its spellings.
    fn assignments(&mut self) {
        let mut from = 0;
        while let Some(named) = self.next_name(from) {
            from = named.value;
            self.open = None;
            let Some((mut value, hides)) = self.value(&named) else { continue };
            // `` `DB_PASSWORD=x` `` in a document.
            if self.line[..named.name.start].ends_with('`')
                && let Some(close) = self.line[value.clone()].find('`').filter(|close| *close > 0)
            {
                value.end = value.start + close;
            }
            from = from.max(value.end);
            let mut end = value.end;
            if hides {
                self.values.push(value);
            }
            // `password = "old" -> "new"`
            while let Some(next) = self.changed_value(end) {
                end = next.end;
                from = end;
                self.values.push(next);
            }
        }
    }

    /// The next name at or behind `from` that owns a credential.
    fn next_name(&self, from: usize) -> Option<Named> {
        /// The longest name that is read, and the longest word of a label (`Secret Access Key`).
        const MAX_NAME: usize = 128;
        const MAX_LABEL: usize = 16;
        let (line, bytes) = (self.line, self.line.as_bytes());
        let mut search = from;
        loop {
            let at = search + line[search..].find([':', '=', '：', '＝'])?;
            let mark = &line[at..];
            let length = [":=", "=>", "===", "==", "::", "=", ":"].iter().find(|known| mark.starts_with(**known));
            let end = at + length.map_or('：'.len_utf8(), |mark| mark.len());
            search = end;
            // `password: `, `"password" => `, `config["password"] = `, `**password**: `
            let blanks = bytes[from..at].iter().rev().take(MAX_LABEL).take_while(|byte| b" \t".contains(byte)).count();
            let label = line[from..at - blanks].trim_end_matches(['*', '~']);
            let label = label.strip_suffix("__").unwrap_or(label);
            let label = label.strip_suffix(']').filter(|label| label.ends_with(['"', '\''])).unwrap_or(label);
            let bare = label.trim_end_matches(['"', '\'', '`']);
            let bare = if bare.len() < label.len() { bare.trim_end_matches('\\') } else { bare };
            let quoted = bare.len() < label.len();
            let name_end = from + bare.len();
            let in_name = |byte: &u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-');
            let run = bytes[from..name_end].iter().rev().take(MAX_NAME).take_while(|byte| in_name(byte)).count();
            let mut start = name_end - run;
            start = (start + escape_rest(bytes, start)).min(name_end);
            if start == name_end {
                continue;
            }
            // `db.DB_PASSWORD=x`, `.env-3-DB_PASSWORD=x`
            let word = |byte: &u8| byte.is_ascii_uppercase() || byte.is_ascii_digit() || *byte == b'_';
            let word = bytes[start..name_end].iter().rev().take_while(|byte| word(byte)).count();
            let word = &line[name_end - word..name_end];
            if word.contains('_') && !word.starts_with(|ch: char| ch.is_ascii_digit()) && owner(word).is_some() {
                start = name_end - word.len();
            }
            let mut owns = owner(&line[start..name_end]);
            // `user=bob pass=q7Zp0xW3`, but `pass=12 fail=0`.
            if owns.is_none() && &line[start..name_end] == "pass" {
                owns = Some(Owner::Doubtful);
            }
            // `Secret Access Key: …`: up to two words in front of it.
            let mut first = start;
            for _ in 0..2 {
                if owns.is_some() || first < from + 2 || bytes[first - 1] != b' ' {
                    break;
                }
                let words = bytes[from..first - 1].iter().rev();
                let letters = words.take(MAX_LABEL + 1).take_while(|byte| byte.is_ascii_alphabetic()).count();
                if letters == 0 || letters > MAX_LABEL {
                    break;
                }
                first -= letters + 1;
                owns = owner(&line[first..name_end]);
            }
            let named = Named { name: first..name_end, owner: Owner::Certain, quoted, separator: at..end, value: 0 };
            // `aiden-secret:v1:…` stands in a file for a value that is in the Keychain.
            let marker = line[named.name.clone()].ends_with("aiden-secret") && line[at..].starts_with(":v1:");
            if let Some(owner) = owns.filter(|_| !marker) {
                return Some(Named { owner, value: skip_blanks(line, end), ..named });
            }
        }
    }

    /// The value of a name, and whether it is hidden. `None` when the name has none.
    fn value(&mut self, named: &Named) -> Option<(Range<usize>, bool)> {
        let line = self.line;
        if &line[named.separator.clone()] == "::" {
            // `TestPassword::test_2fa`, `Secrets::Aes256Gcm`: a path of source code, unless a key follows a name
            // that has its line for itself.
            let word = head(&line[named.value..self.reader.word_end(named.value)]);
            if named.name.start > self.lead || !is_opaque(word) {
                return None;
            }
        }
        if let Some(header) = self.header(named) {
            return Some((header, true));
        }
        let start = behind_yaml_marks(line, skip_marks(line, named.value));
        let start = start + scheme_end(&line[start..]).unwrap_or(0);
        if start >= line.len() {
            return None;
        }
        let first = std::mem::take(&mut self.first);
        if let Some(length) = mask_end(&line[start..])
            && (is_already_masked(head(&line[start..self.reader.word_end(start)])) || line[start..].starts_with('['))
        {
            return Some((start..start + length, false));
        }
        // `token: ${{ secrets.A }}x`
        let start = match placeholder_end(&line[start..]) {
            Some(length) if line[start + length..].starts_with(char::is_alphanumeric) => start + length,
            Some(length) => return Some((start..start + length, false)),
            None => start,
        };
        let separator = &line[named.separator.clone()];
        let name = &line[named.name.clone()];
        let word = head(&line[start..self.reader.word_end(start)]);
        // `KMS_KEY=arn:aws:…` names a key.
        if is_file_path(word) || word.starts_with("arn:") {
            return None;
        }
        let environment = !name.bytes().any(|byte| byte.is_ascii_lowercase());
        let certain = named.owner == Owner::Certain;
        let tight = separator == "=" && named.separator.end == named.value;
        let in_address = line[..named.name.start].ends_with(['?', '&']);
        // A line of `env` or of a dotenv file: the rest of it is the value, whatever it holds.
        let reads_env = tight && environment && certain && !named.quoted && !in_address;
        let leads = reads_env && first && quote_before(line, named.name.start).is_none() && self.leads(named);
        if self.place.output && leads {
            return Some((start..line.len(), !is_variable(line[start..].trim_end())));
        }
        // `'Authorization: Basic ' + key`: the string ends before the value.
        let around = quote_before(line, named.name.start).filter(|_| !named.quoted);
        if around.is_some_and(|(quote, _)| line.as_bytes()[start] == quote) {
            return None;
        }
        if let Some(value) = self.quoted(named, start) {
            return Some(value);
        }
        if let Some(around) = self.around(named, start, tight) {
            return Some((around, true));
        }
        if line[start..].starts_with(['{', '['])
            && certain
            && let Some(end) = self.reader.bracket_end(start)
            && holds_key(&line[start..end])
        {
            return Some((start..end, true));
        }
        // Somewhere else on a line it may be a part of a sentence.
        if reads_env {
            let end = self.reader.word_end(start);
            let word = &line[start..end];
            if (leads || is_mixed(head(word)))
                && !is_file_path(head(word))
                && !word.starts_with(['$', '%', '(', '<', '"', '\'', '`'])
                && !is_constant(word)
            {
                return Some((start..end, true));
            }
        }
        let word = start..self.reader.word_end(start);
        // A live line may end in the first characters of a key.
        if !self.place.complete && self.place.output && certain && word.end == line.len() {
            return Some((start..line.len(), true));
        }
        if self.is_bare_key(named, word) {
            return Some((start..self.reader.bare_end(start), true));
        }
        if let Some(end) = self.phrase_end(named, start) {
            return Some((start..end, true));
        }
        self.literal(start).map(|literal| (literal, true))
    }

    /// Whether the name is the first thing on its line: behind blanks, a diff's sign, `grep`'s `file:12:`, or
    /// the shell's and a Dockerfile's words in front of an assignment.
    fn leads(&self, named: &Named) -> bool {
        static LEAD: LazyLock<Option<Regex>> = LazyLock::new(|| {
            Regex::new(concat!(
                r"^[ \t]*(?:[+<>-]+[ \t]*)?",
                // The first part of a file name or of a dotted name too.
                r#"(?:[^\s"'=]+:[0-9]+:[ \t]*|[^\s"'=]*[:./]|[^\s"'=]*-[0-9]+-)?"#,
                r"(?:(?:export|set|setenv|declare|typeset|readonly|local|ENV|ARG)[ \t]+(?:-[A-Za-z]+[ \t]+)*)?$",
            ))
            .ok()
        });
        LEAD.as_ref().is_some_and(|lead| lead.is_match(&self.line[..named.name.start]))
    }

    /// A value in quotes. What it holds must be more than words.
    fn quoted(&mut self, named: &Named, start: usize) -> Option<(Range<usize>, bool)> {
        let quote = crate::credential::value::string_quote(self.line, start)
            .or_else(|| self.line[start..].starts_with('\\').then_some(start))?;
        let hides = |text: &str| {
            let word = text.trim_matches(['"', '\'', '`', '\\', '$', ' ']);
            let short = || is_mixed(word) && word.split_whitespace().count() <= 4;
            let key = mixes_digits(word) || is_long_number(word) || (named.owner == Owner::Certain && short());
            // `HEX_PAT = "[0-9A-F]+"`
            let pattern = named.owner == Owner::Doubtful && word.contains(['[', '{']);
            let known = pattern || is_quantity(word) || placeholder_end(word).is_some() || is_already_masked(text);
            key && !known
                && (named.owner == Owner::Certain || word.split_whitespace().any(is_opaque) || is_long_number(word))
        };
        if let Some(end) = self.reader.string_end(start) {
            let open = self.place.cut && end == self.line.len() && !self.line[quote + 1..].contains(['"', '\'', '`']);
            let live = open && !self.place.complete && named.owner == Owner::Certain;
            // Main hides every string behind a name in JSON, and misses JSON inside a JSON string.
            let escaped = named.quoted && self.line[start..].starts_with('\\') && named.owner == Owner::Certain;
            let text = &self.line[start..end];
            let text = text.trim_matches(['"', '\'', '\\', ' ']);
            let escaped = escaped && !is_constant(text) && placeholder_end(text).is_none() && !is_already_masked(text);
            return Some((start..end, live || escaped || hides(&self.line[start..end])));
        }
        // It goes on in the next line, or never closes.
        let rest = &self.line[start..];
        let mark = &self.line[quote..=quote];
        if !matches!(mark, "\"" | "'") {
            return None;
        }
        let mark = if self.line[quote..].starts_with(&mark.repeat(3)) { mark.repeat(3) } else { mark.to_owned() };
        self.open = Some(mark);
        hides(rest).then(|| (start..self.line.trim_end().len(), true))
    }

    /// Name and value in one string (`-H "X-Key: a b"`, `["DB_PASSWORD=a b"]`): the value ends with it.
    fn around(&mut self, named: &Named, start: usize, tight: bool) -> Option<Range<usize>> {
        if named.quoted || !tight {
            return None;
        }
        let name = self.line[..named.name.start].trim_end_matches('-').len();
        let quote = quote_before(self.line, name)?;
        let end = match quote_closes(self.line, start, quote) {
            Some(text) => text.start,
            None if self.place.cut => self.line.len(),
            None => return None,
        };
        let value = &self.line[start..end];
        (is_mixed(value) && !is_already_masked(value)).then_some(start..end)
    }

    /// Whether this word behind the name looks like a key.
    fn is_bare_key(&self, named: &Named, word: Range<usize>) -> bool {
        let line = self.line;
        let shown =
            head(&line[word.clone()]).trim_start_matches(['<', '>', '!', '&', '*', '"', '\'', '`', '$', '{', '[', '(']);
        let part = shown.split([',', ';', '<', '>', '"', '\'', '`']).next().unwrap_or_default();
        if is_long_number(part) {
            return true;
        }
        if part.len() < 4 || is_quantity(part.trim_end_matches([')', '}', ']'])) {
            return false;
        }
        if is_dotted_name(part) {
            return false;
        }
        if named.owner == Owner::Doubtful {
            // `S3_KEY=s3://bucket/a1b2c3`
            return is_opaque(part) && !part.contains("://");
        }
        let map = line[named.separator.clone()].ends_with("=>");
        let leads = named.name.start <= self.lead;
        // The first thing on a line, and the last: a setting in a file, not source code.
        let sets = leads && word.end == line.trim_end().len() && shown.len() == part.len();
        if map && !named.quoted {
            let plain = part.bytes().all(|byte| byte.is_ascii_alphanumeric());
            return is_key_word(part) || (sets && plain);
        }
        let environment = !line[named.name.clone()].bytes().any(|byte| byte.is_ascii_lowercase());
        is_key_word(part) || (is_mixed(part) && (sets || (environment && leads)) && !part.contains(['(', '[', '.']))
    }

    /// The end of a passphrase: several words on a line of its own, one of which no sentence has.
    fn phrase_end(&self, named: &Named, start: usize) -> Option<usize> {
        const MAX_PHRASE: usize = 200;
        let name = self.line[named.name.clone()].to_ascii_lowercase();
        let holds_words = ["password", "passphrase", "passwd"].iter().any(|kind| name.ends_with(kind));
        let rest = &self.line[start..];
        if !holds_words || named.owner == Owner::Doubtful || named.name.start > self.lead || rest.len() > MAX_PHRASE {
            return None;
        }
        let rest = rest.find(" #").map_or(rest, |comment| &rest[..comment]).trim_end();
        let words = !rest.contains([':', '=', '"', '\'', '`', '(', '{', '}', '[', ',', ';']);
        (words && is_mixed(rest) && !is_quantity(rest)).then_some(start + rest.len())
    }

    /// The first string behind the name that is a key and nothing else, in source code: `&str = "x"`,
    /// `Secret::from("x")`.
    fn literal(&self, start: usize) -> Option<Range<usize>> {
        const MAX_CODE: usize = 80;
        let line = self.line;
        // `[u8; 14] = *b"x"`
        let kind = line[start..].strip_prefix('[').and_then(|kind| kind.bytes().take(MAX_CODE).position(|b| b == b']'));
        let start = start + kind.map_or(0, |end| end + 2);
        let code = &line[start..line.floor_char_boundary(start + MAX_CODE)];
        let quote = start + code.find(['"', '`']).or_else(|| code.find('\''))?;
        let text = &line[quote + 1..line.floor_char_boundary(quote + 1 + MAX_CODE)];
        let end = text.find(char::from(line.as_bytes()[quote]))?;
        let plain = text[..end].bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_-+/=".contains(&byte));
        let joined = line[start..quote].contains([',', ';']);
        (plain && !joined && is_opaque(&text[..end])).then_some(quote..quote + end + 2)
    }

    /// The new value behind the arrow of a change: `"old" -> "new"`.
    fn changed_value(&mut self, end: usize) -> Option<Range<usize>> {
        let arrow = skip_blanks(self.line, end);
        let is_arrow = self.line[arrow..].starts_with("->") || self.line[arrow..].starts_with("=>");
        if arrow == end || !is_arrow {
            return None;
        }
        let start = skip_blanks(self.line, arrow + 2);
        let end = self.reader.string_end(start).unwrap_or_else(|| self.reader.bare_end(start));
        let value = &self.line[start..end];
        (is_mixed(value) && !is_already_masked(value)).then_some(start..end)
    }

    /// A cookie or `Authorization` header whose value is more than one word: every cookie pair, or what
    /// follows a scheme other than Basic and Bearer.
    fn header(&mut self, named: &Named) -> Option<Range<usize>> {
        const SCHEMES: [&str; 12] = [
            "apikey",
            "api-key",
            "aws4-hmac-sha256",
            "digest",
            "dpop",
            "hawk",
            "hmac",
            "key",
            "negotiate",
            "ntlm",
            "oauth",
            "token",
        ];
        let line = self.line;
        let name = line[named.name.clone()].to_ascii_lowercase();
        let cookie = name.ends_with("cookie");
        let start = named.value;
        if named.quoted || start >= line.len() || !(cookie || name.ends_with("authorization")) {
            return None;
        }
        let word = start..self.reader.word_end(start);
        let first = &line[word.clone()];
        let masked = is_already_masked(first.trim_end_matches(';'));
        if first.starts_with(['"', '\'', '\\', '{']) || (masked && !(cookie && first.ends_with(';'))) {
            return None;
        }
        // `'Cookie: a=1'`, or a header behind an escaped line break.
        let limit = match quote_before(line, named.name.start) {
            Some(quote) => quote_closes(line, start, quote).map_or(line.len(), |end| end.start),
            None if line[..named.name.start].ends_with('`') => {
                line[start..].find('`').map_or(line.len(), |close| start + close)
            }
            None => self.reader.escaped_line_end(named.name.start, start),
        };
        let first = head(first.get(..limit.saturating_sub(start)).unwrap_or(first));
        let next = skip_blanks(line, word.end.min(limit));
        let second = if next < limit { head(&line[next..self.reader.word_end(next).min(limit)]) } else { "" };
        let is_header = line[named.separator.clone()].starts_with(':');
        let looks = |word: &str| is_opaque(word.trim_matches(['"', '\'', ',', ';'])) || mixes_digits(word);
        if cookie {
            // `Cookie: accept only the necessary ones` is a sentence.
            let holds = first.contains('=') || looks(first) || (first.ends_with(';') && second.contains('='));
            if !holds {
                return None;
            }
        } else {
            let scheme = scheme_end(&line[start..]).is_some();
            let known = SCHEMES.contains(&first.to_ascii_lowercase().as_str());
            let pair = second.split_once('=').is_some_and(|(name, _)| {
                !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
            });
            if scheme || !(known && !second.is_empty() || pair || looks(first) || looks(second)) {
                return None;
            }
        }
        if !is_header {
            // `cookie=a=1; b=2 status=401` and `authorization=Token abc status=401`.
            let mut end = word.end.min(limit);
            while cookie && line[..end].ends_with(';') {
                let next = skip_blanks(line, end);
                let pair = self.reader.word_end(next).min(limit);
                if !line[next..pair].contains('=') {
                    break;
                }
                end = pair;
            }
            if !cookie && !looks(first) && next < limit {
                end = next + second.len();
            }
            return Some(start..end);
        }
        let end = start + without_sentence(line[start..limit].trim_end());
        Some(start..end.max(start + first.len()))
    }
}

/// The length of a header's value without the sentence behind it: `a=1 is the default and stays`.
fn without_sentence(value: &str) -> usize {
    const BLANKS: [char; 2] = [' ', '\t'];
    let (mut words, mut kept) = (0usize, value.len());
    loop {
        let head = value[..kept].trim_end_matches(BLANKS);
        let start = head.rfind(BLANKS).map_or(0, |at| at + 1);
        if !is_plain_word(&head[start..]) {
            break;
        }
        words += 1;
        kept = start;
    }
    if words < 4 { value.len() } else { value[..kept].trim_end_matches(BLANKS).len() }
}

/// A word that looks like a key: a letter follows a digit in it. In `config.s3client.key` and `load(user1)`
/// it is a name of source code.
pub(crate) fn is_key_word(word: &str) -> bool {
    if word.len() < 4 || is_quantity(word) || !mixes_digits(word) || is_dotted_name(word) {
        return false;
    }
    if is_identifier(word.trim_end_matches([',', ';', ')', ':'])) {
        return false;
    }
    let head = word.bytes().take_while(|byte| byte.is_ascii_alphanumeric() || b"_$!".contains(byte)).count();
    let tail = &word[head..];
    // `key: base64Url:`, but `error: botToken=q7Zp0xW3vN8mT2: refused`.
    let code = word.contains('(') || (tail == ":" && head < 12);
    match tail.bytes().next() {
        Some(b'(' | b'[') => mixes_digits(tail),
        Some(b'.' | b':') => !code && word.split(['.', ':']).any(is_opaque),
        _ => true,
    }
}

/// `$DB_PASSWORD`, `${DB_PASSWORD}`: a variable of the shell.
fn is_variable(value: &str) -> bool {
    let name = value.trim_matches(['"', '{', '}']).strip_prefix('$').unwrap_or_default().trim_start_matches('{');
    !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_uppercase() || byte == b'_')
}

/// Whether an object or a list holds a key: a word that looks like one, in quotes or not.
fn holds_key(text: &str) -> bool {
    text.split(|ch: char| !(ch.is_ascii_alphanumeric() || "_-+/=.".contains(ch))).any(is_key_word)
}

#[cfg(test)]
mod tests {
    use super::*;

    // rust-only: the end of the line was looked for once for every header on it, 18 s for 1 MB. Counts what is read
    // instead of the time.
    #[test]
    fn many_keys_on_one_line_are_read_once() {
        for unit in ["PuTTY-User-Key-File-2: ssh-rsa Private-MAC: ab ", "PuTTY-User-Key-File-2: ssh-rsa\n"] {
            let text = unit.repeat(4_000);
            let mark = |from: usize| text[from..].find("Private-MAC:").map(|at| from + at);
            let headers = text.match_indices("PuTTY-User-Key-File-2:").map(|(at, head)| at..at + head.len());
            let (keys, bytes) = putty_keys(&text, headers, mark);
            assert_eq!(keys, vec![0..text.len()], "{unit}");
            assert!(bytes <= 2 * text.len(), "{unit}: {bytes} of {}", text.len());
        }
    }
}

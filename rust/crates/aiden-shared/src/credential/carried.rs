//! A credential whose name is on a line before it: `password:`, `token: |`, `name: DB_PASSWORD` with its
//! `value:` below, `--password \`, a string that goes on.
//!
//! A line of output is shown before the next one arrives, so nothing waits: [`CarriedCredential`] remembers the
//! name and hides the value on the lines behind it. What is hidden there must look like a key or stand in
//! quotes, because the next line may be anything.

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use crate::credential::blocks::{CredentialBlocks, Indent, is_bare_key, is_file_path, without_comment};
use crate::credential::extra::{Place, is_key_word};
use crate::credential::value::{Reader, is_already_masked, is_mixed, is_opaque, starts_setting};
use crate::credential_names::{
    is_constant, is_credential_flag, is_credential_name, is_listed_name, is_readable_argument,
};

/// The most settings between `name: DB_PASSWORD` and its `value: x`, and the most empty lines before a value.
const MAX_PAIR_LINES: usize = 2;
/// The most lines of a quoted value. A quote that closes later belongs to other text.
const MAX_STRING_LINES: usize = 20;

/// What a line that names a credential still waits for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Awaited {
    /// The value, on the next line with text.
    Value,
    /// More lines `- item`.
    List,
    /// The next word of a shell command.
    Word,
    /// A setting `value: x` close behind `name: DB_PASSWORD`.
    Pair,
    /// Every indented line of a YAML block. The first one takes the mark along that ends the line before it
    /// (`|-`): so many bytes.
    Block(usize),
    /// The end of a string, which this quote closes.
    String(String),
}

/// What a line leaves open when it ends in a credential's name.
fn awaits_value(line: &str) -> Option<Awaited> {
    static NAMED: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(concat!(
            r#"([A-Za-z][A-Za-z0-9_.-]*(?: [A-Za-z]+){0,2})(?:\\*["'])?\s*[:=]\s*"#,
            r"(?:(?:[!&]\S+\s+)*([|>][-+0-9]{0,2})?(?:\s+#.*)?|(\\))\s*$",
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
            r#"(?i)\b(?:name|key|header|variable)["']?\s*[:=]\s*["']?({name})["']?\s*,?$|(?:^|\s)--?({name})\s*\\$"#
        ))
        .ok()
    });
    let last = trimmed.split([' ', '\t', ':', '=']).next_back().unwrap_or_default();
    if (is_credential_name(last.trim_matches(['"', '\'', ','])) || trimmed.ends_with('\\'))
        && let Some(found) = PAIR.as_ref()?.captures(trimmed)
    {
        if found.get(2).is_some_and(|flag| is_credential_flag(flag.as_str())) {
            return Some(Awaited::Word);
        }
        if found.get(1).is_some_and(|name| is_credential_name(name.as_str())) {
            return Some(Awaited::Pair);
        }
    }
    let ends_in_separator = last.is_empty() || last == "\\" || last.starts_with(['|', '>']) || trimmed.contains(" #");
    let found = NAMED.as_ref()?.captures(trimmed).filter(|_| ends_in_separator)?;
    // Up to two words in front of the name are a label (`Secret Access Key:`), or a sentence.
    let is_name =
        found[1].rmatch_indices(' ').map(|(at, _)| &found[1][at + 1..]).chain([&found[1]]).any(is_credential_name);
    is_name.then(|| match (found.get(2), found.get(3)) {
        // `token =>` starts a function.
        (Some(mark), _) if !trimmed[..mark.start()].ends_with('=') => Awaited::Block(trimmed.len() - mark.start()),
        (_, Some(_)) => Awaited::Word,
        _ => Awaited::Value,
    })
}

/// The name of a credential and what is known of its value.
#[derive(Debug, Clone)]
struct Named {
    awaited: Awaited,
    indent: Indent,
    /// The line is a name and nothing more, not a line of source code.
    bare: bool,
    /// There are other words in front of the name.
    labelled: bool,
    /// The lines that were read since.
    lines: usize,
}

/// What the lines before say about the next line of a text.
#[derive(Debug, Default, Clone)]
pub(crate) struct CarriedCredential {
    blocks: CredentialBlocks,
    named: Option<Named>,
}

impl CarriedCredential {
    /// Add the values of the line whose names are on the lines before it, and remember what it says about the
    /// next line. `open` is the quote of a credential on this line that does not close.
    pub fn read(
        &mut self,
        reader: &mut Reader<'_>,
        place: Place,
        open: Option<String>,
        values: &mut Vec<Range<usize>>,
    ) {
        let line = reader.text;
        let own = values.len();
        self.blocks.read(line, place.continued, values);
        let below = values.len() > own;
        let named = match self.named.take() {
            // Its first part has the value, or shows that there is none.
            Some(named) if place.continued && !matches!(named.awaited, Awaited::Block(_) | Awaited::String(_)) => None,
            Some(named) => named.read(reader, below, values),
            None => None,
        };
        self.named = named.or_else(|| if place.complete { Named::of(line, open) } else { None });
    }

    /// Whether this line is the next one of a YAML block, and then how many bytes of the text before it belong
    /// to the block too.
    pub fn continues_block(&self, line: &str) -> Option<usize> {
        let named = self.named.as_ref()?;
        let indent = Indent::of(line);
        let inside = !line.trim().is_empty() && indent.is_text_of(named.indent);
        if let (Awaited::Block(mark), true) = (&named.awaited, inside) { Some(*mark) } else { None }
    }

    /// The text that this line adds to a YAML block, for a reader that wants nothing else.
    pub fn read_block(&mut self, line: &str) -> Option<Range<usize>> {
        let mut value = Vec::new();
        let named = self.named.take().and_then(|named| named.read(&mut Reader::new(line, false), false, &mut value));
        self.named = named.or_else(|| Named::of(line, None)).filter(|named| matches!(named.awaited, Awaited::Block(_)));
        value.pop()
    }
}

impl Named {
    /// What a finished line leaves open.
    fn of(line: &str, open: Option<String>) -> Option<Self> {
        let awaited = awaits_value(line).or(open.map(Awaited::String))?;
        let header = line.trim_end();
        let mut bare = is_bare_key(line) || header.to_ascii_lowercase().ends_with("bearer");
        if matches!(awaited, Awaited::Block(_)) {
            // `To print the token: |` starts an example.
            let name = without_comment(line).rfind([':', '=']).map_or(line, |at| &line[..=at]);
            bare = is_bare_key(name);
            if !bare {
                return None;
            }
        }
        let indent = Indent::of(line);
        Some(Self { awaited, indent, bare, labelled: line[indent.text..].trim().contains(' '), lines: 0 })
    }

    /// Whether `value`, alone on its line, is the credential.
    fn owns(&self, value: &str) -> bool {
        let word = value.trim_end_matches([',', ';', ')']);
        if value.starts_with(['"', '\'']) {
            // `"""Read one token."""` and `'a' + b` are source code.
            let whole = Reader::new(value, false).string_end(0).is_some_and(|end| end >= word.len());
            return whole && is_mixed(word) && (self.bare || is_key_word(word.trim_matches(['"', '\''])));
        }
        let ends = word.len() == value.len() && self.bare;
        // `Commits that touch the token:`, `Files with token:`: what follows may be a hash or a path.
        let is_hash = word.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f' | b'-'));
        if is_file_path(word) || (self.labelled && is_hash && (!self.bare || word.len() <= 12)) {
            return false;
        }
        // `Enter your api key:` is a sentence, and so are the ones above.
        if !self.bare && (word.len() < 12 || word.contains('/') || !is_opaque(word)) {
            return false;
        }
        !word.contains([' ', '(', '[', '{']) && is_key_word(word) && (ends || word.len() >= 8) && !is_listed_name(word)
    }

    /// Read the next line. Returns what the line behind it has to know.
    fn read(mut self, reader: &mut Reader<'_>, below: bool, values: &mut Vec<Range<usize>>) -> Option<Self> {
        let line = reader.text;
        let indent = Indent::of(line);
        let end = line.trim_end().len();
        self.lines += 1;
        if end <= indent.blanks {
            return Some(self)
                .filter(|named| named.lines <= MAX_PAIR_LINES || matches!(named.awaited, Awaited::Block(_)));
        }
        let mut hide = |value: Range<usize>| {
            if !is_already_masked(&line[value.clone()]) {
                values.push(value);
            }
        };
        let is_item = line[indent.blanks..].starts_with("- ");
        let is_setting = starts_setting(line, indent.text);
        match &self.awaited {
            Awaited::Block(_) => {
                let inside = indent.is_text_of(self.indent);
                if inside {
                    hide(indent.blanks..end);
                }
                self.awaited = Awaited::Block(0);
                inside.then_some(self)
            }
            Awaited::Word => {
                let word = reader.word_end(indent.blanks);
                if !is_readable_argument(&line[indent.blanks..word]) {
                    hide(indent.blanks..reader.string_end(indent.blanks).unwrap_or(word));
                }
                None
            }
            // The settings below the name are not this value, and those of a block were read already.
            Awaited::Value | Awaited::List if is_setting || below => None,
            // A dash whose item has not come yet.
            Awaited::Value | Awaited::List if indent.text >= end => Some(self),
            // `Images that need a token:`
            Awaited::Value | Awaited::List if is_item && !self.bare => None,
            Awaited::Value | Awaited::List => {
                let value = without_comment(&line[indent.text..end]).trim_end();
                if self.owns(value) {
                    hide(indent.text..indent.text + value.len());
                }
                self.awaited = Awaited::List;
                is_item.then_some(self)
            }
            Awaited::Pair => {
                let label = line[indent.text..].trim_start_matches(['"', '\'']);
                let length = label.bytes().take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'_').count();
                let name = &label[..length];
                if !["value", "val", "secretvalue", "secret_value"].iter().any(|known| name.eq_ignore_ascii_case(known))
                {
                    let waits = is_setting && !is_item && self.lines <= MAX_PAIR_LINES;
                    return waits.then_some(self);
                }
                let behind = line.len() - label.len() + length;
                let value = line[behind..].trim_start_matches(['"', '\'', ' ', '\t', ':', '=']);
                // The quote of the value itself.
                let mut from = line.len() - value.len();
                while from > behind + 1 && matches!(line.as_bytes()[from - 1], b'"' | b'\'') {
                    from -= 1;
                }
                if value.starts_with(['|', '>']) || from >= end {
                    let awaited = if from >= end { Awaited::Value } else { Awaited::Block(end - from) };
                    return Some(Self { awaited, indent, bare: true, labelled: false, lines: 0 });
                }
                let string = reader.string_end(from);
                let to = string.unwrap_or_else(|| line[..end].trim_end_matches([',', '}', ']', ' ']).len()).max(from);
                let shown = &line[from..to];
                if !value.starts_with('$') && !is_constant(shown) && is_mixed(shown) {
                    hide(from..to);
                }
                None
            }
            Awaited::String(quote) => {
                let is_escaped =
                    |at: usize| line.as_bytes()[..at].iter().rev().take_while(|byte| **byte == b'\\').count() % 2 == 1;
                let closes = line.match_indices(quote.as_str()).map(|(at, _)| at).find(|at| !is_escaped(*at));
                let stop = closes.unwrap_or(end);
                let part = &line[indent.blanks.min(stop)..stop];
                // A stray quote does not take the output behind it along.
                if quote.len() == 1 && closes.is_none() && is_setting {
                    return None;
                }
                let few = part.split_whitespace().count() <= 4;
                if quote.len() == 3 || (is_mixed(part) && few) {
                    hide(indent.blanks.min(stop)..closes.map_or(end, |at| at + quote.len()));
                }
                Some(self).filter(|named| closes.is_none() && named.lines < MAX_STRING_LINES)
            }
        }
    }
}

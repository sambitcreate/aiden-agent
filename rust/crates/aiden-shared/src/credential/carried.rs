//! A credential whose name is on the line before it: `password:`, `token: |`, `name: DB_PASSWORD` with its
//! `value:` below, `--password \`, a string that goes on.
//!
//! [`awaits_value`] says what a line leaves open. The reader of stderr joins such lines into one record
//! ([`crate::stderr_diagnostics`]). Live command output shows a line before the next one arrives, so
//! [`CarriedCredential`] remembers the name and masks the lines behind it.

use std::sync::LazyLock;

use regex::Regex;

use crate::credential::blocks::{CredentialBlocks, Indent};
use crate::credential::value::{ValueReader, is_already_masked, is_mixed, starts_setting};
use crate::credential_names::{
    is_constant, is_credential_flag, is_credential_name, is_ordinary_sentence, is_readable_argument, name_words,
};
use crate::redaction::open_credential_quote;

/// The most settings between `name: DB_PASSWORD` and its `value: x`.
pub(crate) const MAX_PAIR_LINES: usize = 2;
/// The most lines of a quoted value. A quote that closes later belongs to other text.
pub(crate) const MAX_STRING_LINES: usize = 20;

/// What a line that names a credential still waits for.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Awaited {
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
pub(crate) fn awaits_value(line: &str) -> Option<Awaited> {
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
    let last = trimmed.split([' ', '\t', ':', '=']).next_back().unwrap_or_default();
    if (is_credential_name(last.trim_matches(['"', '\'', ','])) || trimmed.ends_with('\\'))
        && let Some(found) = PAIR.as_ref()?.captures(trimmed)
    {
        // `tool --password \` has its value on the next line of the command.
        if found.get(2).is_some_and(|flag| is_credential_flag(flag.as_str())) {
            return Some(Awaited::Value);
        }
        if found.get(1).is_some_and(|name| is_credential_name(name.as_str())) {
            return Some(Awaited::Pair);
        }
    }
    let ends_in_separator = last.is_empty() || last.starts_with(['|', '>']) || trimmed.contains(" #");
    if ends_in_separator
        && let Some(found) = NAMED.as_ref()?.captures(trimmed)
        && is_credential_name(&found[1])
    {
        return Some(if found.get(2).is_some() { Awaited::Block } else { Awaited::Value });
    }
    open_credential_quote(line).map(|_| Awaited::String)
}

/// The name of a credential and what is known of its value.
#[derive(Debug, Clone)]
struct Named {
    awaited: Awaited,
    indent: Indent,
    /// The name ends in `password` or the like, whose value may be several words.
    phrase: bool,
    /// The name is a flag, whose value is the next word.
    flag: bool,
    /// What closes the string.
    quote: String,
    /// The lines that were read since.
    lines: usize,
}

/// What the lines before say about the next line of a stream.
#[derive(Debug, Default, Clone)]
pub(crate) struct CarriedCredential {
    blocks: CredentialBlocks,
    named: Option<Named>,
}

impl CarriedCredential {
    /// Mask the values of `line` whose names are on the lines before it. `None` when it has none. Returns
    /// too what the next line has to know. A line that is not `complete` leaves no name behind, and one that is
    /// `continued` was started before.
    pub fn mask_line(&self, line: &str, complete: bool, continued: bool, placeholder: &str) -> (Option<String>, Self) {
        let mut blocks = self.blocks.clone();
        let (text, end) = line.split_at(line.trim_end_matches(['\r', '\n']).len());
        let below = blocks.mask_part(text, continued, placeholder);
        let (own, mut named) = match &self.named {
            // Its first part has the value, or shows that there is none.
            Some(named) if continued => {
                let goes_on = matches!(named.awaited, Awaited::Block | Awaited::String);
                (None, goes_on.then(|| named.clone()))
            }
            Some(named) => named.mask_line(text, below.is_some(), placeholder),
            None => (None, None),
        };
        if complete && named.is_none() {
            named = Named::of(text);
        }
        (own.or(below).map(|masked| masked + end), Self { blocks, named })
    }
}

impl Named {
    /// What a finished line leaves open.
    fn of(line: &str) -> Option<Self> {
        let awaited = awaits_value(line)?;
        let quote = if awaited == Awaited::String { open_credential_quote(line)?.to_owned() } else { String::new() };
        let label = line.trim_end().trim_end_matches(|ch: char| !ch.is_ascii_alphanumeric());
        let last = name_words(&label[label.floor_char_boundary(label.len().saturating_sub(64))..]).pop();
        Some(Self {
            awaited,
            indent: Indent::of(line),
            phrase: last.is_some_and(|last| last.starts_with("pass") || last.ends_with("password")),
            flag: line.trim_end().ends_with('\\'),
            quote,
            lines: 0,
        })
    }

    fn mask_line(&self, line: &str, below: bool, placeholder: &str) -> (Option<String>, Option<Self>) {
        let stay = |awaited: Awaited| Some(Self { awaited, lines: self.lines + 1, ..self.clone() });
        let indent = Indent::of(line);
        let end = line.trim_end().len();
        if end <= indent.blanks {
            let waits = self.lines < MAX_PAIR_LINES || self.awaited == Awaited::Block;
            return (None, stay(self.awaited).filter(|_| waits));
        }
        let hide = |from: usize, to: usize| {
            let shown = &line[from..to];
            (!is_already_masked(shown)).then(|| format!("{}{placeholder}{}", &line[..from], &line[to..]))
        };
        let is_item = line[indent.blanks..].starts_with("- ");
        let is_setting = starts_setting(line, indent.text);
        match self.awaited {
            Awaited::Block if indent.is_text_of(self.indent) => (hide(indent.blanks, end), stay(Awaited::Block)),
            Awaited::Block => (None, None),
            Awaited::Value if self.flag => {
                let word = line[indent.blanks..].split_whitespace().next().unwrap_or_default();
                let string = ValueReader::new(true).string_end(line, indent.blanks);
                let to = string.unwrap_or(indent.blanks + word.len());
                let masked = if is_readable_argument(word) { None } else { hide(indent.blanks, to) };
                (masked, None)
            }
            // The settings below the name are not this value, and those of a block are masked already.
            Awaited::Value | Awaited::List if is_setting || below => (None, None),
            // A dash whose item has not come yet.
            Awaited::Value | Awaited::List if indent.text >= end => (None, stay(self.awaited)),
            Awaited::Value | Awaited::List => {
                let value = &line[indent.text..end];
                let string = value.starts_with(['"', '\'']);
                let one_word = !value.contains(' ') || string;
                let deeper = indent.is_text_of(self.indent) || is_item;
                // `Password:` may be a question on a terminal, with ordinary output behind it.
                let owned = one_word && (is_mixed(value) || deeper || string)
                    || (deeper && self.phrase && !is_ordinary_sentence(value));
                if !owned || is_constant(value) || value.starts_with(['{', '[', '$']) {
                    return (None, None);
                }
                (hide(indent.text, end), stay(Awaited::List).filter(|_| is_item))
            }
            Awaited::Pair => {
                let label = line[indent.text..].trim_start_matches(['"', '\'']);
                let length = label.bytes().take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'_').count();
                let name = &label[..length];
                if !["value", "val", "secretvalue", "secret_value"].iter().any(|known| name.eq_ignore_ascii_case(known))
                {
                    let waits = is_setting && !is_item && self.lines < MAX_PAIR_LINES;
                    return (None, stay(Awaited::Pair).filter(|_| waits));
                }
                let from = line.len() - label.len() + length;
                let value = line[from..].trim_start_matches(['"', '\'', ' ', '\t', ':', '=']);
                // The quote of the value itself.
                let mut from = line.len() - value.len();
                while from > 0 && matches!(line.as_bytes()[from - 1], b'"' | b'\'') {
                    from -= 1;
                }
                if value.starts_with(['|', '>']) {
                    return (None, Some(Self { awaited: Awaited::Block, indent, lines: 0, ..self.clone() }));
                }
                if from >= end {
                    return (None, Some(Self { awaited: Awaited::Value, indent, lines: 0, ..self.clone() }));
                }
                if value.starts_with('$') || is_constant(value) || is_already_masked(&line[from..end]) {
                    return (None, None);
                }
                let string = ValueReader::new(true).string_end(line, from);
                let to = string.unwrap_or_else(|| line[..end].trim_end_matches([',', '}', ']', ' ']).len());
                (hide(from, to.max(from)), None)
            }
            Awaited::String => {
                let quote = self.quote.as_str();
                let closes = line
                    .match_indices(quote)
                    .map(|(at, _)| at)
                    .find(|at| line.as_bytes()[..*at].iter().rev().take_while(|byte| **byte == b'\\').count() % 2 == 0);
                match closes {
                    Some(at) => (hide(indent.blanks.min(at), at + quote.len()), None),
                    // A stray quote does not take the output behind it along.
                    None if self.lines >= MAX_STRING_LINES || (quote.len() == 1 && is_setting) => (None, None),
                    None => (hide(indent.blanks, end), stay(Awaited::String)),
                }
            }
        }
    }
}

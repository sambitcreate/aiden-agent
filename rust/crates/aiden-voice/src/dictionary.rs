//! Custom dictation dictionary (`renderer/shared/dictation-dictionary.ts`):
//! user vocabulary and replacement rules applied to finished transcripts.

use std::collections::{HashMap, HashSet};

use aiden_json::Value;
use serde::{Deserialize, Serialize};

/// Maximum number of entries kept in a dictation dictionary.
pub const DICTATION_DICTIONARY_MAX_ENTRIES: usize = 200;
/// Maximum UTF-16 code unit length of a single dictionary term.
pub const DICTATION_DICTIONARY_MAX_TERM_LENGTH: usize = 100;

/// One spoken-to-written replacement rule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DictationDictionaryEntry {
    /// What the recognizer produces, matched as whole words, ignoring case.
    pub from: String,
    /// Replacement text. Empty means "write `from` exactly as entered".
    pub to: String,
}

/// Result of adding or updating a dictionary entry from Settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DictationDictionaryEdit {
    /// Entry accepted; returns the updated list.
    Ok(Vec<DictationDictionaryEntry>),
    /// Entry rejected with a user-facing reason.
    Err(String),
}

impl DictationDictionaryEdit {
    /// Whether the edit succeeded.
    #[must_use]
    pub const fn is_ok(&self) -> bool {
        matches!(self, Self::Ok(_))
    }
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

fn clean_term_str(text: &str) -> Option<String> {
    let collapsed = collapse_whitespace(text);
    (js_length(&collapsed) <= DICTATION_DICTIONARY_MAX_TERM_LENGTH).then_some(collapsed)
}

fn clean_term(value: &Value) -> Option<String> {
    clean_term_str(value.as_str()?)
}

fn match_key(term: &str) -> String {
    term.to_lowercase()
}

/// Validate an untrusted dictionary. Invalid rows are dropped, later duplicates
/// of the same spoken form are ignored, and the list is bounded.
#[must_use]
pub fn parse_dictation_dictionary(value: &Value) -> Vec<DictationDictionaryEntry> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    for raw in items {
        if entries.len() >= DICTATION_DICTIONARY_MAX_ENTRIES {
            break;
        }
        let Some(record) = raw.as_object() else { continue };
        let from = record.get("from").and_then(clean_term);
        let to = match record.get("to") {
            None => Some(String::new()),
            Some(v) => clean_term(v),
        };
        let (Some(from), Some(to)) = (from, to) else { continue };
        if from.is_empty() {
            continue;
        }
        let key = match_key(&from);
        if !seen.insert(key) {
            continue;
        }
        entries.push(DictationDictionaryEntry { from, to });
    }
    entries
}

/// Whether `c` matches JS `[\p{L}\p{N}\p{M}_]`.
fn is_word_char(c: char) -> bool {
    c == '_' || c.is_alphabetic() || c.is_numeric() || is_unicode_mark(c)
}

/// Combining marks (Mn, Mc, Me) matching Unicode `\p{M}`.
fn is_unicode_mark(c: char) -> bool {
    let cp = c as u32;
    matches!(
        cp,
        0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x0591..=0x05BD
            | 0x05BF
            | 0x05C1..=0x05C2
            | 0x05C4..=0x05C5
            | 0x05C7
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06DC
            | 0x06DF..=0x06E4
            | 0x06E7..=0x06E8
            | 0x06EA..=0x06ED
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE20..=0xFE2F
    )
}

/// Apply every rule in one left-to-right pass. Longer phrases win over their
/// prefixes, replacements are never re-scanned, and matches must not sit inside
/// a larger word ("aid" never rewrites "aiden").
#[must_use]
pub fn apply_dictation_dictionary(text: &str, entries: &[DictationDictionaryEntry]) -> String {
    if text.is_empty() || entries.is_empty() {
        return text.to_owned();
    }
    let mut replacements: HashMap<String, (String, String)> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for entry in entries {
        let key = match_key(&entry.from);
        if key.is_empty() || replacements.contains_key(&key) {
            continue;
        }
        let target = if entry.to.is_empty() { entry.from.clone() } else { entry.to.clone() };
        replacements.insert(key.clone(), (entry.from.clone(), target));
        order.push(key);
    }
    if replacements.is_empty() {
        return text.to_owned();
    }
    let mut rules: Vec<(String, String)> = order.into_iter().filter_map(|k| replacements.remove(&k)).collect();
    rules.sort_by_key(|r| std::cmp::Reverse(js_length(&r.0)));

    let mut alternatives = Vec::with_capacity(rules.len());
    for (from, _) in &rules {
        let escaped = from.split(' ').map(regex::escape).collect::<Vec<_>>().join(r"\s+");
        alternatives.push(format!("({escaped})"));
    }
    let pattern = format!("(?i)(?:{})", alternatives.join("|"));
    let Ok(re) = regex::Regex::new(&pattern) else {
        return text.to_owned();
    };

    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    let mut search_from = 0usize;
    while search_from < text.len() {
        let Some(caps) = re.captures_at(text, search_from) else {
            break;
        };
        let Some(m) = caps.get(0) else {
            break;
        };
        let prev_is_word = text[..m.start()].chars().next_back().is_some_and(is_word_char);
        let next_is_word = text[m.end()..].chars().next().is_some_and(is_word_char);
        if prev_is_word || next_is_word {
            // Advance by one character past m.start() so a shorter or later valid match can still hit.
            let step = text[m.start()..].chars().next().map_or(1, char::len_utf8);
            search_from = m.start() + step;
            continue;
        }
        out.push_str(&text[cursor..m.start()]);
        let replacement =
            (0..rules.len()).find(|&idx| caps.get(idx + 1).is_some()).map_or(m.as_str(), |idx| rules[idx].1.as_str());
        out.push_str(replacement);
        cursor = m.end();
        search_from = m.end();
    }
    out.push_str(&text[cursor..]);
    out
}

/// Add a rule from the Settings editor. Re-adding a spoken form that already
/// exists updates its replacement in place.
#[must_use]
pub fn add_dictation_dictionary_entry(
    entries: &[DictationDictionaryEntry],
    from_input: &str,
    to_input: &str,
) -> DictationDictionaryEdit {
    let Some(from) = clean_term_str(from_input) else {
        return DictationDictionaryEdit::Err(format!(
            "Keep each word or phrase under {DICTATION_DICTIONARY_MAX_TERM_LENGTH} characters."
        ));
    };
    let Some(to) = clean_term_str(to_input) else {
        return DictationDictionaryEdit::Err(format!(
            "Keep each word or phrase under {DICTATION_DICTIONARY_MAX_TERM_LENGTH} characters."
        ));
    };
    if from.is_empty() {
        return DictationDictionaryEdit::Err("Enter the word or phrase you want to correct.".into());
    }
    let key = match_key(&from);
    if let Some(existing) = entries.iter().position(|entry| match_key(&entry.from) == key) {
        let mut next = entries.to_vec();
        next[existing] = DictationDictionaryEntry { from, to };
        return DictationDictionaryEdit::Ok(next);
    }
    if entries.len() >= DICTATION_DICTIONARY_MAX_ENTRIES {
        return DictationDictionaryEdit::Err(format!(
            "The dictionary holds up to {DICTATION_DICTIONARY_MAX_ENTRIES} entries. Remove one first."
        ));
    }
    let mut next = entries.to_vec();
    next.push(DictationDictionaryEntry { from, to });
    DictationDictionaryEdit::Ok(next)
}

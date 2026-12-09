//! Recognizer vocabulary (`renderer/shared/dictation-vocabulary.ts`):
//! words and phrases dictation should expect to bias recognition itself.

use std::collections::HashSet;

use aiden_json::Value;

use crate::dictionary::{DictationDictionaryEntry, parse_dictation_dictionary};

/// Maximum number of vocabulary terms kept.
pub const DICTATION_VOCABULARY_MAX_TERMS: usize = 100;
/// Maximum UTF-16 code unit length of one vocabulary term.
pub const DICTATION_VOCABULARY_MAX_TERM_LENGTH: usize = 48;
/// Maximum length of the cloud recognizer vocabulary prompt.
pub const DICTATION_VOCABULARY_PROMPT_MAX_CHARS: usize = 600;

/// Result of adding a vocabulary term in Settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DictationVocabularyEdit {
    /// Term accepted; returns the updated list.
    Ok(Vec<String>),
    /// Term rejected with a user-facing reason.
    Err(String),
}

impl DictationVocabularyEdit {
    /// Whether the edit succeeded.
    #[must_use]
    pub const fn is_ok(&self) -> bool {
        matches!(self, Self::Ok(_))
    }
}

fn is_format_char(c: char) -> bool {
    matches!(
        c as u32,
        0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

fn clean_term_str(input: &str) -> Option<String> {
    let replaced: String = input.chars().map(|c| if c.is_control() || is_format_char(c) { ' ' } else { c }).collect();
    let collapsed = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    (!collapsed.is_empty() && js_length(&collapsed) <= DICTATION_VOCABULARY_MAX_TERM_LENGTH).then_some(collapsed)
}

fn push_unique_str(terms: &mut Vec<String>, seen: &mut HashSet<String>, value: &str) {
    if terms.len() >= DICTATION_VOCABULARY_MAX_TERMS {
        return;
    }
    let Some(term) = clean_term_str(value) else { return };
    let key = term.to_lowercase();
    if !seen.insert(key) {
        return;
    }
    terms.push(term);
}

/// Validate an untrusted list: invalid and duplicate terms are dropped, and the list is bounded.
#[must_use]
pub fn parse_dictation_vocabulary(value: &Value) -> Vec<String> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let mut terms = Vec::new();
    let mut seen = HashSet::new();
    for raw in items {
        if let Some(s) = raw.as_str() {
            push_unique_str(&mut terms, &mut seen, s);
        }
    }
    terms
}

/// The words recognition is biased toward: custom words first, then each
/// dictionary rule's written form, capped at the vocabulary bound.
#[must_use]
pub fn effective_dictation_vocabulary(vocabulary: &Value, dictionary: &[DictationDictionaryEntry]) -> Vec<String> {
    let mut terms = parse_dictation_vocabulary(vocabulary);
    let mut seen: HashSet<String> = terms.iter().map(|t| t.to_lowercase()).collect();
    for entry in dictionary {
        let written = if entry.to.is_empty() { &entry.from } else { &entry.to };
        push_unique_str(&mut terms, &mut seen, written);
    }
    terms
}

/// The effective vocabulary from untrusted persisted settings.
#[must_use]
pub fn dictation_vocabulary_from_settings(
    dictation_vocabulary: Option<&Value>,
    dictation_dictionary: Option<&Value>,
) -> Vec<String> {
    let empty = Value::Null;
    let dict = dictation_dictionary.map_or_else(Vec::new, parse_dictation_dictionary);
    effective_dictation_vocabulary(dictation_vocabulary.unwrap_or(&empty), &dict)
}

/// Context text for a cloud recognizer, or `None` when there is nothing to bias toward.
#[must_use]
pub fn dictation_vocabulary_prompt(terms: &[String]) -> Option<String> {
    let mut kept: Vec<&str> = Vec::new();
    let mut length = "Vocabulary: .".len();
    for term in terms {
        let added = js_length(term) + if kept.is_empty() { 0 } else { 2 };
        if length + added > DICTATION_VOCABULARY_PROMPT_MAX_CHARS {
            break;
        }
        kept.push(term.as_str());
        length += added;
    }
    (!kept.is_empty()).then(|| format!("Vocabulary: {}.", kept.join(", ")))
}

/// Add one term, rejecting blanks, over-long terms, duplicates and a full list.
#[must_use]
pub fn add_dictation_vocabulary_term(terms: &[String], input: &str) -> DictationVocabularyEdit {
    let Some(term) = clean_term_str(input) else {
        return if js_length(input.trim()) > DICTATION_VOCABULARY_MAX_TERM_LENGTH {
            DictationVocabularyEdit::Err(format!(
                "Keep each word under {} characters.",
                DICTATION_VOCABULARY_MAX_TERM_LENGTH + 1
            ))
        } else {
            DictationVocabularyEdit::Err("Type a word or phrase first.".into())
        };
    };
    if terms.iter().any(|existing| existing.to_lowercase() == term.to_lowercase()) {
        return DictationVocabularyEdit::Err(format!("“{term}” is already in the list."));
    }
    if terms.len() >= DICTATION_VOCABULARY_MAX_TERMS {
        return DictationVocabularyEdit::Err(format!(
            "The list holds {DICTATION_VOCABULARY_MAX_TERMS} words. Remove one first."
        ));
    }
    let mut next = terms.to_vec();
    next.push(term);
    DictationVocabularyEdit::Ok(next)
}

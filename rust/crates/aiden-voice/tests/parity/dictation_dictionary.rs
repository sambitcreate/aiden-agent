//! port-of: renderer/shared/dictation-dictionary.test.ts

use aiden_json::json;
use aiden_voice::dictionary::{
    DICTATION_DICTIONARY_MAX_ENTRIES, DictationDictionaryEdit, DictationDictionaryEntry,
    add_dictation_dictionary_entry, apply_dictation_dictionary, parse_dictation_dictionary,
};

/// ts: a vocabulary term fixes casing wherever it is spoken as a whole word
#[test]
fn vocabulary_term_fixes_casing_wherever_spoken_as_whole_word() {
    let rules = parse_dictation_dictionary(&json!([{ "from": "Aiden", "to": "" }]));
    assert_eq!(
        apply_dictation_dictionary("ask aiden, then AIDEN again. aidens and maiden stay", &rules),
        "ask Aiden, then Aiden again. aidens and maiden stay"
    );
}

/// ts: replacement rules match phrases across irregular spacing
#[test]
fn replacement_rules_match_phrases_across_irregular_spacing() {
    let rules = parse_dictation_dictionary(&json!([
        { "from": "pie agent", "to": "Pi agent" },
        { "from": "type script", "to": "TypeScript" },
    ]));
    assert_eq!(apply_dictation_dictionary("the pie   agent uses type\nscript", &rules), "the Pi agent uses TypeScript");
}

/// ts: longer phrases win and replacements are never rewritten again
#[test]
fn longer_phrases_win_and_replacements_are_never_rewritten_again() {
    let rules = parse_dictation_dictionary(&json!([
        { "from": "open", "to": "open AI" },
        { "from": "open ai", "to": "OpenAI" },
        { "from": "ai", "to": "AI" },
    ]));
    assert_eq!(apply_dictation_dictionary("open ai and open", &rules), "OpenAI and open AI");
}

/// ts: rules with punctuation and non-Latin words keep their boundaries
#[test]
fn rules_with_punctuation_and_non_latin_words_keep_their_boundaries() {
    let rules = parse_dictation_dictionary(&json!([
        { "from": "c++", "to": "C++" },
        { "from": "café", "to": "Café Aiden" },
    ]));
    assert_eq!(apply_dictation_dictionary("write c++ at the café.", &rules), "write C++ at the Café Aiden.");
    assert_eq!(apply_dictation_dictionary("cafés", &rules), "cafés");
}

/// ts: untrusted dictionaries are trimmed, de-duplicated and bounded
#[test]
fn untrusted_dictionaries_are_trimmed_deduplicated_and_bounded() {
    let parsed = parse_dictation_dictionary(&json!([
        { "from": "  hello   world ", "to": " Hello World " },
        { "from": "HELLO WORLD", "to": "ignored duplicate" },
        { "from": "", "to": "empty" },
        { "from": "x".repeat(101), "to": "too long" },
        { "from": "ok", "to": 7 },
        "not a row",
        null,
        { "from": "kept" },
    ]));
    assert_eq!(
        parsed,
        vec![
            DictationDictionaryEntry { from: "hello world".into(), to: "Hello World".into() },
            DictationDictionaryEntry { from: "kept".into(), to: String::new() },
        ]
    );
    let many: Vec<_> =
        (0..DICTATION_DICTIONARY_MAX_ENTRIES + 20).map(|i| json!({ "from": format!("word{i}"), "to": "" })).collect();
    assert_eq!(parse_dictation_dictionary(&aiden_json::Value::Array(many)).len(), DICTATION_DICTIONARY_MAX_ENTRIES);
    assert_eq!(parse_dictation_dictionary(&json!("nope")), vec![]);
}

/// ts: the editor adds rules, updates an existing spoken form, and explains rejections
#[test]
fn editor_adds_rules_updates_existing_spoken_form_and_explains_rejections() {
    let entries = parse_dictation_dictionary(&json!([{ "from": "aiden", "to": "" }]));
    let DictationDictionaryEdit::Ok(entries) = add_dictation_dictionary_entry(&entries, "  pie  agent ", "Pi agent")
    else {
        panic!("expected ok");
    };
    let DictationDictionaryEdit::Ok(updated) = add_dictation_dictionary_entry(&entries, "AIDEN", "Aiden Agent") else {
        panic!("expected ok");
    };
    assert_eq!(
        updated,
        vec![
            DictationDictionaryEntry { from: "AIDEN".into(), to: "Aiden Agent".into() },
            DictationDictionaryEntry { from: "pie agent".into(), to: "Pi agent".into() },
        ]
    );
    assert_eq!(apply_dictation_dictionary("hi aiden", &updated), "hi Aiden Agent");

    assert!(!add_dictation_dictionary_entry(&entries, "   ", "x").is_ok());
    assert!(!add_dictation_dictionary_entry(&entries, &"a".repeat(101), "").is_ok());
    let full: Vec<_> = (0..DICTATION_DICTIONARY_MAX_ENTRIES)
        .map(|i| DictationDictionaryEntry { from: format!("w{i}"), to: String::new() })
        .collect();
    assert!(!add_dictation_dictionary_entry(&full, "new", "").is_ok());
    assert!(add_dictation_dictionary_entry(&full, "W3", "Three").is_ok());
}

/// ts: an empty dictionary leaves text untouched
#[test]
fn empty_dictionary_leaves_text_untouched() {
    assert_eq!(apply_dictation_dictionary("  as spoken  ", &[]), "  as spoken  ");
}

/// ts: dictionary matching is independent of the host Turkish locale
#[test]
fn dictionary_matching_is_independent_of_turkish_locale() {
    let entries = parse_dictation_dictionary(&json!([{ "from": "IĞDIR", "to": "Iğdır" }]));
    assert_eq!(apply_dictation_dictionary("IĞDIR", &entries), "Iğdır");
}

/// ts: replacement selection follows Unicode regex folding without rewriting rule spelling
#[test]
fn replacement_selection_follows_unicode_regex_folding() {
    assert_eq!(
        apply_dictation_dictionary(
            "İSTANBUL",
            &[DictationDictionaryEntry { from: "İSTANBUL".into(), to: "Istanbul".into() }]
        ),
        "Istanbul"
    );
    assert_eq!(apply_dictation_dictionary("ſ", &[DictationDictionaryEntry { from: "s".into(), to: "S".into() }]), "S");
    assert_eq!(
        apply_dictation_dictionary("ς", &[DictationDictionaryEntry { from: "Σ".into(), to: "sigma".into() }]),
        "sigma"
    );
}

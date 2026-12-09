//! port-of: renderer/shared/dictation-vocabulary.test.ts

use aiden_json::json;
use aiden_voice::vocabulary::{
    DICTATION_VOCABULARY_MAX_TERMS, DICTATION_VOCABULARY_PROMPT_MAX_CHARS, DictationVocabularyEdit,
    add_dictation_vocabulary_term, dictation_vocabulary_from_settings, dictation_vocabulary_prompt,
    parse_dictation_vocabulary,
};

/// ts: an untrusted list keeps trimmed, unique, bounded terms in order
#[test]
fn untrusted_list_keeps_trimmed_unique_bounded_terms_in_order() {
    assert_eq!(parse_dictation_vocabulary(&json!("Aiden")), Vec::<String>::new());
    assert_eq!(
        parse_dictation_vocabulary(&json!([
            "  Kube\u{0000}rnetes  ",
            "",
            5,
            "kube rnetes",
            "x".repeat(49),
            "Aiden",
            "AIDEN"
        ])),
        vec!["Kube rnetes", "Aiden"]
    );
    let many: Vec<_> = (0..150).map(|i| json!(format!("term {i}"))).collect();
    let parsed = parse_dictation_vocabulary(&aiden_json::Value::Array(many));
    assert_eq!(parsed.len(), DICTATION_VOCABULARY_MAX_TERMS);
    assert_eq!(parsed.last().unwrap(), &format!("term {}", DICTATION_VOCABULARY_MAX_TERMS - 1));
}

/// ts: the effective vocabulary puts custom words first, then each dictionary rule's written form
#[test]
fn effective_vocabulary_puts_custom_words_first_then_dictionary_written_form() {
    let vocab = json!(["Kubernetes", "Aiden"]);
    let dict = json!([
        { "from": "aiden", "to": "Aiden" },
        { "from": "pie", "to": "Pi" },
        { "from": "Tailscale", "to": "" },
        { "from": "broken" },
    ]);
    let words = dictation_vocabulary_from_settings(Some(&vocab), Some(&dict));
    assert_eq!(words, vec!["Kubernetes", "Aiden", "Pi", "Tailscale", "broken"]);
    assert_eq!(dictation_vocabulary_from_settings(None, None), Vec::<String>::new());
}

/// ts: the cloud prompt names the words, stays under its budget, and is absent when empty
#[test]
fn cloud_prompt_names_words_stays_under_budget_and_is_absent_when_empty() {
    assert_eq!(dictation_vocabulary_prompt(&[]), None);
    assert_eq!(
        dictation_vocabulary_prompt(&["Aiden".into(), "Kubernetes".into()]),
        Some("Vocabulary: Aiden, Kubernetes.".into())
    );
    let long: Vec<String> = (0..100).map(|i| format!("{}{i}", "w".repeat(40))).collect();
    let prompt = dictation_vocabulary_prompt(&long).unwrap();
    assert!(prompt.len() <= DICTATION_VOCABULARY_PROMPT_MAX_CHARS);
    assert!(prompt.starts_with(&format!("Vocabulary: {}, ", long[0])));
    assert!(prompt.ends_with('.'));
}

/// ts: adding a term rejects blanks, duplicates, long terms and a full list
#[test]
fn adding_term_rejects_blanks_duplicates_long_terms_and_full_list() {
    assert_eq!(
        add_dictation_vocabulary_term(&["Aiden".into()], "  Kubernetes "),
        DictationVocabularyEdit::Ok(vec!["Aiden".into(), "Kubernetes".into()])
    );
    assert!(!add_dictation_vocabulary_term(&[], "   ").is_ok());
    assert!(!add_dictation_vocabulary_term(&["Aiden".into()], "aiden").is_ok());
    let long = add_dictation_vocabulary_term(&[], &"x".repeat(49));
    match long {
        DictationVocabularyEdit::Err(msg) => assert!(msg.contains("under 49 characters"), "got: {msg}"),
        DictationVocabularyEdit::Ok(_) => panic!("expected error"),
    }
    let full: Vec<String> = (0..DICTATION_VOCABULARY_MAX_TERMS).map(|i| format!("t{i}")).collect();
    assert!(!add_dictation_vocabulary_term(&full, "one more").is_ok());
}

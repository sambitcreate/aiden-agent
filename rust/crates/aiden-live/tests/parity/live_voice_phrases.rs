//! port-of: renderer/shared/live-voice-phrases.test.ts

use aiden_live::live_voice_phrases::{
    LIVE_VOICE_LANGUAGES, LiveVoicePhraseKind, live_voice_phrases, match_live_voice_phrase,
};

/// ts: each supported language answers allow, deny, confirm and end
#[test]
fn each_supported_language_answers_allow_deny_confirm_and_end() {
    for language in LIVE_VOICE_LANGUAGES {
        for kind in [
            LiveVoicePhraseKind::Allow,
            LiveVoicePhraseKind::Deny,
            LiveVoicePhraseKind::Confirm,
            LiveVoicePhraseKind::End,
        ] {
            let phrases = live_voice_phrases(language.code, kind);
            assert!(!phrases.is_empty(), "{} has no {kind:?} phrase", language.code);
            for phrase in phrases {
                assert_eq!(match_live_voice_phrase(phrase).map(|m| m.kind), Some(kind), "{} {phrase:?}", language.code);
            }
        }
    }
}

/// ts: transcripts match with punctuation, case and Latin accents changed
#[test]
fn transcripts_match_with_punctuation_case_and_latin_accents_changed() {
    assert_eq!(match_live_voice_phrase("Allow.").map(|m| m.kind), Some(LiveVoicePhraseKind::Allow));
    assert_eq!(match_live_voice_phrase("  ALLOW ONCE!  ").map(|m| m.kind), Some(LiveVoicePhraseKind::Allow));
    assert_eq!(match_live_voice_phrase("Don't allow").map(|m| m.kind), Some(LiveVoicePhraseKind::Deny));
    assert_eq!(match_live_voice_phrase("adios").map(|m| m.kind), Some(LiveVoicePhraseKind::End));
    assert_eq!(match_live_voice_phrase("Tschuss").map(|m| m.kind), Some(LiveVoicePhraseKind::End));
    assert_eq!(match_live_voice_phrase("Yes, do it.").map(|m| m.kind), Some(LiveVoicePhraseKind::Confirm));
    assert_eq!(match_live_voice_phrase("許可します。").map(|m| m.kind), Some(LiveVoicePhraseKind::Allow));
    assert_eq!(match_live_voice_phrase("허용 해").map(|m| m.kind), Some(LiveVoicePhraseKind::Allow));
    assert_eq!(match_live_voice_phrase("अनुमति दो।").map(|m| m.kind), Some(LiveVoicePhraseKind::Allow));
    assert_eq!(match_live_voice_phrase("বিদায়").map(|m| m.kind), Some(LiveVoicePhraseKind::End));
    assert_eq!(match_live_voice_phrase("再见！").map(|m| m.kind), Some(LiveVoicePhraseKind::End));
}

/// ts: a phrase inside a longer sentence, a question, a bare yes, or a greeting never counts
#[test]
fn a_phrase_inside_a_longer_sentence_a_question_a_bare_yes_or_a_greeting_never_counts() {
    for text in [
        "I would allow it if the tests pass",
        "please don't deny anything yet",
        "yes",
        "ok",
        "ciao",
        "salut",
        "안녕",
        "bye the way, what is it doing",
        "Allow?",
        "deny ?",
        "再见？",
        "Bye?!",
        "Allow?!",
        "¿Permitir!",
        "¿adiós",
        "",
    ] {
        assert!(match_live_voice_phrase(text).is_none(), "{text}");
    }
}

/// ts: Hindi and Bengali keep their vowel signs, so a different word does not match
#[test]
fn hindi_and_bengali_keep_their_vowel_signs_so_a_different_word_does_not_match() {
    assert!(match_live_voice_phrase("अनमति दो").is_none());
}

//! port-of: renderer/lib/dictation-insertion.test.ts

use aiden_voice::insertion::{TextSelection, dictation_insertion};

fn at(draft: &str, caret: usize, transcript: &str) -> aiden_voice::insertion::DictationInsertion {
    dictation_insertion(draft, Some(TextSelection { start: caret, end: caret }), transcript)
}

/// ts: an empty draft takes the transcript as is
#[test]
fn empty_draft_takes_transcript_as_is() {
    assert_eq!(at("", 0, "hello there").text, "hello there");
}

/// ts: dictating at the end of a sentence adds one separating space
#[test]
fn dictating_at_end_of_sentence_adds_one_separating_space() {
    assert_eq!(at("Fix the bug", 11, "in the parser").text, "Fix the bug in the parser");
    assert_eq!(at("Fix the bug ", 12, "in the parser").text, "Fix the bug in the parser");
    assert_eq!(at("Steps:\n", 7, "open settings").text, "Steps:\nopen settings");
}

/// ts: dictating between words lands at the caret with spaces on both sides
#[test]
fn dictating_between_words_lands_at_caret_with_spaces_on_both_sides() {
    let insertion = at("Fix bug", 3, "the");
    assert_eq!(insertion.text, "Fix the bug");
    assert_eq!(&insertion.text[..insertion.caret], "Fix the");
}

/// ts: dictating before punctuation does not push a space in front of it
#[test]
fn dictating_before_punctuation_does_not_push_space_in_front() {
    assert_eq!(at("Thanks.", 6, "a lot").text, "Thanks a lot.");
}

/// ts: a selection is replaced by the transcript
#[test]
fn selection_is_replaced_by_transcript() {
    let insertion = dictation_insertion("Fix the old bug", Some(TextSelection { start: 8, end: 11 }), "parser");
    assert_eq!(insertion.text, "Fix the parser bug");
    assert_eq!([insertion.start, insertion.end], [8, 11]);
}

/// ts: without a caret the transcript is appended
#[test]
fn without_caret_transcript_is_appended() {
    assert_eq!(dictation_insertion("Fix the bug", None, "today").text, "Fix the bug today");
}

/// ts: a caret beyond the draft (a stale selection) is clamped to the end
#[test]
fn caret_beyond_draft_is_clamped_to_end() {
    assert_eq!(at("short", 40, "text").text, "short text");
}

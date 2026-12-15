//! port-of: main/services/tts/speech-text.test.ts

use aiden_tts::{
    SPEECH_TEXT_POLICY_VERSION, SpeechPreparationErrorKind, TTS_LIMITS, TtsReadingPreferences, prepare_speech_text,
    segment_speech_text,
};
use pretty_assertions::assert_eq;

const BOTH: TtsReadingPreferences = TtsReadingPreferences { inline_code: true, fenced_code: true };

const DEFAULTS: TtsReadingPreferences = TtsReadingPreferences { inline_code: true, fenced_code: false };

/// ts: plain prose is preserved with formatting markers removed
#[test]
fn plain_prose_is_preserved_with_formatting_markers_removed() {
    let result = prepare_speech_text("Hello **world** and _good morning_.", BOTH).unwrap().unwrap();
    assert_eq!(result.text, "Hello world and good morning.");
    assert_eq!(result.omissions, Vec::<String>::new());
    assert_eq!(result.policy_version, SPEECH_TEXT_POLICY_VERSION);
}

/// ts: links keep their visible label and drop the URL
#[test]
fn links_keep_their_visible_label_and_drop_the_url() {
    let result = prepare_speech_text("See [the guide](https://example.com/a?b=1) for details.", BOTH).unwrap().unwrap();
    assert_eq!(result.text, "See the guide for details.");
}

/// ts: fenced code is omitted by default with a notice and included when enabled
#[test]
fn fenced_code_is_omitted_by_default_with_a_notice_and_included_when_enabled() {
    let skipped = prepare_speech_text("Before.\n\n```js\nconst x = 1;\n```\n\nAfter.", DEFAULTS).unwrap().unwrap();
    assert_eq!(skipped.text, "Before.\n\nAfter.");
    assert_eq!(skipped.omissions, vec!["Code blocks skipped"]);

    let included = prepare_speech_text("Before.\n\n```\nnpm install\n```\n\nAfter.", BOTH).unwrap().unwrap();
    assert_eq!(included.text, "Before.\n\nnpm install\n\nAfter.");
    assert_eq!(included.omissions, Vec::<String>::new());
}

/// ts: inline code is read literally when enabled and omitted with a notice when disabled
#[test]
fn inline_code_is_read_literally_when_enabled_and_omitted_with_a_notice_when_disabled() {
    let included = prepare_speech_text("Set `verbose=false` to disable logging.", DEFAULTS).unwrap().unwrap();
    assert_eq!(included.text, "Set verbose=false to disable logging.");

    let omitted = prepare_speech_text(
        "Set `verbose=false` to disable logging.",
        TtsReadingPreferences { inline_code: false, fenced_code: false },
    )
    .unwrap()
    .unwrap();
    assert_eq!(omitted.text, "Set to disable logging.");
    assert_eq!(omitted.omissions, vec!["Inline code skipped"]);
}

/// ts: lists preserve order without reading bullet markers
#[test]
fn lists_preserve_order_without_reading_bullet_markers() {
    let result = prepare_speech_text("- First item\n- Second item\n\n1. Step one\n2. Step two", BOTH).unwrap().unwrap();
    assert_eq!(result.text, "First item\n\nSecond item\n\n1. Step one\n\n2. Step two");
}

/// ts: tables are linearized by row with header context
#[test]
fn tables_are_linearized_by_row_with_header_context() {
    let result = prepare_speech_text("| Name | Value |\n| --- | --- |\n| A | 1 |\n| B | 2 |", BOTH).unwrap().unwrap();
    assert_eq!(result.text, "Name: A; Value: 1\n\nName: B; Value: 2");
}

/// ts: oversized tables are skipped with a notice, never summarized
#[test]
fn oversized_tables_are_skipped_with_a_notice_never_summarized() {
    let rows = (0..14).map(|i| format!("| R{i} | {i} |")).collect::<Vec<_>>().join("\n");
    let markdown = format!("Intro.\n\n| A | B |\n| --- | --- |\n{rows}");
    let result = prepare_speech_text(&markdown, BOTH).unwrap().unwrap();
    assert_eq!(result.text, "Intro.");
    assert_eq!(result.omissions, vec!["Large tables skipped"]);
}

/// ts: images, embedded HTML, and footnotes are excluded with notices
#[test]
fn images_embedded_html_and_footnotes_are_excluded_with_notices() {
    let result = prepare_speech_text(
        "Text ![alt](a.png) more.\n\n<div>hidden</div>\n\nA note[^1].\n\n[^1]: The footnote body.",
        BOTH,
    )
    .unwrap()
    .unwrap();
    assert_eq!(result.text, "Text more.\n\nA note.");
    assert!(result.omissions.contains(&"Images skipped".to_owned()));
    assert!(result.omissions.contains(&"Embedded content skipped".to_owned()));
}

/// ts: math is kept as a conservative literal representation
#[test]
fn math_is_kept_as_a_conservative_literal_representation() {
    let result = prepare_speech_text("The area is $A = \\pi r^2$ for any circle.", BOTH).unwrap().unwrap();
    assert_eq!(result.text, "The area is A = \\pi r^2 for any circle.");
}

/// ts: unicode, negations, and mixed languages are preserved exactly
#[test]
fn unicode_negations_and_mixed_languages_are_preserved_exactly() {
    let markdown = "不行。 This is not enabled. Verison 3.8.1-beta.emoji 🌍";
    let result = prepare_speech_text(markdown, BOTH).unwrap().unwrap();
    assert_eq!(result.text, markdown);
}

/// ts: empty or non-prose responses produce no speakable text
#[test]
fn empty_or_non_prose_responses_produce_no_speakable_text() {
    assert_eq!(prepare_speech_text("", BOTH).unwrap(), None);
    assert_eq!(prepare_speech_text("![only an image](x.png)", BOTH).unwrap(), None);
    assert_eq!(prepare_speech_text("```js\nonly code\n```", DEFAULTS).unwrap(), None);
}

/// ts: oversized sources are rejected before parsing
#[test]
fn oversized_sources_are_rejected_before_parsing() {
    let oversized = "a".repeat(TTS_LIMITS.source_max_bytes + 1);
    let err = prepare_speech_text(&oversized, BOTH).unwrap_err();
    assert_eq!(err.kind, SpeechPreparationErrorKind::SourceTooLarge);
}

/// ts: deterministic output for identical input
#[test]
fn deterministic_output_for_identical_input() {
    let markdown = "Same **input** twice.\n\n- a\n- b";
    assert_eq!(prepare_speech_text(markdown, BOTH).unwrap(), prepare_speech_text(markdown, BOTH).unwrap());
}

/// ts: segmentation packs blocks within the target window
#[test]
fn segmentation_packs_blocks_within_the_target_window() {
    let blocks: Vec<String> = (0..5).map(|i| format!("Paragraph {i} {}", "x".repeat(300))).collect();
    let joined = blocks.join("\n\n");
    let segments = segment_speech_text(&joined);
    assert!(segments.len() >= 2);
    for segment in &segments {
        assert!(segment.len() <= TTS_LIMITS.segment_target_max_chars + 1);
    }
    assert_eq!(segments.join("\n\n"), joined);
}

/// ts: segmentation never splits a surrogate pair
#[test]
fn segmentation_never_splits_a_surrogate_pair() {
    let long_emoji_run = "🌍".repeat(4000);
    let segments = segment_speech_text(&long_emoji_run);
    assert!(segments.len() > 1);
    for segment in &segments {
        assert!(!segment.is_empty());
        assert!(segment.chars().all(|c| c == '🌍'));
    }
    assert_eq!(segments.join(""), long_emoji_run);
}

/// Rust only: shapes a line scanner gets wrong. The TS parser is the chat renderer's, and so is
/// this one; the expected text is what the TS projection rules give for the parsed tree.
#[test]
fn what_is_spoken_matches_what_the_chat_shows() {
    let both = TtsReadingPreferences { inline_code: true, fenced_code: true };
    let spoken = |markdown: &str| prepare_speech_text(markdown, both).unwrap().map(|p| p.text).unwrap_or_default();
    assert_eq!(spoken("<b>Keep</b> this sentence."), "Keep this sentence.");
    assert_eq!(spoken("Open <https://example.com> now."), "Open https://example.com now.");
    assert_eq!(spoken("Salt &amp; pepper"), "Salt & pepper");
    assert_eq!(spoken("Title\n=====\n\nBody"), "Title\n\nBody");
    assert_eq!(spoken("- [x] Done\n- [ ] Next"), "Done\n\nNext");
    assert_eq!(spoken("- One line\n  goes on\n  - Inner\n- Two"), "One line goes on\n\nInner\n\nTwo");
    assert_eq!(spoken("my_var is _really_ set"), "my_var is really set");
    assert_eq!(spoken("[`run()`](https://example.com/a_(b)) starts it"), "run() starts it");
    assert_eq!(spoken("    indented code"), "indented code");
    assert_eq!(spoken("> Quoted\n> text"), "Quoted text");
}

/// Rust only: nesting a reply can hold within the size limit must not overflow the stack.
#[test]
fn deeply_nested_markdown_is_still_read() {
    let both = TtsReadingPreferences { inline_code: true, fenced_code: true };
    let markdown = format!("{}deep", "> ".repeat(20_000));
    assert_eq!(prepare_speech_text(&markdown, both).unwrap().unwrap().text, "deep");
}

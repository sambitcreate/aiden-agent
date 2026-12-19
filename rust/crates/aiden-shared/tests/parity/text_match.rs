//! port-of: renderer/lib/text-match.test.ts
//!
//! Rust ranges count chars where JS counts UTF-16 units; the emoji case converts them back so it
//! checks the same spans.

#![allow(clippy::single_range_in_vec_init, reason = "one matched span, not the indexes in it")]

use aiden_shared::text_match::{
    MatchRange, MatchSegment, fold, marked_parts, match_item, match_segments, match_text, rank_matches, title_ranges,
};

fn highlighted(text: &str, query: &str) -> Vec<String> {
    let found = match_text(text, query).unwrap_or_else(|| panic!("{query} should match {text}"));
    marked_parts(text, &found.ranges)
}

fn utf16_ranges(text: &str, ranges: &[MatchRange]) -> Vec<MatchRange> {
    let at = |n: usize| text.chars().take(n).map(char::len_utf16).sum::<usize>();
    ranges.iter().map(|r| at(r.start)..at(r.end)).collect()
}

fn segment(text: &str, matched: bool) -> MatchSegment {
    MatchSegment { text: text.to_owned(), matched }
}

/// ts: case and accents don't count, and the highlight covers the original letters
#[test]
fn case_and_accents_don_t_count_and_the_highlight_covers_the_original_letters() {
    assert_eq!(highlighted("Éditer le fichier", "edit"), ["Édit"]);
    assert_eq!(highlighted("Crème brûlée", "BRULEE"), ["brûlée"]);
}

/// ts: folding keeps indexes aligned when a character's fold would change length
#[test]
fn folding_keeps_indexes_aligned_when_a_character_s_fold_would_change_length() {
    for text in ["İstanbul", "한국어 설정", "Ångström", "naïve café"] {
        assert_eq!(fold(text).len(), text.chars().count(), "{text}");
    }
    assert_eq!(highlighted("İstanbul trip", "istan"), ["İstan"]);
    assert_eq!(highlighted("한국어 설정", "설정"), ["설정"]);
}

/// ts: a whole match prefers the start, then a word start, then anywhere
#[test]
fn a_whole_match_prefers_the_start_then_a_word_start_then_anywhere() {
    let score = |text: &str| match_text(text, "push").unwrap().score;
    assert!(score("Push changes") > score("Git push"));
    assert!(score("Git push") > score("Autopush"));
    // The word-start occurrence is the one highlighted, not the first.
    assert_eq!(match_text("repush push", "push").unwrap().ranges, [7..11]);
}

/// ts: letters typed as word initials match the word starts
#[test]
fn letters_typed_as_word_initials_match_the_word_starts() {
    assert_eq!(highlighted("Git push", "gp"), ["G", "p"]);
    assert_eq!(highlighted("openFolderForChat", "ofc"), ["o", "F", "C"]);
    assert!(match_text("Git push", "gp").unwrap().score > match_text("Grape", "gp").unwrap().score);
}

/// ts: letters in order match as a last resort, with neighbours joined
#[test]
fn letters_in_order_match_as_a_last_resort_with_neighbours_joined() {
    assert_eq!(match_text("Settings", "stng").unwrap().ranges, [0..1, 2..3, 5..7]);
}

/// ts: nothing matches when the letters are missing or out of order
#[test]
fn nothing_matches_when_the_letters_are_missing_or_out_of_order() {
    assert_eq!(match_text("Git push", "zz"), None);
    assert_eq!(match_text("Git push", "pg"), None);
    // A single letter matches only where it appears as typed.
    assert_eq!(match_text("Settings", "z"), None);
}

/// ts: a keyword matches without a highlight, below any title match
#[test]
fn a_keyword_matches_without_a_highlight_below_any_title_match() {
    let keyword = match_item("GPT-5", &["OpenAI"], "openai").unwrap();
    assert!(keyword.ranges.is_empty());
    assert!(match_item("OpenAI o3", &[], "openai").unwrap().score > keyword.score);
    // Keywords never match by scattered letters.
    assert_eq!(match_item("GPT-5", &["OpenAI"], "oai"), None);
}

/// ts: every typed word can match across the title and keywords
#[test]
fn every_typed_word_can_match_across_the_title_and_keywords() {
    let found = match_item("Use dark appearance", &["theme"], "dark theme").unwrap();
    assert_eq!(marked_parts("Use dark appearance", &found.ranges), ["dark"]);
}

/// ts: ranking keeps input order for equal scores and drops non-matches
#[test]
fn ranking_keeps_input_order_for_equal_scores_and_drops_non_matches() {
    let items = ["Beta notes", "Alpha notes", "Notes", "Unrelated", "More notes"];
    let ranked = |query: &str| -> Vec<&str> {
        rank_matches(&items, query, |title| ((*title).to_owned(), Vec::new())).into_iter().map(|(t, _)| *t).collect()
    };
    assert_eq!(ranked("notes"), ["Notes", "Beta notes", "Alpha notes", "More notes"]);
    assert_eq!(ranked("  "), items);
}

/// ts: segments cover the whole text in order
#[test]
fn segments_cover_the_whole_text_in_order() {
    assert_eq!(
        match_segments("Git push", &[0..1, 4..5]),
        [segment("G", true), segment("it ", false), segment("p", true), segment("ush", false)]
    );
    assert_eq!(match_segments("Plain", &[]), [segment("Plain", false)]);
}

/// ts: an emoji is marked whole, never split between its two UTF-16 halves
#[test]
fn an_emoji_is_marked_whole_never_split_between_its_two_utf_16_halves() {
    let title = "Party 🎉 plan";
    assert_eq!(utf16_ranges(title, &match_item(title, &[], "p🎉").unwrap().ranges), [0..1, 6..8]);
    let title = "🎉 party";
    assert_eq!(utf16_ranges(title, &match_text(title, "🎉y").unwrap().ranges), [0..2, 7..8]);
}

/// ts: a decomposed query matches a composed label
#[test]
fn a_decomposed_query_matches_a_composed_label() {
    assert_eq!(highlighted("Éditer", "E\u{301}dit"), ["Édit"]);
}

/// ts: titles ranked by another field mark only whole, word-start or initials matches
#[test]
fn titles_ranked_by_another_field_mark_only_whole_word_start_or_initials_matches() {
    assert_eq!(title_ranges("Rename chat", "renam"), [0..5]);
    assert_eq!(title_ranges("Git push", "gp"), [0..1, 4..5]);
    // Scattered letters ("n", "a", "m", "e" from an alias like "name") mark nothing.
    assert!(title_ranges("New chat message", "name").is_empty());
}

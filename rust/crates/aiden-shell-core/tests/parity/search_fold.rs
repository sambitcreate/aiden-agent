//! port-of: renderer/lib/search-fold.test.ts

use aiden_shell_core::search_fold::matches_search;

/// ts: Latin accents and case are ignored on both sides, so cafe finds café
#[test]
fn latin_accents_and_case_are_ignored_on_both_sides_so_cafe_finds_cafe() {
    assert!(matches_search(&["Café Finder"], "cafe"));
    assert!(matches_search(&["Cafe Finder"], "CAFÉ"));
    assert!(matches_search(&["Crème brûlée"], "creme brulee"));
    assert!(!matches_search(&["Planner"], "café"));
    assert!(matches_search(&["Planner"], "  "), "an empty query matches");
}

/// ts: marks that are part of a non-Latin word still count, so an unrelated word doesn't match
#[test]
fn marks_that_are_part_of_a_non_latin_word_still_count_so_an_unrelated_word_doesnt_match() {
    // किताब ("book"): its vowel signs are marks. Dropping them would leave कतब, which contains कत.
    assert!(!matches_search(&["किताब"], "कत"));
    assert!(matches_search(&["किताब"], "किता"));
    // Thai: กิน ("eat") without its vowel mark is กน.
    assert!(!matches_search(&["กิน"], "กน"));
    assert!(matches_search(&["กิน"], "กิน"));
}

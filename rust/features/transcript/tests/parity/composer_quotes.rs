//! port-of: renderer/components/composer-quotes.test.tsx
//!
//! The toolbar over selected text. The composer's cases are ported in
//! `features/composer/tests/parity/quotes.rs`.

use aiden_composer_core::text_quotes::QuoteRole;
use aiden_feature_transcript::selection_quote::QUOTE_TOOLBAR_KEY;
use pretty_assertions::assert_eq;

use crate::selection_quote::{REPLY, TOOLBAR, button_shows, chat, press_button, quote_of, rect_of, select};

/// ts: SelectionQuoteToolbar evaluates an already-settled selection on mount (lazy-load first selection)
#[test]
fn the_first_selection_of_a_chat_is_offered_and_pressing_quote_hands_it_over() {
    let mut h = chat(REPLY);
    assert!(!button_shows(&h));
    select(&mut h, REPLY);

    let bar = h.by_key(QUOTE_TOOLBAR_KEY).expect("the toolbar").info.rect;
    let text = rect_of(&h, REPLY);
    assert_eq!([bar[2], bar[3]], TOOLBAR);
    let gap = text[1] - (bar[1] + bar[3]);
    assert!((gap - 8.0).abs() <= 3.0, "it stands 8 over the line: {gap}");

    press_button(&mut h, "Quote");
    assert_eq!(h.state().quoted, [quote_of(QuoteRole::Assistant, "a1", REPLY)]);
    assert!(h.rt.text_selection().is_none(), "the selection goes with it");
    assert!(!button_shows(&h));
}

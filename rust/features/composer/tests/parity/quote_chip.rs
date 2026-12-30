//! port-of: renderer/components/quote-chip.test.tsx
//!
//! The composer's chips. The cards of a sent message are ported in
//! `features/transcript/tests/parity/quote_cards.rs`.

use aiden_feature_composer::quote_chip_key;
use pretty_assertions::assert_eq;

use super::quotes::{DEAD_LETTERS, architecture, composer, deliver, press_button, reply};
use super::{all_texts, subtree_texts};

/// ts: QuoteChips renders removable composer cards, opens full-text popover on click, and removes via close button
#[test]
fn quote_chips_renders_removable_composer_cards_opens_full_text_popover_on_click_and_removes_via_close_button() {
    let mut h = composer(|_| {});
    deliver(&mut h, "q-assistant", reply(), "Use exponential backoff\nwith jitter.");
    deliver(&mut h, "q-file", architecture(), &format!("{DEAD_LETTERS} ").repeat(400));
    let texts = all_texts(&h);
    for shown in ["Assistant reply", "Use exponential backoff with jitter.", "ARCHITECTURE.md"] {
        assert!(texts.iter().any(|text| text == shown), "{shown}");
    }

    let chip = quote_chip_key("q-file");
    h.click(&format!("{chip}-trigger"));
    h.settle();
    let card = subtree_texts(&h, &format!("{chip}-popover")).join("\n");
    assert!(card.contains("docs/ARCHITECTURE.md") && card.contains("Truncated") && card.contains(DEAD_LETTERS));
    press_button(&mut h, "Copy quoted text");
    assert!(h.by_role("button", "Copied quoted text").is_some());
    h.press("Escape");
    h.settle();
    assert!(h.by_key(&format!("{chip}-popover")).is_none());

    press_button(&mut h, "Remove quote from Assistant reply");
    let left: Vec<&str> = h.state().state.chips.quotes.iter().map(|quote| quote.id.as_str()).collect();
    assert_eq!(left, ["q-file"]);
}

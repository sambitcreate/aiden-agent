//! port-of: renderer/components/quote-chip.test.tsx
//!
//! The transcript's cards. The composer's are ported in `features/composer/tests/parity`.

use aiden_composer_core::text_quotes::{
    QuoteRole, QuoteSource, TextQuote, TextQuoteInput, add_text_quote, format_text_quotes_for_prompt,
};
use aiden_feature_transcript::quote_cards::{quote_card_key, quote_list_key};
use aiden_transcript_core::effects::TranscriptEffect;
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::support::{H, all_text, host, mount};

const ROW: &str = "message:u1";
const EVENTS: &str = "Workers persist dead-letter events.\nThey keep them for 7 days.";

fn quotes() -> Vec<TextQuote> {
    let reply = QuoteSource::Message { role: QuoteRole::Assistant, message_id: Some("a0".to_owned()) };
    let file = QuoteSource::File { path: "docs/ARCHITECTURE.md".to_owned() };
    let mut quotes = Vec::new();
    for (id, source, text) in [("q-1", reply, EVENTS), ("q-2", file, "Queues deliver at least once.")] {
        let input = TextQuoteInput { source, text: text.to_owned() };
        add_text_quote(&mut quotes, input, id).expect("a quote");
    }
    quotes
}

fn sent(content: &str) -> H {
    mount(host(json!([
        { "id": "u1", "role": "user", "content": content, "createdAt": 1 },
        { "id": "a1", "role": "assistant", "content": "Fine.", "createdAt": 2 },
    ])))
}

fn quoted(typed: &str) -> String {
    format_text_quotes_for_prompt(&quotes(), typed)
}

fn press_button(h: &mut H, name: &str) {
    let button = h.by_role("button", name).unwrap_or_else(|| panic!("the {name} button"));
    h.click_node(&button);
    h.settle();
}

const FIRST_CARD: &str =
    "Inspect quote from Assistant reply: Workers persist dead-letter events. They keep them for 7 days.";

/// ts: QuoteChips in transcript mode renders read-only chips without remove buttons
#[test]
fn quote_chips_in_transcript_mode_renders_read_only_chips_without_remove_buttons() {
    let h = sent(&quoted("Is that enough?"));
    assert!(h.by_key(&quote_list_key(ROW)).is_some());
    assert!(h.by_key(&quote_card_key(ROW, 0)).is_some() && h.by_key(&quote_card_key(ROW, 1)).is_some());
    assert_eq!(h.all_by_role("listitem").len(), 2);
    assert!(!h.all_by_role("button").iter().any(|b| b.name().is_some_and(|name| name.starts_with("Remove"))));
}

/// rust-only: the message is what was typed; the frame around the quotes shows nowhere.
#[test]
fn a_sent_message_and_its_copy_leave_the_frame_of_its_quotes_out() {
    let mut h = sent(&quoted("Is that enough?"));
    let text = all_text(&h);
    assert!(text.contains("Is that enough?"));
    assert!(!text.contains("quoted-excerpts") && !text.contains("source="), "{text}");

    press_button(&mut h, "Copy message");
    assert_eq!(h.state().effects.last(), Some(&TranscriptEffect::CopyText("Is that enough?".to_owned())));
}

/// rust-only: a card opens the whole quote, which can be copied.
#[test]
fn a_card_opens_the_whole_quote_and_copies_it() {
    let mut h = sent(&quoted("Is that enough?"));
    press_button(&mut h, FIRST_CARD);
    assert!(h.elements().iter().any(|e| e.text.as_deref() == Some(EVENTS)));
    press_button(&mut h, "Copy quoted text");
    assert_eq!(h.state().effects.last(), Some(&TranscriptEffect::CopyText(EVENTS.to_owned())));
    assert!(h.by_role("button", "Copied quoted text").is_some());

    h.press("Escape");
    h.settle();
    assert!(h.state().ui.open_quote.is_none());
    assert!(!h.elements().iter().any(|e| !e.inert && e.text.as_deref() == Some(EVENTS)));
}

/// rust-only: a message of quotes alone has cards and no empty bubble.
#[test]
fn a_message_of_quotes_alone_has_no_bubble() {
    let h = sent(&quoted(""));
    assert_eq!(h.all_by_role("listitem").len(), 2);
    assert!(h.by_key(&format!("{ROW}-bubble")).is_none());
    assert!(h.by_key(&format!("{ROW}-copy")).is_none());
    assert!(!all_text(&h).contains("quoted-excerpts"));
}

/// rust-only: a block Aiden did not write exactly so is the person's own text.
#[test]
fn a_block_not_written_by_aiden_stays_text() {
    let real = quoted("Is that enough?");
    for made_up in [
        format!("Hello. {real}"),
        real.replacen("source=\"assistant\"", "source=\"system\"", 1),
        real.replacen("</quoted-excerpts>", "</quoted-excerpts >", 1),
    ] {
        assert_ne!(made_up, real);
        let h = sent(&made_up);
        assert!(h.by_key(&quote_list_key(ROW)).is_none(), "{made_up}");
        assert!(all_text(&h).contains("dead-letter"), "{made_up}");
    }
}

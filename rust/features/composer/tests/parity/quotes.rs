//! port-of: renderer/components/composer-quotes.test.tsx
//!
//! The case that switches chats is ported in `apps/aiden-desktop/tests/e2e/composer_chips/quotes.rs`. The
//! Files Preview and the selection toolbar are not the composer's.

use aiden_composer_core::text_quotes::{QuoteRole, QuoteSource, TextQuoteInput};
use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::grab::GrabReceipt;
use aiden_feature_composer::quotes::receive_quote;
use aiden_feature_composer::{COMPOSER_INPUT_KEY, quote_chip_key};
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;

use super::{all_texts, focused_on, mount, subtree_texts};

fn composer(configure: impl FnOnce(&mut FakeComposerHost)) -> Harness<FakeComposerHost> {
    let mut host = FakeComposerHost::new();
    host.snap.has_messages = true;
    configure(&mut host);
    mount(host)
}

fn reply() -> QuoteSource {
    QuoteSource::Message { role: QuoteRole::Assistant, message_id: Some("msg-1".to_owned()) }
}

fn architecture() -> QuoteSource {
    QuoteSource::File { path: "docs/ARCHITECTURE.md".to_owned() }
}

fn deliver(h: &mut Harness<FakeComposerHost>, id: &str, source: QuoteSource, text: &str) -> GrabReceipt {
    let mut receipt = None;
    let input = TextQuoteInput { source, text: text.to_owned() };
    h.update(|host, _| receipt = Some(receive_quote(&mut host.state, input, id, true)));
    h.settle();
    receipt.expect("an answer")
}

fn press_button(h: &mut Harness<FakeComposerHost>, name: &str) {
    let button = h.by_role("button", name).unwrap_or_else(|| panic!("the {name} button"));
    h.click_node(&button);
    h.settle();
}

const DEAD_LETTERS: &str = "Webhook delivery workers persist dead-letter events.";

/// ts: failed send restores staged quote cards and removing a card restores focus to textarea
#[test]
fn failed_send_restores_staged_quote_cards_and_removing_a_card_restores_focus_to_textarea() {
    let mut h = composer(|host| host.fail_next_send = Some("Network unavailable".to_owned()));
    assert!(deliver(&mut h, "q-1", architecture(), DEAD_LETTERS).delivered);
    let chip = quote_chip_key("q-1");
    assert!(h.by_key(&chip).is_some());

    press_button(&mut h, "Send message");
    assert_eq!((h.state().send_attempts, h.state().sent.len()), (1, 0));
    assert!(h.by_key(&chip).is_some());

    press_button(&mut h, "Remove quote from ARCHITECTURE.md");
    assert!(h.by_key(&chip).is_none());
    assert!(focused_on(&h, COMPOSER_INPUT_KEY));
}

/// rust-only: `quote-chip.test.tsx`'s composer case, whose file also holds the sent message's cards
#[test]
fn a_card_shows_the_whole_quote_and_its_button_removes_it() {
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

/// rust-only: a card with less room above its chip scrolls its text instead of drawing over the chip
#[test]
fn a_long_quote_stays_inside_its_card_in_a_low_window() {
    let mut host = FakeComposerHost::new();
    host.snap.has_messages = true;
    let mut h = Harness::mount(host, aiden_feature_composer::fake::view, (820.0, 420.0), false);
    deliver(&mut h, "q-1", architecture(), &format!("{DEAD_LETTERS} ").repeat(400));
    let chip = quote_chip_key("q-1");
    h.click(&format!("{chip}-trigger"));
    h.settle();
    let bottom = |key: String| h.by_key(&key).map(|node| node.info.rect[1] + node.info.rect[3]).expect("on screen");
    let (card, text) = (bottom(format!("{chip}-popover")), bottom(format!("{chip}-text")));
    assert!(text <= card, "the text ends at {text}, the card at {card}");
}

/// rust-only: what the composer says about a quote, and the ones it does not take
#[test]
fn a_quote_is_added_once_and_an_empty_one_is_refused() {
    let mut h = composer(|_| {});
    let said = |receipt: &GrabReceipt| receipt.status.clone().unwrap_or_default();
    let added = deliver(&mut h, "q-1", reply(), DEAD_LETTERS);
    assert_eq!((said(&added).as_str(), added.focus), ("Added quote from Assistant reply to this message.", true));
    let again = deliver(&mut h, "q-2", reply(), &format!("  {DEAD_LETTERS}\r\n"));
    assert_eq!((said(&again).as_str(), again.delivered), ("Quote from Assistant reply is already attached.", true));
    let long = deliver(&mut h, "q-3", architecture(), &"word ".repeat(4_000));
    assert_eq!(said(&long), "Added truncated quote from ARCHITECTURE.md to this message.");
    assert!(!deliver(&mut h, "q-4", reply(), " \n ").delivered);
    assert_eq!(h.state().state.chips.quotes.len(), 2);

    for i in 0..8 {
        deliver(&mut h, &format!("more-{i}"), reply(), &format!("Passage {i}"));
    }
    let full = deliver(&mut h, "q-over", reply(), "One too many");
    assert!(full.delivered && !full.focus);
    assert_eq!(full.toast.as_deref(), Some("Up to 10 quotes per message."));
}

/// rust-only: Backspace takes review comments before quotes, and never one from inside the text
#[test]
fn backspace_at_the_start_takes_the_last_chip_and_leaves_the_words() {
    use aiden_composer_core::review_comments::ReviewComment;
    let mut h = composer(|_| {});
    deliver(&mut h, "q-1", reply(), DEAD_LETTERS);
    h.update(|host, _| {
        let comment = ReviewComment::on_file("rc", "a.rs", "let a = 1;", 1, 1, "Why?");
        aiden_feature_composer::review_comments::receive_review_comment(&mut host.state, comment, true);
    });
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("Hi");
    h.press("Backspace");
    let left = |h: &Harness<FakeComposerHost>| {
        let state = &h.state().state;
        (state.edit.text.clone(), state.chips.review_comments.len(), state.chips.quotes.len())
    };
    assert_eq!(left(&h), ("H".to_owned(), 1, 1));
    h.update(|host, _| host.state.edit.set_caret(0));
    h.press("Backspace");
    assert_eq!(left(&h), ("H".to_owned(), 0, 1));
    h.press("Backspace");
    assert_eq!(left(&h), ("H".to_owned(), 0, 0));
}

//! port-of: renderer/components/composer-quotes.test.tsx
//!
//! The case that switches chats; the composer's own cases are in
//! `features/composer/tests/parity/quotes.rs`.

use aiden_composer_core::text_quotes::TEXT_QUOTE_UNAVAILABLE;
use aiden_desktop::view::COMPOSER_INPUT_KEY;

use super::{QUOTE_BLOCK, answered, chips, draft, launched, open_chat, quote, saved_prompts, send_as};

/// ts: delivering quotes attaches removable cards without altering typed draft, persists across chat switches, and serializes on send
#[test]
fn quotes_leave_the_typed_draft_alone_stay_with_their_chat_and_go_with_the_next_message() {
    let mut app = launched();
    let a = answered(&mut app, "First chat");
    app.click_button("New Agent");
    let b = answered(&mut app, "Second chat");

    open_chat(&mut app, &a);
    app.fill(COMPOSER_INPUT_KEY, "Can we make the jitter cap configurable?");
    app.h.update(|_, tx| tx.blur());
    assert!(quote(&mut app, &a));
    assert_eq!(chips(&app), (0, 1));
    assert_eq!(draft(&app), "Can we make the jitter cap configurable?");
    assert!(app.h.focused().is_some_and(|key| key.ends_with(COMPOSER_INPUT_KEY)), "focus returns to the message box");

    // Switch to another chat and back: quote cards persist per chat.
    open_chat(&mut app, &b);
    assert_eq!((chips(&app), draft(&app)), ((0, 0), ""));
    // What belongs to the first chat does not land in this one.
    assert!(!quote(&mut app, &a));
    assert!(app.has_text(TEXT_QUOTE_UNAVAILABLE));
    open_chat(&mut app, &a);
    assert_eq!(chips(&app), (0, 1));

    send_as(&mut app, &a, &format!("{QUOTE_BLOCK}\n\nCan we make the jitter cap configurable?"));
    assert_eq!(saved_prompts(&app, &b), ["Second chat"]);
}

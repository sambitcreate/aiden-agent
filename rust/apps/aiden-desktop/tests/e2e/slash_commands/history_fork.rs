//! Alt+Enter in the message history opens the prompt in a fork (`forkFromHistory` in
//! `composer.tsx`, `composer-history-popover.tsx`).

use aiden_desktop::view::COMPOSER_INPUT_KEY;

use super::{draft, message_count, started};

#[test]
fn alt_enter_edits_a_past_prompt_in_a_fork() {
    let mut app = started();
    app.send("Make it shorter");
    app.wait_until("two answers", |a| message_count(a) == 4 && !a.state().open_chat_busy());
    let source = app.state().open_chat_id().map(str::to_owned);

    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("ArrowUp");
    app.wait_until("the history opens", |a| a.role("listbox", "Message history").is_some());
    assert!(app.has_text_containing("edit in fork"), "the popover names the key");
    app.press("Alt+Enter");
    app.wait_until("the fork opens", |a| a.state().open_chat_id().is_some_and(|id| Some(id) != source.as_deref()));

    assert_eq!(draft(&app), "Make it shorter");
    assert_eq!(message_count(&app), 2, "the fork ends before the prompt");
    assert!(app.has_text_containing("Forked — edit your message and send"));
}

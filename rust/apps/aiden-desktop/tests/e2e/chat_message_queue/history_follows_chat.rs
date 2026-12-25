//! ↑ for sent messages while the chat changes under it (the effect on `reconciledHistory` in
//! `renderer/components/composer.tsx:1373-1385`, and `<Composer key={chatId}>`).

use super::*;

fn draft(a: &AppHarness) -> &str {
    &a.state().composer.edit.text
}

fn history_open(a: &AppHarness) -> bool {
    a.role("listbox", "Message history").is_some()
}

fn answered(app: &mut AppHarness, text: &str) {
    app.send(text);
    app.wait_until("the reply", |a| {
        a.has_text_containing(text) && a.button(STOP).is_none() && a.state().turns.live.is_empty()
    });
}

/// rust-only: messages another device removes leave the open history too, and the box follows.
#[test]
fn open_history_follows_messages_that_leave_the_chat() {
    let mut app = launched();
    answered(&mut app, "First ask");
    answered(&mut app, "Second ask");
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("ArrowUp");
    assert_eq!(draft(&app), "Second ask");
    for (kept, expected) in [(1, "First ask"), (0, "")] {
        app.h.update(|s, _| {
            let mut asked = 0;
            s.transcript.messages.retain(|message| {
                asked += usize::from(message.role == aiden_protocol::ChatRole::User);
                asked <= kept
            });
        });
        app.pump();
        assert_eq!(draft(&app), expected);
        assert_eq!(history_open(&app), kept > 0);
    }
}

/// rust-only: a message that was only being looked at follows nobody into another chat.
#[test]
fn leaving_a_chat_with_history_open_leaves_both_drafts_alone() {
    let mut app = launched();
    answered(&mut app, "First ask");
    let first = app.state().open_chat_id().expect("the first chat").to_owned();
    app.h.update(|s, _| s.new_chat(None));
    app.pump();
    answered(&mut app, "Another chat");
    let second = app.state().open_chat_id().expect("the second chat").to_owned();
    app.fill(COMPOSER_INPUT_KEY, "Half a thought");

    let open = |app: &mut AppHarness, id: &str| {
        let chat_id = id.to_owned();
        app.h.update(move |s, _| {
            s.navigate(Route::Chat { chat_id });
            s.sync();
        });
        let id = id.to_owned();
        app.wait_until("the chat", |a| a.state().open_chat_id() == Some(id.as_str()));
    };
    open(&mut app, &first);
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("ArrowUp");
    assert_eq!((draft(&app), history_open(&app)), ("First ask", true));
    open(&mut app, &second);
    assert_eq!((draft(&app), history_open(&app)), ("Half a thought", false));
    open(&mut app, &first);
    assert_eq!(draft(&app), "");
}

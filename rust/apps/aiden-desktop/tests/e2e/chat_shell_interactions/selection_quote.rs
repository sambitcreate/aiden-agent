//! Selected text of a message on its way to the next one, and back in the chat as a card.

use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE};
use aiden_feature_transcript::list::ROWS_KEY;
use aiden_feature_transcript::selection_quote::QUOTE_BUTTON_KEY;
use aiden_json::Value;
use aiden_shell_core::route::Route;

use super::launched;

const PROMPT: &str = "Plan the retries";

/// The box of the line `text` in the chat. The sidebar can show the same words.
fn line(app: &AppHarness, text: &str) -> [f32; 4] {
    let in_chat = |e: &rune::runtime::ElementInfo| !e.inert && e.path.contains(ROWS_KEY);
    let line = app.h.elements().into_iter().find(|e| in_chat(e) && e.text.as_deref() == Some(text));
    line.unwrap_or_else(|| panic!("{text:?} is in the chat")).rect
}

/// Drags the pointer over the whole line `text`.
fn select(app: &mut AppHarness, text: &str) {
    let [x, y, w, h] = line(app, text);
    let middle = y + h / 2.0;
    app.h.rt.pointer_move(x + 1.0, middle);
    app.h.rt.pointer_down(x + 1.0, middle);
    app.h.rt.frame(0.0);
    app.h.rt.pointer_move(x + w - 1.0, middle);
    app.h.rt.frame(0.0);
    assert!(app.h.by_key(QUOTE_BUTTON_KEY).is_none(), "nothing shows during the drag");
    app.h.rt.pointer_up(x + w - 1.0, middle);
    app.pump();
}

/// A chat with one answered message.
fn answered() -> (AppHarness, String) {
    let mut app = launched();
    app.send(PROMPT);
    app.wait_until("the reply", |a| a.has_text(E2E_ASSISTANT_RESPONSE) && a.state().turns.live.is_empty());
    let chat = app.state().composer_chat_id();
    (app, chat)
}

fn quoted(source: &str, text: &str, typed: &str) -> String {
    let block = format!("<quote source=\"{source}\">\n{text}\n</quote>");
    format!("<quoted-excerpts>\n{block}\n</quoted-excerpts>\n\n{typed}")
}

fn last_prompt(app: &AppHarness, chat: &str) -> String {
    let saved = app.state().services.chats.get(chat).expect("the store reads").expect("the chat");
    let messages = saved.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
    let is_user = |message: &&Value| message.get("role").and_then(Value::as_str) == Some("user");
    let prompt = messages.iter().rfind(is_user).and_then(|m| m.get("content")?.as_str());
    prompt.expect("a prompt").to_owned()
}

fn waiting_quotes(app: &AppHarness) -> usize {
    app.state().composer.chips.quotes.len()
}

/// rust-only: select, Quote, send, the card, Copy, and the same card after the chat is opened again
#[test]
fn selected_text_of_a_reply_goes_with_the_next_message_and_shows_there_as_a_card() {
    let (mut app, chat) = answered();
    let clipboard = rune::clipboard::memory();
    app.h.rt.use_clipboard(&clipboard);

    select(&mut app, E2E_ASSISTANT_RESPONSE);
    app.click_button("Quote");
    assert_eq!(waiting_quotes(&app), 1);
    assert!(app.h.by_key(QUOTE_BUTTON_KEY).is_none());
    assert!(app.h.focused().is_some_and(|key| key.ends_with(COMPOSER_INPUT_KEY)));

    app.type_text("Is that all?");
    app.press("Enter");
    let sent = quoted("assistant", E2E_ASSISTANT_RESPONSE, "Is that all?");
    let at_the_model = aiden_json::to_string(&Value::from(sent.as_str()));
    app.wait_until("the message at the model", |a| {
        a.provider.requests().iter().any(|request| aiden_json::to_string(&request.body).contains(&at_the_model))
    });
    app.wait_until("the reply to end", |a| a.state().turns.live.is_empty());
    assert_eq!((last_prompt(&app, &chat), waiting_quotes(&app)), (sent, 0));

    let card = format!("Inspect quote from Assistant reply: {E2E_ASSISTANT_RESPONSE}");
    for reopened in [false, true] {
        if reopened {
            app.click_button("New Agent");
            app.wait_until("the chat to close", |a| a.role("button", &card).is_none());
            let chat_id = chat.clone();
            app.h.update(|s, _| s.navigate(Route::Chat { chat_id }));
            app.pump();
        }
        assert!(app.has_text("Is that all?"), "reopened: {reopened}");
        assert!(!app.has_text_containing("quoted-excerpts"), "reopened: {reopened}");
        assert!(app.role("button", &card).is_some(), "reopened: {reopened}");
    }

    let copies = app.all("button").into_iter().filter(|b| b.name() == Some("Copy message")).collect::<Vec<_>>();
    let bubble = copies.iter().rfind(|b| b.info.path.contains("-user/")).expect("the prompt's Copy");
    app.h.click_node(bubble);
    app.pump();
    assert_eq!(clipboard.text().as_deref().map(String::as_str), Some("Is that all?"));

    app.click_button(&card);
    app.click_button("Copy quoted text");
    assert_eq!(clipboard.text().as_deref().map(String::as_str), Some(E2E_ASSISTANT_RESPONSE));
    app.press("Escape");
    app.wait_until("the card to close", |a| a.role("button", "Copied quoted text").is_none());
}

/// rust-only: Escape hides the button, a new selection shows it, and the message's menu has it too
#[test]
fn escape_hides_the_quote_button_and_the_message_menu_quotes_too() {
    let (mut app, _) = answered();
    select(&mut app, E2E_ASSISTANT_RESPONSE);
    assert!(app.role("button", "Quote").is_some());
    app.press("Escape");
    app.pump();
    assert!(app.role("button", "Quote").is_none());

    select(&mut app, PROMPT);
    assert!(app.role("button", "Quote").is_some());
    let [x, y, w, h] = line(&app, PROMPT);
    app.h.rt.secondary_down(x + w / 2.0, y + h / 2.0);
    app.h.rt.secondary_up(x + w / 2.0, y + h / 2.0);
    app.pump();
    assert!(app.role("menuitem", "Copy").is_some());
    app.click_role("menuitem", "Quote");
    assert_eq!(waiting_quotes(&app), 1);

    app.type_text("Shorter");
    app.press("Enter");
    app.wait_until("the card", |a| a.role("button", &format!("Inspect quote from Your message: {PROMPT}")).is_some());
    app.wait_until("the reply to end", |a| a.state().turns.live.is_empty());
}

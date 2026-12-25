//! Unsent words survive a quit and a crash (`renderer/lib/composer-draft-store.ts`).

use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, Options, read_optional_json};
use aiden_json::Value;

use super::{draft, started};

/// The words saved on disk for each chat.
fn saved(app: &AppHarness) -> Vec<String> {
    let state = read_optional_json(&app.paths().user_data.join("rust-ui-state.json"));
    let drafts = state.as_ref().and_then(|s| s.get(aiden_desktop::composer::drafts::SAVED_KEY)?.as_object());
    drafts
        .into_iter()
        .flatten()
        .filter_map(|(_, draft)| draft.get("text").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

fn write(app: &mut AppHarness, text: &str) {
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text(text);
    app.pump();
}

#[test]
fn a_chats_unsent_words_come_back_after_a_quit() {
    let mut app = started();
    let chat = app.state().open_chat_id().map(str::to_owned).expect("the chat is open");
    write(&mut app, "ask about trains");
    // Quitting does not wait for the pause that normally saves them.
    let mut app = app.relaunch();
    app.with_app(|s| s.navigate(aiden_shell_core::route::Route::Chat { chat_id: chat }));
    app.pump();
    assert_eq!(draft(&app), "ask about trains");
}

#[test]
fn words_saved_after_a_pause_survive_a_crash() {
    let mut app = started();
    let chat = app.state().open_chat_id().map(str::to_owned).expect("the chat is open");
    write(&mut app, "ask about ferries");
    assert!(saved(&app).is_empty(), "typing does not write to disk");
    app.advance_clock(400);
    app.wait_until("a pause saves the words", |a| saved(a) == ["ask about ferries"]);
    let mut app = app.relaunch_after_crash(|_| {});
    app.with_app(|s| s.navigate(aiden_shell_core::route::Route::Chat { chat_id: chat }));
    app.pump();
    assert_eq!(draft(&app), "ask about ferries");
}

#[test]
fn sending_or_clearing_takes_the_words_off_the_disk() {
    let mut app = started();
    write(&mut app, "first");
    app.advance_clock(400);
    app.wait_until("saved", |a| !saved(a).is_empty());
    app.press("Enter");
    app.wait_until("a sent message is no draft", |a| saved(a).is_empty());
}

#[test]
fn a_new_chats_words_come_back_too() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Draft Words"));
    app.finish_lm_studio_onboarding();
    write(&mut app, "plan the garden");
    let app = app.relaunch();
    assert_eq!(draft(&app), "plan the garden");
}

#[test]
fn a_deleted_chats_words_are_gone_after_a_relaunch() {
    let mut app = started();
    write(&mut app, "never mind");
    app.advance_clock(400);
    app.wait_until("saved", |a| !saved(a).is_empty());
    app.h.update(|s, tx| assert!(aiden_desktop::commands::run(s, aiden_keymap::CommandId::ChatDelete, tx)));
    app.pump();
    app.click_button("Delete");
    app.wait_until("the words leave the disk with the chat", |a| saved(a).is_empty());
}

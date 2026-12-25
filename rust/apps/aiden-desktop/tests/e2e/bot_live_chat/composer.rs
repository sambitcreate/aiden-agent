//! What a Bot's message box shares with every chat's: "Send behavior while busy" and ↑ for the
//! messages already sent (`bot-chat-pane.tsx` mounts the shared `Composer`).

use aiden_e2e::E2E_ASSISTANT_RESPONSE;
use aiden_feature_composer::{HISTORY_LIST_KEY, HISTORY_REPLY_KEY};

use super::*;
use crate::chat_message_queue::steer_by_default;

const BOX: &str = "bcp-composer";

fn idle(a: &AppHarness) -> bool {
    let pane = &a.state().bots_ui.chat_pane;
    !pane.entries().is_empty() && !pane.is_running()
}

fn boxed(a: &AppHarness) -> String {
    let ui = &a.state().bots_ui;
    assert_eq!(ui.chat_edits.composer.text, ui.chat_pane.draft, "the box shows what a send would take");
    ui.chat_pane.draft.clone()
}

fn asked(app: &mut AppHarness, text: &str) {
    app.fill(BOX, text);
    app.press("Enter");
    app.wait_until("the reply", |a| {
        let pane = &a.state().bots_ui.chat_pane;
        !pane.is_running() && pane.pending_sends.is_empty() && a.has_text_containing(text)
    });
}

fn sent_messages(a: &AppHarness) -> usize {
    use aiden_feature_bots_pages::turns::BotTranscriptEntry;
    let entries = a.state().bots_ui.chat_pane.entries();
    entries.iter().filter(|entry| matches!(entry, BotTranscriptEntry::User { .. })).count()
}

/// rust-only (renderer/main/bots/bot-chat-pane.tsx:1864 mounts `Composer`, whose busy mode starts
/// from the setting at renderer/components/composer.tsx:656). A Bot's message is bound to its own
/// model choice and can't join the running turn, so it goes next: Electron refuses it
/// (main/services/bot-runtime/bot-session-service.ts:1327) and an earlier build failed the reply.
#[test]
fn a_message_to_a_working_bot_follows_the_send_behavior_setting() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Bot Busy Send E2E"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    steer_by_default(&mut app);
    create_bot(&mut app, "Meal Planner");
    app.wait_until("the self-intro finished", idle);

    app.provider.hold_completions();
    app.fill(BOX, QUESTION);
    app.press("Enter");
    app.wait_until("the Bot works", |a| a.state().bots_ui.chat_pane.is_running());
    app.wait_until("the Steer button", |a| a.button("Steer response").is_some());
    app.fill(BOX, "Without garlic.");
    app.press("Enter");
    app.wait_until("the guidance left the box", |a| boxed(a).is_empty());

    // The menu's choice lasts for this reply only.
    app.click_button("Choose message action");
    app.click_role("menuitemradio", "Queue Run after this response");
    app.wait_until("the Queue button", |a| a.button("Queue message").is_some());
    app.provider.release_completions();
    app.wait_until("the reply finished", idle);
    app.wait_until("the setting is back", |a| {
        a.state().bots_ui.chat_pane.busy_mode() == aiden_feature_bots_pages::chat_pane::BusySendMode::Steer
    });
    assert!(!app.has_text_containing("couldn't finish that reply"), "the guidance doesn't fail the reply");
    app.wait_until("the model was told", |a| completion_bodies(a).iter().any(|body| body.contains("Without garlic.")));
}

/// rust-only (renderer/main/bots/bot-chat-pane.tsx:617 and 1877 `historyEntries`, keys at
/// renderer/components/composer.tsx:3328): ↑ in an empty box recalls what was sent to this Bot.
#[test]
fn up_in_an_empty_bot_message_box_recalls_the_messages_sent_to_that_bot() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Bot History E2E"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    create_bot(&mut app, "Meal Planner");
    app.wait_until("the self-intro finished", idle);

    app.h.focus(BOX);
    app.press("ArrowUp");
    assert!(app.role("listbox", "Message history").is_none(), "nothing was sent yet; the hidden intro is no message");

    asked(&mut app, "What should I cook tonight?");
    asked(&mut app, "/pause is a word here, not a command");
    assert_eq!(sent_messages(&app), 2);

    app.h.focus(BOX);
    app.press("ArrowUp");
    app.wait_until("the history", |a| a.role("listbox", "Message history").is_some());
    assert_eq!(boxed(&app), "/pause is a word here, not a command");
    assert!(app.h.by_key("bot-composer-slash-palette").is_none(), "a recalled message is no command");
    let footer = app.h.by_key(HISTORY_REPLY_KEY).expect("the reply it got").info.path;
    let shown = app.h.elements().into_iter().filter(|e| e.path.starts_with(&footer)).filter_map(|e| e.text);
    assert!(shown.into_iter().any(|text| text.contains(E2E_ASSISTANT_RESPONSE)));
    let list = app.h.by_key(HISTORY_LIST_KEY).expect("the list");
    let card = app.h.by_key("bcp-composer-card").expect("the composer");
    assert!(list.info.rect[1] + list.info.rect[3] <= card.info.rect[1], "the list opens above the composer");

    app.press("ArrowUp");
    assert_eq!(boxed(&app), "What should I cook tonight?");
    app.press("ArrowDown");
    app.press("ArrowDown");
    assert_eq!(boxed(&app), "", "↓ past the newest gives the empty draft back");
    assert!(app.role("listbox", "Message history").is_none());

    // Return keeps the message in the box; only the next Return sends it.
    app.press("ArrowUp");
    app.press("ArrowUp");
    app.press("Enter");
    assert_eq!(boxed(&app), "What should I cook tonight?");
    assert!(app.role("listbox", "Message history").is_none());
    assert_eq!(sent_messages(&app), 2, "choosing a message does not send it");
    app.press("ArrowUp");
    assert_eq!(boxed(&app), "What should I cook tonight?", "a box with words in it keeps them");
    assert!(app.role("listbox", "Message history").is_none());

    // A row picks its message; Escape puts the draft back and leaves a running reply alone.
    app.provider.hold_completions();
    app.press("Enter");
    app.wait_until("the Bot works", |a| a.state().bots_ui.chat_pane.is_running() && boxed(a).is_empty());
    app.press("ArrowUp");
    app.wait_until("the history again", |a| a.role("listbox", "Message history").is_some());
    app.press("Escape");
    assert_eq!(boxed(&app), "");
    assert!(app.state().bots_ui.chat_pane.is_running() && !app.state().bots_ui.chat_pane.stopping_requested);
    app.press("ArrowUp");
    let row = app.starting_with("option", "/pause is a word").expect("a sent message");
    app.h.click_node(&row);
    app.pump();
    assert_eq!(boxed(&app), "/pause is a word here, not a command");
    assert!(app.role("listbox", "Message history").is_none());
    app.provider.release_completions();
    app.wait_until("the reply finished", idle);
}

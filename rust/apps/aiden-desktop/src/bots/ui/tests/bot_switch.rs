//! What an open panel shows when another Bot is opened.

use super::*;

fn failed_routine(bot_id: &str) -> BotScheduledRoutine {
    serde_json::from_value(serde_json::json!({
        "id": "routine-1", "botId": bot_id, "name": "Morning review", "prompt": "Review.",
        "timezone": "UTC", "label": "Every day", "enabled": true, "updatedAt": 1,
        "lastResult": "error", "lastError": "The private feed failed",
    }))
    .expect("a routine")
}

fn failed_wake_up(bot_id: &str) -> BotWakeUpRoutine {
    serde_json::from_value(serde_json::json!({
        "id": "wake-1", "botId": bot_id, "name": "Wake-up", "prompt": "Check the oven.", "enabled": true,
        "updatedAt": 1, "lastResult": "error", "lastError": "The oven is private",
    }))
    .expect("a wake-up")
}

/// No routine host runs here, so the second Bot's list can't be read.
#[test]
fn a_bot_whose_list_cannot_be_read_never_shows_the_last_bots_routines() {
    let (_dir, app) = test_app();
    let other = aiden_bots::types::BotCreateInput::new("Editor", "Edits");
    app.services.bots.runtime.bot_store.create_with_id("bot-other", &other).expect("second bot");
    let mut h = Harness::mount(
        app,
        |s, cx| {
            let path = s.route().path();
            route_view(s, cx, &path)
        },
        (1280.0, 2000.0),
        true,
    );
    h.update(|s, _| {
        s.open_bot_route("bot-ui-test");
        s.bots_ui.panel_tab = "routines".to_owned();
        crate::bots::side_panel::mark_read(s, BotPanelPart::Routines);
        s.bots_ui.routines = vec![failed_routine("bot-ui-test")];
        s.bots_ui.wake_ups = vec![failed_wake_up("bot-ui-test")];
        s.bots_ui.cancelled_wake_ups.insert("wake-2".to_owned());
        s.sync();
    });
    h.settle();
    assert!(h.by_role("button", "Fix Morning review with Aiden").is_some());
    assert!(h.by_role("button", "Fix Wake-up with Aiden").is_some());

    h.update(|s, _| {
        s.open_bot_route("bot-other");
        assert!(!s.bots_ui.routines_load_error, "the other Bot's list has not been read yet");
    });
    h.settle();
    assert!(h.state().bots_ui.panel_open);
    assert!(h.by_role("button", "Fix Morning review with Aiden").is_none());
    assert!(h.by_role("button", "Fix Wake-up with Aiden").is_none());
    assert!(h.state().bots_ui.cancelled_wake_ups.is_empty());

    // The open tab is read for the Bot that is open now, and says so when that fails.
    wait_until(&mut h, "the failed read", |h| h.by_key("bot-routines-load-error").is_some());
    assert!(h.by_key("bot-routines-try-checkin").is_none(), "not a Bot without routines");
}

/// rust-only (`settleComposerSubmission` at renderer/lib/composer-draft-store.ts): a message refused
/// after the person opened another Bot is back in its own Bot's box, before what was typed since.
#[test]
fn a_message_refused_after_the_person_left_waits_in_its_own_bots_box() {
    let (_dir, mut h) = super::bot_composer::opened();
    let other = aiden_bots::types::BotCreateInput::new("Editor", "Edits");
    h.state().services.bots.runtime.bot_store.create_with_id("bot-other", &other).expect("second bot");
    h.type_text("A long message");
    h.press("Enter");
    h.settle();
    let request_id = h.state().bots_ui.chat_pane.pending_sends[0].request_id.clone();
    let open = |h: &mut Harness<App>, bot_id: &str| {
        h.update(|s, _| {
            s.open_bot_route(bot_id);
            s.sync();
        });
        h.settle();
    };
    open(&mut h, "bot-other");
    assert_eq!(h.state().bots_ui.chat_edits.composer.text, "");
    h.update(|s, tx| {
        s.services.bots.live.report(crate::bots::live::BotUiOutcome::Send {
            bot_id: "bot-ui-test".to_owned(),
            request_id: Some(request_id),
            result: Err("The spending limit is reached.".to_owned()),
        });
        crate::app::poll(s, 0.0, tx);
    });
    h.settle();
    assert_eq!(h.state().bots_ui.chat_edits.composer.text, "", "not in the other Bot's box");
    open(&mut h, "bot-ui-test");
    assert_eq!(h.state().bots_ui.chat_edits.composer.text, "A long message");
    assert!(h.state().bots_ui.chat_pane.pending_sends.is_empty());
}

/// What the person had not saved of a Bot goes with it (`bot-chat-route.tsx:7`, `key={botId}`).
#[test]
fn a_deleted_bots_draft_and_editor_never_reach_the_next_bot() {
    let (_dir, mut app) = test_app();
    let other = aiden_bots::types::BotCreateInput::new("Editor", "Edits");
    app.services.bots.runtime.bot_store.create_with_id("bot-other", &other).expect("second bot");
    app.open_bot_route("bot-ui-test");
    app.bots_ui.advanced.draft.name = Some("Ada".to_owned());
    let blank = RoutineEditorDraft::blank("UTC".to_owned(), local_today(&app));
    app.bots_ui.routine_editor = Some(blank);
    app.bots_ui.delete_confirm =
        Some(BotDeleteConfirm { bot_id: "bot-ui-test".to_owned(), bot_name: "Planner".to_owned(), busy: false });
    let mut h = Harness::mount(app, |s, cx| route_view(s, cx, &s.route().path()), (1280.0, 800.0), true);
    h.update(|s, _| confirm_delete_bot(s));
    wait_for(&mut h, "the Bot is deleted", |s| s.bots_ui.delete_confirm.is_none());
    assert!(h.state().services.bots.get_bot("bot-ui-test").expect("the Bots").is_none(), "deleted");

    h.update(|s, _| s.open_bot_route("bot-other"));
    let app = h.state();
    assert_eq!(app.bots_ui.advanced.draft.name, None);
    assert!(app.bots_ui.routine_editor.is_none());
    assert_eq!(app.services.bots.get_bot("bot-other").expect("the Bots").expect("the Bot").name, "Editor");
}

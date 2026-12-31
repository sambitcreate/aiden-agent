//! port-of: tests/e2e/bots-sidebar-panel.spec.ts
//!
//! The Bots page lists only Bots, opens the latest one, and its panel shows a file it made without
//! touching the workspace panel. Driven over the real desktop [`AppHarness`] and the mounted
//! `/bots` sidebar and `/bots/<id>` chat pane, with the Bot identities created through the real
//! desktop `DesktopBots` application service, the transcript written as real durable session
//! entries and projected through `SessionBotLiveProjection` -> `BotLiveFeed` -> the chat pane, and
//! the Environment panel through the real `EnvironmentUi` state machine.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use)]

use aiden_bot_runtime::bot_questions::{BotQuestionAnswerOutcome, BotQuestionRequest};
use aiden_bot_runtime::durable_harness::{ASSISTANT_ENTRY_KIND, TOOL_RESULT_ENTRY_KIND, USER_ENTRY_KIND};
use aiden_bots::application_service::CreateBotApplicationInput;
use aiden_bots::capability::state_checkpoint::BOT_CAPABILITY_STATE_HEAD_FILE;
use aiden_bots::types::BotCreateInput;
use aiden_composer_core::ask_user_question::{AskUserQuestion, AskUserQuestionOption};
use aiden_desktop::bots::side_panel::PANEL_KEY as BOT_PANEL_KEY;
use aiden_desktop::bots::ui::BOT_PANEL_RESIZE_KEY;
use aiden_desktop::environment_ui::{ENVIRONMENT_TABS_STORAGE_KEY, EnvironmentTab};
use aiden_e2e::{AppHarness, Options, read_json};
use aiden_feature_bots::bot_sidebar::row_key;
use aiden_feature_bots_pages::chat_pane::{BotChatEffect, BotChatPaneAction};
use aiden_keymap::CommandId;
use aiden_shell::top_bar::ENVIRONMENT_TOGGLE_KEY;
use aiden_shell_core::route::Route;
use serde_json::json;

use crate::workspace_panel::divider_edge::probe_divider_edge;

const PLANNER_AT: i64 = 9_000_000_000_000;
const INBOX_WAIT_ID: &str = "2a9b8c7d-6e5f-4a3b-9c2d-1e0f9a8b7c6d";

fn assert_no_real_keychain_checkpoint(app: &AppHarness) {
    let head = app.state().services.bots.runtime.profile_dir.join("bot-service").join(BOT_CAPABILITY_STATE_HEAD_FILE);
    assert!(!head.exists(), "an e2e profile must never touch the real Keychain");
}

/// The panel's open tabs, and every saved tab list (each chat or folder saves its own).
fn workspace_tabs(app: &AppHarness) -> (Vec<EnvironmentTab>, Vec<(String, String)>) {
    let value = read_json(&app.paths().user_data.join("rust-ui-state.json"));
    let saved = value.as_object().into_iter().flatten();
    let saved = saved
        .filter(|(key, _)| key.starts_with(ENVIRONMENT_TABS_STORAGE_KEY))
        .map(|(key, tabs)| (key.to_string(), tabs.as_str().unwrap_or_default().to_owned()))
        .collect();
    (app.state().environment_ui.open_tabs.clone(), saved)
}

fn toggle_environment_command(app: &mut AppHarness) {
    app.h.update(|s, tx| {
        assert!(aiden_desktop::commands::run(s, CommandId::EnvironmentToggle, tx), "environment.toggle command runs");
    });
    app.pump();
}

fn has_text_under_key(app: &AppHarness, key: &str, text: &str) -> bool {
    let Some(root) = app.h.by_key(key) else { return false };
    let prefix = format!("{}/", root.info.path);
    app.h
        .elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting && (e.path == root.info.path || e.path.starts_with(&prefix)))
        .any(|e| e.text.as_deref() == Some(text) || e.label.as_deref() == Some(text))
}

fn create_app_bot(app: &AppHarness, id: &str, name: &str, description: &str, instructions: &str) {
    app.state().services.bots.runtime.app_service.initialize().expect("initialize Bot application service");
    app.state()
        .services
        .bots
        .runtime
        .app_service
        .create_bot(CreateBotApplicationInput {
            audience_id: "desktop:local".to_owned(),
            bot_id: Some(id.to_owned()),
            bot: BotCreateInput::new(name, instructions).description(description),
            access: None,
            grant_full_web_search: false,
            preset_id: None,
            source: Some("e2e".to_owned()),
        })
        .unwrap_or_else(|error| panic!("create Bot {id}: {error}"));
}

pub(crate) fn append_planner_transcript(app: &AppHarness, bot_id: &str) {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    let sessions = app.state().services.bots.runtime.sessions.clone();
    rt.block_on(async move {
        let conversation = sessions.conversation(bot_id).await.expect("open Planner durable conversation");
        conversation
            .append_entry(
                USER_ENTRY_KIND,
                None,
                vec![json!({
                    "role": "user",
                    "content": [{ "type": "text", "text": "Plan dinners" }],
                    "timestamp": PLANNER_AT + 1,
                })],
            )
            .expect("append user entry");
        conversation
            .append_entry(
                ASSISTANT_ENTRY_KIND,
                None,
                vec![json!({
                    "role": "assistant",
                    "content": [{
                        "type": "toolCall",
                        "id": "call-write-groceries",
                        "name": "write_file",
                        "arguments": { "path": "lists/groceries.md", "content": "eggs\nmilk" },
                    }],
                    "stopReason": "toolUse",
                    "timestamp": PLANNER_AT + 2,
                })],
            )
            .expect("append write_file call");
        conversation
            .append_entry(
                TOOL_RESULT_ENTRY_KIND,
                None,
                vec![json!({
                    "role": "toolResult",
                    "toolCallId": "call-write-groceries",
                    "toolName": "write_file",
                    "isError": false,
                    "content": [{ "type": "text", "text": "Wrote lists/groceries.md" }],
                    "details": {
                        "producedFile": {
                            "relativePath": "lists/groceries.md",
                            "operation": "written",
                            "bytes": 9,
                        },
                    },
                    "timestamp": PLANNER_AT + 3,
                })],
            )
            .expect("append write_file result");
        conversation
            .append_entry(
                ASSISTANT_ENTRY_KIND,
                None,
                vec![json!({
                    "role": "assistant",
                    "content": [{ "type": "text", "text": "Here’s your week." }],
                    "stopReason": "stop",
                    "timestamp": PLANNER_AT + 4,
                })],
            )
            .expect("append assistant answer");
    });
}

/// ts: the Bots page lists only Bots, opens the latest one, and its panel shows a file it made without touching the workspace panel
#[test]
fn the_bots_page_lists_only_bots_opens_the_latest_one_and_its_panel_shows_a_file_it_made_without_touching_the_workspace_panel()
 {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();

    // The Environment panel is open before entering Bots.
    app.click_key(ENVIRONMENT_TOGGLE_KEY);
    app.wait_until("Environment work surface", |a| a.role("complementary", "Environment work surface").is_some());
    assert!(app.state().environment_ui.tools_open);
    let open_tabs_before = workspace_tabs(&app);

    // Two real Bot identities in the desktop application service, with Planner's durable transcript
    // carrying a real write_file result that the live projection turns into the file chip.
    create_app_bot(&app, "bot-planner", "Planner", "Plans meals", "Plan trips.");
    create_app_bot(&app, "bot-inbox", "Inbox Helper", "Email", "Email.");
    append_planner_transcript(&app, "bot-planner");

    app.click_role("button", "Bots");
    app.wait_until("both Bots with their real last lines", |a| {
        a.starting_with("button", "Planner").is_some()
            && a.starting_with("button", "Inbox Helper").is_some()
            && has_text_under_key(a, "row-line-row-bot-planner", "Here’s your week.")
    });

    // Only Bots are listed, newest activity first.
    assert!(app.role("navigation", "Bots").is_some(), "Bot sidebar navigation is mounted");
    assert!(app.starting_with("button", "Planner").is_some(), "Planner row visible");
    assert!(app.starting_with("button", "Inbox Helper").is_some(), "Inbox Helper row visible");
    let rows = app.state().bots_ui.sidebar.rows();
    assert_eq!(rows.len(), 2, "only Bots appear in the Bots sidebar");
    assert_eq!(rows[0].bot.id, "bot-planner", "the latest-updated Bot leads the list");
    assert_eq!(rows[1].bot.id, "bot-inbox");

    // The workspace panel keeps its state while a Bots page is showing, but is not presented.
    assert!(app.state().environment_ui.tools_open, "Environment panel state stays open");
    assert!(
        app.role("complementary", "Environment work surface").is_none(),
        "Environment work surface is out of reach while a Bots page shows"
    );
    assert_eq!(workspace_tabs(&app), open_tabs_before, "open workspace tabs are untouched");

    // A question from a Bot reaches its row through the notification sync (`bots:attention`).
    let questions = app.state().services.bots.runtime.questions.clone();
    let pending_question = questions.request(BotQuestionRequest {
        bot_id: "bot-inbox".to_owned(),
        wait_id: INBOX_WAIT_ID.to_owned(),
        tool_call_id: "call-inbox".to_owned(),
        questions: vec![AskUserQuestion {
            question: "Should I reply to the invoice email?".to_owned(),
            header: "Inbox".to_owned(),
            multi_select: false,
            options: vec![
                AskUserQuestionOption { label: "Reply".to_owned(), description: "Draft the reply.".to_owned() },
                AskUserQuestionOption { label: "Later".to_owned(), description: "Leave it for now.".to_owned() },
            ],
        }],
        signal: None,
    });
    app.wait_until("Inbox Helper's row shows the Needs you badge", |a| {
        has_text_under_key(a, "row-line-row-bot-inbox", "Needs you")
    });

    // Opening the leading Bot selects it in the sidebar and mounts its chat.
    assert!(app.h.by_key(&row_key("bot-planner")).is_some(), "Planner row button is rendered");
    app.click_key(&row_key("bot-planner"));
    app.wait_until("Planner chat projects its durable transcript and file chip", |a| {
        let pane = &a.state().bots_ui.chat_pane;
        a.role("textbox", "Message Planner").is_some()
            && a.role("button", "Open groceries.md").is_some()
            && a.has_text("Plan dinners")
            && a.has_text("Here’s your week.")
            && pane.snapshot().is_some_and(|shown| a.state().bots_ui.live_epochs.contains(&shown.epoch))
    });

    // Opening the file asks for the Bot panel's Library with that path.
    let mut effects = Vec::new();
    app.h.update(|s, _| {
        effects = s
            .bots_ui
            .chat_pane
            .dispatch(BotChatPaneAction::OpenFile { path: "lists/groceries.md".to_owned() }, &mut s.bots_ui.chat_edits);
        s.sync();
    });
    app.pump();
    assert_eq!(
        effects,
        vec![BotChatEffect::OpenBotPanel {
            tab: "files".to_owned(),
            bot_id: "bot-planner".to_owned(),
            path: Some("lists/groceries.md".to_owned()),
        }]
    );
    app.click_role("button", "Open groceries.md");
    app.wait_until("Bot panel opens on files for the file chip", |a| {
        a.state().bots_ui.panel_open && a.state().bots_ui.panel_tab == "files"
    });

    // `environment.toggle` closes and reopens the panel without touching the saved workspace tabs.
    // It is the Bot panel's here (`tests/e2e/bots-sidebar-panel.spec.ts:150-153`).
    toggle_environment_command(&mut app);
    assert!(app.role("complementary", "Bot panel").is_none());
    toggle_environment_command(&mut app);
    assert!(app.role("complementary", "Bot panel").is_some());
    // Its divider takes a press down its whole height, beside the header too.
    app.h.settle();
    let edge = probe_divider_edge(&app, BOT_PANEL_KEY, BOT_PANEL_RESIZE_KEY);
    assert!(edge.misses.is_empty() && edge.narrowest_row >= 4, "{edge:?}");
    assert!(app.state().environment_ui.tools_open, "the workspace panel stays as it was");
    assert_eq!(workspace_tabs(&app), open_tabs_before);

    // Back to Aiden restores the main page with the workspace panel open and the tabs preserved.
    app.h.update(|s, _| {
        s.navigate(Route::NotFound { pathname: "/bots".to_owned() });
        s.sync();
    });
    app.pump();
    app.click_key("bots-back");
    app.wait_until("the main page restores Primary and the workspace panel", |a| {
        a.role("navigation", "Primary").is_some() && a.role("complementary", "Environment work surface").is_some()
    });
    assert_eq!(workspace_tabs(&app), open_tabs_before, "workspace tabs stayed untouched");

    // Settle the inbox question wait cleanly before the app shuts down.
    let cancelled = aiden_json::json!({
        "version": 1,
        "promptId": INBOX_WAIT_ID,
        "cancelled": true,
        "answers": [],
    });
    let settled = questions.answer("bot-inbox", INBOX_WAIT_ID, &cancelled);
    assert_eq!(settled, BotQuestionAnswerOutcome::Answered);
    drop(pending_question);
    assert_no_real_keychain_checkpoint(&app);
}

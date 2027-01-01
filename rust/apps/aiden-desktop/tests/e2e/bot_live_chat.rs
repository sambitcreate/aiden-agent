//! A Bot chat end to end through the real runtime: nothing here injects a snapshot.

mod approval_keys_under_layers;
mod bot_settings;
mod browser_actions;
mod composer;
#[cfg(target_os = "macos")]
mod computer_use;
mod connectors;
mod folder_answer_ends;
mod folder_answers;
mod formulas;
mod hooks;
mod key_change;
mod keyring;
mod limits;
mod limits_of_tools;
mod long_chats;
mod look;
mod message_box;
pub(crate) mod outside_content;
mod own_folder;
mod own_routine;
pub(crate) mod pause_and_stop;
mod peer_dismiss;
mod peer_open_work;
mod person_answers;
mod plans;
mod routine_reports;
mod self_readout;
mod settings_links;
mod settings_reads;
mod spent_once;
mod tries_again;
mod unknown_cost;

pub(crate) use outside_content::saved_inputs;

use std::fs;

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::Value;

/// Writes `<AIDEN_SNAP_DIR>/<name>.png` when a review sets that folder.
fn snap(app: &mut AppHarness, name: &str) {
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        drop(fs::create_dir_all(&dir));
        app.h.settle();
        app.h.snap_to(std::path::Path::new(&dir).join(format!("{name}.png"))).expect("write the screenshot");
    }
}

const QUESTION: &str = "What should I cook tonight?";
const ANSWER: &str = "Lemon chicken with rice.";

pub(crate) fn create_bot(app: &mut AppHarness, name: &str) -> String {
    if app.role("navigation", "Bots").is_none() {
        app.click_role("button", "Bots");
    }
    app.wait_until("Bots navigation", |a| a.role("navigation", "Bots").is_some());
    app.click_role("button", "Create");
    app.wait_until("New bot menuitem", |a| a.role("menuitem", "New bot").is_some());
    app.click_role("menuitem", "New bot");
    app.wait_until("New bot dialog", |a| a.role("dialog", "New bot").is_some());
    let name_key = app.role("textbox", "Name your Bot").and_then(|n| n.info.key.clone()).expect("name textbox");
    app.fill(&name_key, name);
    app.press("Enter");
    let name = name.to_owned();
    app.wait_until("the Bot's chat opens", |a| {
        a.state().bots_ui.chat_pane.bot_found && a.state().bots_ui.chat_pane.bot_name == name
    });
    app.state().bots_ui.active_bot_id.clone().expect("active Bot")
}

fn completion_bodies(app: &AppHarness) -> Vec<String> {
    app.provider
        .requests()
        .iter()
        .filter(|request| request.url.ends_with("/chat/completions"))
        .map(|request| format!("{:?}", request.body))
        .collect()
}

#[test]
fn a_message_to_a_bot_reaches_its_model_and_the_reply_survives_a_restart() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Bot Live Chat E2E"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    let arguments = aiden_json::json!({
        "target": "user",
        "operations": [{ "action": "add", "content": "Cooks on weeknights." }],
    });
    let Value::Object(arguments) = arguments else { unreachable!("an object literal") };
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: QUESTION.to_owned(),
            calls: vec![ScriptedCall { name: "bot_memory".to_owned(), arguments }],
            final_text: ANSWER.to_owned(),
        })
        .expect("scripted reply");

    let bot_id = create_bot(&mut app, "Meal Planner");
    // The new Bot introduces itself; its hidden prompt never shows as the person's message.
    app.wait_until("the self-intro finished", |a| {
        let pane = &a.state().bots_ui.chat_pane;
        !pane.entries().is_empty() && !pane.is_running()
    });
    assert!(!app.has_text_containing("Introduce yourself to me for the first time"));

    app.fill("bcp-composer", QUESTION);
    app.press("Enter");
    app.wait_until("the Bot's reply shows", |a| {
        a.has_text_containing(ANSWER) && !a.state().bots_ui.chat_pane.is_running()
    });
    assert!(app.has_text_containing(QUESTION), "the sent message stays in the chat");
    assert!(app.state().bots_ui.chat_pane.draft.is_empty(), "the composer is empty after the send");
    let asked = completion_bodies(&app).into_iter().find(|body| body.contains(QUESTION)).expect("the model was asked");
    assert!(asked.contains("Meal Planner"), "the request carries who the Bot is: {asked}");
    let played = scenario.state();
    assert_eq!(played.error, None, "{played:?}");
    assert_eq!(played.issued_tool_names, ["bot_memory"], "the Bot was offered its memory");
    let memory = app.state().services.bots.runtime.memory.view(&bot_id).expect("memory");
    let notes: Vec<&str> = memory.user.entries.iter().map(|entry| entry.text.as_str()).collect();
    assert_eq!(notes, ["Cooks on weeknights."], "the note was saved");

    // A rollback checkpoint writes this file beside its Keychain entry; a test profile keeps neither.
    let service_dir = app.state().services.bots.runtime.profile_dir.join("bot-service");
    assert!(service_dir.is_dir());
    let head = service_dir.join(aiden_bots::capability::state_checkpoint::BOT_CAPABILITY_STATE_HEAD_FILE);
    assert!(!head.exists(), "an e2e profile must never use the real Keychain");

    let mut app = app.relaunch();
    app.h.update(|s, _| s.open_bot_route(&bot_id));
    app.wait_until("the conversation is back after a restart", |a| {
        a.has_text_containing(QUESTION) && a.has_text_containing(ANSWER)
    });
}

#[test]
fn aiden_opens_when_another_window_holds_the_bots_and_the_chat_says_so() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Bot Lock E2E"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    let bot_id = create_bot(&mut app, "Ada");
    app.wait_until("the self-intro finished", |a| !a.state().bots_ui.chat_pane.entries().is_empty());

    let held = std::cell::RefCell::new(None);
    let mut app = app.relaunch_with(|profile| {
        let path = profile.paths.user_data.join("bots").join(aiden_bot_runtime::profile_lock::BOT_PROFILE_GUARD_FILE);
        let lock = fs::OpenOptions::new().create(true).truncate(false).write(true).open(path).expect("lock file");
        lock.try_lock().expect("the closed app released its Bots");
        *held.borrow_mut() = Some(lock);
    });
    app.h.update(|s, _| s.open_bot_route(&bot_id));
    app.wait_until("the chat says it didn’t open", |a| a.has_text("This chat didn’t open"));

    // Once the other window closes its Bots, Try again opens the chat.
    drop(held);
    // A process another test starts can keep the lock a moment longer, so press it until it opens.
    for _ in 0..5 {
        app.click_button("Try again");
        if app.try_wait_until(2_000, &|a: &AppHarness| !a.state().bots_ui.chat_pane.entries().is_empty()) {
            break;
        }
    }
    app.wait_until("the conversation opens", |a| !a.state().bots_ui.chat_pane.entries().is_empty());
}

/// A refused key costs nothing, so the Bot says what is wrong and answers again once it works.
#[test]
fn a_rejected_provider_sign_in_shows_its_card_and_leaves_the_bot_usable() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Bot Provider Error E2E"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    let bot_id = create_bot(&mut app, "Meal Planner");
    app.wait_until("the self-intro finished", |a| {
        let pane = &a.state().bots_ui.chat_pane;
        !pane.entries().is_empty() && !pane.is_running()
    });

    app.provider.fail_completions(QUESTION, 1, 401).expect("scripted refusal");
    app.fill("bcp-composer", QUESTION);
    app.press("Enter");
    app.wait_until("the sign-in card", |a| {
        a.has_text("Provider sign-in or API key failed") && a.button("Open Providers").is_some()
    });
    let blocked = app.state().services.bots.runtime.sessions.blocked(&bot_id);
    assert!(blocked.is_none(), "a refused request has a known cost of nothing: {blocked:?}");
    assert!(app.button("Resume").is_none(), "nothing is left to resume");

    let again = "Try once more, please.";
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: again.to_owned(),
            calls: Vec::new(),
            final_text: ANSWER.to_owned(),
        })
        .expect("scripted reply");
    app.fill("bcp-composer", again);
    app.press("Enter");
    app.wait_until("the next message is answered", |a| {
        a.has_text_containing(ANSWER) && !a.state().bots_ui.chat_pane.is_running()
    });
    app.wait_until("the good reply clears the card", |a| !a.has_text("Provider sign-in or API key failed"));
}

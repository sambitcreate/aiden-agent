//! port-of: tests/e2e/bots-persistence.spec.ts
//!
//! Onboarding's first Bot greets the person, and a Bot made with New bot answers through the real
//! runtime and keeps its transcript across a relaunch. Driven over the real desktop
//! [`AppHarness`] / `App.services.bots` (`DesktopBots` starter, `BotStore`, `BotSessionService`
//! durable conversations, fake LM Studio provider) and a clean relaunch on the same profile
//! directory; the transcript is read back through the real live projection into the mounted
//! `/bots/<id>` chat pane without any injected snapshot.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use)]

use aiden_bot_runtime::harness_host::bot_directory_name;
use aiden_bots::capability::state_checkpoint::BOT_CAPABILITY_STATE_HEAD_FILE;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, E2E_PROFILE_NAME, Options, ToolScenario};

fn assert_no_real_keychain_checkpoint(app: &AppHarness) {
    let head = app.state().services.bots.runtime.profile_dir.join("bot-service").join(BOT_CAPABILITY_STATE_HEAD_FILE);
    assert!(!head.exists(), "an e2e profile must never touch the real Keychain");
}

fn completions(app: &AppHarness) -> usize {
    app.provider.requests().into_iter().filter(|request| request.url == "/v1/chat/completions").count()
}

fn create_bot_through_dialog(app: &mut AppHarness, name: &str) -> String {
    app.click_role("button", "Create");
    app.wait_until("New bot menuitem", |a| a.role("menuitem", "New bot").is_some());
    app.click_role("menuitem", "New bot");
    app.wait_until("New bot dialog", |a| a.role("dialog", "New bot").is_some());
    let name_key =
        app.role("textbox", "Name your Bot").and_then(|node| node.info.key.clone()).expect("Name your Bot textbox");
    app.fill(&name_key, name);
    let dialog = app.role("dialog", "New bot").expect("New bot dialog");
    let submit = app
        .within(&dialog.info.path, "button")
        .into_iter()
        .find(|node| node.name() == Some("Create"))
        .expect("Create button inside the New bot dialog");
    app.h.click_node(&submit);
    app.pump();
    let name = name.to_owned();
    let composer_label = format!("Message {name}");
    app.wait_until("the new Bot's chat opens from its real intro turn", |a| {
        let pane = &a.state().bots_ui.chat_pane;
        let has_intro = pane.entries().iter().any(|entry| {
            matches!(
                entry,
                aiden_feature_bots_pages::turns::BotTranscriptEntry::Assistant { text, .. }
                    if text.contains(E2E_ASSISTANT_RESPONSE)
            )
        });
        a.role("dialog", "New bot").is_none()
            && pane.bot_found
            && pane.bot_name == name
            && has_intro
            && !pane.is_running()
            && a.role("textbox", &composer_label).is_some()
    });
    app.state().bots_ui.active_bot_id.clone().expect("active Bot")
}

/// ts: Try a Bot creates a template Bot on its first message, and a Bot made with New bot answers through the real runtime and keeps its transcript across a relaunch
#[test]
fn onboardings_first_bot_greets_the_person_and_a_bot_made_with_new_bot_answers_through_the_real_runtime_and_keeps_its_transcript_across_a_relaunch()
 {
    let mut app = AppHarness::launch(Options::default());
    let question = "Which errand comes first on Saturday?";
    let answer = "Collect the dry cleaning before the farmers market.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: question.to_owned(),
            calls: Vec::new(),
            final_text: answer.to_owned(),
        })
        .expect("script the errand answer");

    // Onboarding: fill the profile and connect LM Studio, then finish with the first Bot.
    app.wait_until("the setup dialog", |a| a.role("dialog", "Set up Aiden").is_some());
    app.fill("onboarding-name", E2E_PROFILE_NAME);
    app.click_starting("button", "Continue");
    app.wait_until("heading \"Connect your AI\"", |a| a.role("heading", "Connect your AI").is_some());
    app.connect_onboarding_lm_studio();
    // The E2E harness normally hides the first-Bot card; this Bot spec opts into it and the real
    // production onboarding step makes the first Bot by itself through BotStarter.
    app.h.update(|s, _| {
        s.onboarding_ui.first_bot_shown = true;
        s.sync();
    });
    app.pump();
    app.wait_until("the first Bot card is ready", |a| {
        a.role("region", "Your first Bot").is_some() && a.has_text("Chief is ready")
    });
    app.click_button("Start using Aiden");
    app.wait_until("the setup dialog to close", |a| a.role("dialog", "Set up Aiden").is_none());
    app.wait_until("the first Bot's chat opens with its greeting", |a| {
        a.state().bots_ui.chat_pane.bot_found
            && a.state().bots_ui.chat_pane.bot_name == "Chief"
            && a.has_text(E2E_ASSISTANT_RESPONSE)
            && !a.state().bots_ui.chat_pane.is_running()
    });
    assert!(app.role("textbox", "Message Chief").is_some(), "Chief's composer visible");
    assert!(app.has_text(E2E_ASSISTANT_RESPONSE), "the first Bot's greeting shows in its chat");
    let first_bot_id = app.state().bots_ui.active_bot_id.clone().expect("first Bot active");
    let first_bots = app.state().services.bots.list_bots().expect("list first Bots");
    assert_eq!(first_bots.len(), 1, "onboarding made one first Bot");
    assert_eq!(first_bots[0].id, first_bot_id);
    assert_eq!(first_bots[0].name, "Chief");

    // New bot takes only a name; the result is a second real Bot in the store.
    // On a Bot route the Bots sidebar already replaces the main sidebar.
    if app.role("navigation", "Bots").is_none() {
        app.click_role("button", "Bots");
    }
    app.wait_until("Bots navigation", |a| a.role("navigation", "Bots").is_some());
    let errand_id = create_bot_through_dialog(&mut app, "Errand Planner");
    assert!(app.role("textbox", "Message Errand Planner").is_some(), "Errand Planner's composer visible");

    // The create flow's self-intro is the Bot's first real turn, then the scripted answer.
    app.fill("bcp-composer", question);
    app.click_button("Send message");
    app.wait_until("Errand Planner's answer renders from the real runtime", |a| {
        a.has_text(answer) && a.has_text(question) && !a.state().bots_ui.chat_pane.is_running()
    });
    let played = scenario.state();
    assert_eq!(played.error, None, "{played:?}");
    assert!(played.completed, "the scripted errand answer completed through the real provider");
    let completions_before_relaunch = completions(&app);
    assert!(
        completions_before_relaunch >= 3,
        "two real intro turns and the question hit the model: {completions_before_relaunch}"
    );

    // Clean relaunch on the same profile directory.
    let mut app = app.relaunch();
    assert!(app.role("dialog", "Set up Aiden").is_none(), "onboarding stays complete after relaunch");
    let persisted = app.state().services.bots.list_bots().expect("list persisted Bots");
    assert_eq!(persisted.len(), 2, "both Bots persisted in the real BotStore across the relaunch");
    assert!(persisted.iter().any(|bot| bot.id == first_bot_id), "first Bot persisted");
    assert!(persisted.iter().any(|bot| bot.id == errand_id), "Errand Planner persisted");
    app.click_role("button", "Bots");
    app.wait_until("Bots navigation after relaunch", |a| a.role("navigation", "Bots").is_some());
    app.click_starting("button", "Errand Planner");
    app.wait_until("Errand Planner's durable transcript opens", |a| {
        a.role("textbox", "Message Errand Planner").is_some()
            && a.has_text(E2E_ASSISTANT_RESPONSE)
            && a.has_text(question)
            && a.has_text(answer)
            && !a.state().bots_ui.chat_pane.is_running()
    });
    assert!(app.has_text(E2E_ASSISTANT_RESPONSE), "the intro is visible after relaunch");
    assert!(app.has_text(question), "the question is visible after relaunch");
    assert!(app.has_text(answer), "the answer is visible after relaunch");
    assert_eq!(completions(&app), completions_before_relaunch, "the transcript is not re-asked");
    assert_no_real_keychain_checkpoint(&app);
}

/// rust-only: main's `bot-application-service.ts:903-912` stops the whole Bot list when one Bot has
/// no saved access, for good after a relaunch. The other Bots load and work.
#[test]
fn a_bot_without_saved_access_leaves_the_others_working_after_a_relaunch() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app.click_role("button", "Bots");
    app.wait_until("Bots navigation", |a| a.role("navigation", "Bots").is_some());
    let kept = create_bot_through_dialog(&mut app, "Errand Planner");
    // Another build of Aiden can save a Bot and stop before it saves what the Bot may use.
    let input = aiden_bots::types::BotCreateInput::new("Half Made", "Help.");
    app.state().services.bots.runtime.bot_store.create_with_id("bot-half-made", &input).expect("half a Bot");

    let mut app = app.relaunch();
    if app.role("navigation", "Bots").is_none() {
        app.click_role("button", "Bots");
    }
    app.wait_until("both Bots", |a| {
        a.starting_with("button", "Errand Planner").is_some() && a.starting_with("button", "Half Made").is_some()
    });
    let service = &app.state().services.bots.runtime.app_service;
    assert!(service.bot_access("bot-half-made").is_err(), "nothing is given back by itself");
    assert!(service.bot_access(&kept).is_ok());
    let allowed = app.state().services.bots.allowances();
    assert!(allowed.is_ok(), "what the others are allowed still shows: {allowed:?}");

    app.click_starting("button", "Errand Planner");
    app.wait_until("its chat", |a| {
        a.role("textbox", "Message Errand Planner").is_some() && a.has_text(E2E_ASSISTANT_RESPONSE)
    });
    let before = completions(&app);
    app.fill("bcp-composer", "Which errand comes first?");
    assert_eq!(app.state().bots_ui.chat_pane.draft, "Which errand comes first?");
    app.click_button("Send message");
    let answered =
        app.try_wait_until(10_000, &|a| completions(a) > before && !a.state().bots_ui.chat_pane.is_running());
    let pane = &app.state().bots_ui.chat_pane;
    assert!(
        answered,
        "no answer: {:?} {:?} {:?} blocked {} toasts {:?} pending {:?} draft {:?} requests {before}->{}",
        pane.session_state(),
        pane.live_failed,
        pane.error,
        pane.composer_blocked(),
        pane.toasts,
        pane.pending_sends,
        pane.draft,
        completions(&app),
    );
}

/// rust-only: a Bot last used in an Electron app with Pi 1.10 (`pi.live` 4, open `pi.tool` tasks 5) opens with
/// its chat, gives up the turn that was cut off, and answers
#[test]
fn a_bot_last_used_with_pi_1_10_opens_with_its_chat_and_answers() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app.click_role("button", "Bots");
    app.wait_until("Bots navigation", |a| a.role("navigation", "Bots").is_some());
    let bot = create_bot_through_dialog(&mut app, "Errand Planner");
    let folder = app.state().services.bots.runtime.profile_dir.join("bots").join(bot_directory_name(&bot).unwrap());

    let mut app = app.relaunch_with(|_| {
        for name in ["session.sqlite-wal", "session.sqlite-shm"] {
            drop(std::fs::remove_file(folder.join(name)));
        }
        std::fs::remove_file(folder.join("session.sqlite")).expect("the Bot's conversation");
        let session = rusqlite::Connection::open(folder.join("session.sqlite")).unwrap();
        session
            .execute_batch(include_str!(
                "../../../../crates/aiden-bot-runtime/tests/fixtures/electron-session-pi110-long.sql"
            ))
            .unwrap();
    });
    if app.role("navigation", "Bots").is_none() {
        app.click_role("button", "Bots");
    }
    app.wait_until("Bots navigation after relaunch", |a| a.role("navigation", "Bots").is_some());
    app.click_starting("button", "Errand Planner");
    app.wait_until("the chat Electron saved", |a| {
        // Its first message is above what the pane shows.
        ["hi there", "still here", "after the summary", "fourth"].iter().all(|said| a.has_text(said))
    });
    assert!(app.state().bots_ui.chat_pane.error.is_none(), "{:?}", app.state().bots_ui.chat_pane.error);

    // What the desktop records about a turn's model and cost is not part of this conversation, so its turn
    // can't go on: the reason main gives (bot-session-service.ts:853).
    app.click_button("Resume");
    app.wait_until("why it can't go on", |a| a.has_text_containing("has no saved execution authority"));
    app.click_button("Dismiss");
    app.wait_until("the turn to be given up", |a| a.button("Resume").is_none());
    let before = completions(&app);
    app.fill("bcp-composer", "Still there?");
    app.click_button("Send message");
    app.wait_until("the answer", |a| {
        completions(a) > before && a.has_text(E2E_ASSISTANT_RESPONSE) && !a.state().bots_ui.chat_pane.is_running()
    });
    let asked = app.provider.requests().into_iter().rfind(|request| request.url == "/v1/chat/completions").unwrap();
    let asked = format!("{:?}", asked.body);
    assert!(asked.contains("They said hello.") && asked.contains("after the summary"), "{asked}");
}

//! port-of: tests/e2e/bots-starter.spec.ts
//!
//! New bot makes a Bot from just a name and opens its chat, which sends and answers its
//! quick-reply, hand-off and sign-in cards; onboarding makes the first Bot by itself; and under
//! Reduce Motion a working Bot's face holds its thinking state without moving.
//!
//! Driven over the real desktop [`AppHarness`], the real `DesktopBots` application service,
//! starter/store and runtime services (`sessions`, `questions`, `handoffs`, `live_projection`),
//! the mounted `/bots` sidebar, New bot dialog and `/bots/<id>` chat pane, and the live feed
//! (`SessionBotLiveProjection` -> `BotLiveFeed` -> `bots::live::poll`). No snapshot or live event is
//! injected into `BotChatPaneState`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use)]

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use aiden_bot_runtime::bot_browser_handoff::BotBrowserHandoffOpener;
use aiden_bot_runtime::bot_browser_types::BotBrowserOwner;
use aiden_bot_runtime::bot_handoffs::BotHandoffRequest;
use aiden_bot_runtime::bot_questions::BotQuestionRequest;
use aiden_bot_runtime::contracts::{
    BotHandoffAnswer, BotHandoffKind, BotHandoffOutcome, BotHandoffSource, BotHandoffTarget, HandoffOpenUrl,
};
use aiden_bot_runtime::error::BotResult;
use aiden_bots::capability::shared::BotNoticeStatus;
use aiden_bots::capability::state_checkpoint::BOT_CAPABILITY_STATE_HEAD_FILE;
use aiden_bots::types::BotCreateInput;
use aiden_composer_core::ask_user_question::{
    AskUserQuestion, AskUserQuestionAnswer, AskUserQuestionOption, AskUserQuestionResponse,
};
use aiden_desktop::bots::BotChatMessage;
use aiden_e2e::{AppHarness, E2E_PROFILE_NAME, Options, ToolScenario};
use aiden_feature_bots::bot_sidebar::{BotFaceMarker, face_key};
use aiden_feature_bots::sprite::BotAvatarState;
use aiden_feature_bots_pages::turns::BotTranscriptEntry;
use aiden_rune_test::Harness;
use aiden_shell_core::route::Route;
use aiden_theme::ReduceMotionPref;
use rune::{Key, KeyEvent, Mods, Picked};
use serde_json::{Value, json};

mod templates;

const QUESTION_WAIT_ID: &str = "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c";
const ACTION_WAIT_ID: &str = "7a1d2c3b-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
const SIGN_IN_WAIT_ID: &str = "9c8b7a6d-5e4f-4a3b-8c2d-1e0f9a8b7c6d";

fn a11y_node<S: 'static>(h: &Harness<S>, key: &str) -> Option<Value> {
    let suffix = format!("/{key}");
    let mut stack = vec![h.a11y()];
    while let Some(node) = stack.pop() {
        if node.get("key").and_then(Value::as_str).is_some_and(|k| k == key || k.ends_with(&suffix)) {
            return Some(node);
        }
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            stack.extend(children.iter().cloned());
        }
    }
    None
}

fn has_state<S: 'static>(h: &Harness<S>, key: &str, state: &str) -> bool {
    a11y_node(h, key)
        .and_then(|n| n.get("states").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .any(|s| s.as_str() == Some(state))
}

fn picked<S: 'static>(h: &Harness<S>, key: &str) -> Option<Picked> {
    let node = h.by_key(key)?;
    let [x, y, w, hh] = node.info.rect;
    h.rt.element_at(x + w / 2.0, y + hh / 2.0)
}

fn face_marker(app: &AppHarness, bot_id: &str) -> BotFaceMarker {
    let key = face_key(bot_id);
    picked(&app.h, &key)
        .and_then(|p| p.data::<BotFaceMarker>().cloned())
        .unwrap_or_else(|| panic!("Bot face marker for {bot_id}"))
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

fn document_has_text(app: &AppHarness, text: &str) -> bool {
    app.h
        .elements()
        .into_iter()
        .any(|e| !e.inert && (e.text.as_deref() == Some(text) || e.label.as_deref() == Some(text)))
}

fn header_contains(app: &AppHarness, text: &str) -> bool {
    let Some(root) = app.h.by_key("needs-you-header") else { return false };
    let prefix = format!("{}/", root.info.path);
    app.h
        .elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting && (e.path == root.info.path || e.path.starts_with(&prefix)))
        .any(|e| e.text.as_deref().is_some_and(|t| t.contains(text)))
}

fn live_snapshot_from_feed(app: &AppHarness) -> bool {
    app.state().bots_ui.chat_pane.snapshot().is_some_and(|shown| app.state().bots_ui.live_epochs.contains(&shown.epoch))
}

fn background_handle(app: &AppHarness) -> tokio::runtime::Handle {
    app.state().services.background.as_ref().expect("background tokio runtime").runtime.handle().clone()
}

fn spawn_question(app: &AppHarness, request: BotQuestionRequest) -> mpsc::Receiver<BotResult<AskUserQuestionResponse>> {
    let questions = Arc::clone(&app.state().services.bots.runtime.questions);
    let handle = background_handle(app);
    let (tx, rx) = mpsc::channel();
    handle.spawn(async move {
        let result = questions.request(request).await;
        let _ = tx.send(result);
    });
    rx
}

fn spawn_handoff(app: &AppHarness, request: BotHandoffRequest) -> mpsc::Receiver<BotResult<BotHandoffAnswer>> {
    let handoffs = Arc::clone(&app.state().services.bots.runtime.handoffs);
    let handle = background_handle(app);
    let (tx, rx) = mpsc::channel();
    handle.spawn(async move {
        let result = handoffs.request(request).await;
        let _ = tx.send(result);
    });
    rx
}

fn question_request(bot_id: &str) -> BotQuestionRequest {
    BotQuestionRequest {
        bot_id: bot_id.to_owned(),
        wait_id: QUESTION_WAIT_ID.to_owned(),
        tool_call_id: "call-1".to_owned(),
        questions: vec![AskUserQuestion {
            question: "Which area matters most this week?".to_owned(),
            header: "Focus".to_owned(),
            multi_select: false,
            options: vec![
                AskUserQuestionOption { label: "Work".to_owned(), description: "Meetings and deadlines.".to_owned() },
                AskUserQuestionOption { label: "Family".to_owned(), description: "Plans at home.".to_owned() },
            ],
        }],
        signal: None,
    }
}

fn action_handoff_request(bot_id: &str) -> BotHandoffRequest {
    BotHandoffRequest {
        bot_id: bot_id.to_owned(),
        wait_id: ACTION_WAIT_ID.to_owned(),
        tool_call_id: "call-2".to_owned(),
        kind: BotHandoffKind::Action,
        action: "Approve the calendar invite from Sam".to_owned(),
        why: Some("Only you can accept invites on your work account.".to_owned()),
        open: None,
        origin: None,
        target: None,
        source: BotHandoffSource::Tool,
        rule: None,
        browser_target: None,
        signal: None,
    }
}

fn sign_in_handoff_request(bot_id: &str) -> BotHandoffRequest {
    BotHandoffRequest {
        bot_id: bot_id.to_owned(),
        wait_id: SIGN_IN_WAIT_ID.to_owned(),
        tool_call_id: "call-3".to_owned(),
        kind: BotHandoffKind::SignIn,
        action: "Sign in to github.com".to_owned(),
        why: Some("I need your GitHub account to read your issues.".to_owned()),
        open: Some(HandoffOpenUrl { url: "https://github.com".to_owned() }),
        origin: Some("https://github.com".to_owned()),
        target: Some(BotHandoffTarget::Browser),
        source: BotHandoffSource::Tool,
        rule: None,
        browser_target: None,
        signal: None,
    }
}

fn create_bot_through_dialog(app: &mut AppHarness, name: &str) -> String {
    app.click_role("button", "Create");
    app.wait_until("New bot menuitem", |a| a.role("menuitem", "New bot").is_some());
    app.click_role("menuitem", "New bot");
    app.wait_until("New bot dialog", |a| a.role("dialog", "New bot").is_some());
    let dialog = app.role("dialog", "New bot").expect("New bot dialog");
    assert_eq!(app.within(&dialog.info.path, "textbox").len(), 1, "the New bot dialog has one textbox");
    let name_key =
        app.role("textbox", "Name your Bot").and_then(|node| node.info.key.clone()).expect("Name your Bot textbox");
    app.fill(&name_key, name);
    app.press("Enter");
    let name = name.to_owned();
    app.wait_until("the Bot's chat opens", |a| {
        a.role("dialog", "New bot").is_none()
            && a.state().bots_ui.chat_pane.bot_found
            && a.state().bots_ui.chat_pane.bot_name == name
            && a.state().bots_ui.chat_pane.snapshot().is_some()
    });
    app.state().bots_ui.active_bot_id.clone().expect("active Bot")
}

fn wait_for_intro(app: &mut AppHarness) {
    app.wait_until("the Bot's self-intro finishes", |a| {
        let pane = &a.state().bots_ui.chat_pane;
        !pane.entries().is_empty() && !pane.is_running()
    });
    assert!(
        !app.has_text_containing("Introduce yourself to me for the first time"),
        "the hidden self-intro prompt never shows as the person's message"
    );
}

fn assert_no_real_keychain_checkpoint(app: &AppHarness) {
    let head = app.state().services.bots.runtime.profile_dir.join("bot-service").join(BOT_CAPABILITY_STATE_HEAD_FILE);
    assert!(!head.exists(), "an e2e profile must never touch the real Keychain");
}

fn seed_app_bot(app: &AppHarness, id: &str, name: &str) {
    create_app_bot(app, id, BotCreateInput::new(name, format!("You are {name}.")));
}

/// Creates a Bot with its saved access, without which the Bots do not start again after a relaunch.
pub(super) fn create_app_bot(app: &AppHarness, id: &str, bot: BotCreateInput) {
    app.state().services.bots.runtime.app_service.initialize().expect("initialize Bot application service");
    app.state()
        .services
        .bots
        .runtime
        .app_service
        .create_bot(aiden_bots::application_service::CreateBotApplicationInput {
            audience_id: "desktop:local".to_owned(),
            bot_id: Some(id.to_owned()),
            bot,
            access: None,
            grant_full_web_search: false,
            preset_id: None,
            source: Some("e2e".to_owned()),
        })
        .unwrap_or_else(|error| panic!("create Bot {id}: {error}"));
}

/// ts: New bot makes a Bot from just a name and opens its chat, which sends and answers its quick-reply, hand-off and sign-in cards
#[test]
fn new_bot_makes_a_bot_from_just_a_name_and_opens_its_chat_which_sends_and_answers_its_quick_reply_hand_off_and_sign_in_cards()
 {
    let mut app = AppHarness::launch(Options::default());
    app.resize((1280.0, 800.0));
    app.finish_lm_studio_onboarding();

    // Bots page -> Create -> New bot dialog: one field, named "Name your Bot". Return creates the Bot
    // through the real DesktopBots application service and opens its chat.
    app.click_role("button", "Bots");
    app.wait_until("Bots navigation", |a| a.role("navigation", "Bots").is_some());
    let bot_id = create_bot_through_dialog(&mut app, "Chief of Staff");
    assert!(app.h.by_key("bcp-composer").is_some(), "Message Chief of Staff composer is visible");
    assert!(app.role("textbox", "Message Chief of Staff").is_some(), "composer placeholder names Chief of Staff");
    assert!(app.role("dialog", "New bot").is_none(), "New bot dialog is hidden");
    assert_eq!(
        app.state().services.bots.get_bot(&bot_id).expect("get bot").map(|b| b.name),
        Some("Chief of Staff".to_owned())
    );
    let creates = &app.state().bots_ui.recorded_creates;
    assert_eq!(creates.len(), 1, "one Bot was created");
    assert_eq!(creates[0].bot_id, bot_id);
    assert_eq!(creates[0].name, "Chief of Staff");
    assert_eq!(creates[0].access_mode, "full", "New bot gets Full access");
    assert_eq!(creates[0].description, None, "New bot takes only a name");

    // The create flow introduces the new Bot: its self-intro is a real turn delivered through the
    // real live projection into the chat pane.
    wait_for_intro(&mut app);
    assert!(live_snapshot_from_feed(&app), "chat pane snapshot arrives through BotLiveFeed");

    // Type the question and press Send; the real chat pane sends it to the real Bot runtime.
    let question = "What should I focus on today?";
    let reply = "Start with your 10am review.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: question.to_owned(),
            calls: Vec::new(),
            final_text: reply.to_owned(),
        })
        .expect("script the Bot reply");
    app.fill("bcp-composer", question);
    assert_eq!(app.state().bots_ui.chat_pane.draft, question);
    app.click_button("Send message");
    app.wait_until("the streamed reply renders from live projection", |a| {
        a.has_text(reply) && a.has_text(question) && !a.state().bots_ui.chat_pane.is_running()
    });
    let played = scenario.state();
    assert_eq!(played.error, None, "{played:?}");
    assert!(played.completed, "the scripted reply completed");
    assert!(
        app.provider
            .requests()
            .iter()
            .any(|request| request.url == "/v1/chat/completions" && format!("{:?}", request.body).contains(question)),
        "the question reached the model provider"
    );

    // Message actions open from the focused trigger with Shift+F10; Reply quotes the reply.
    let reply_id = app
        .state()
        .bots_ui
        .chat_pane
        .entries()
        .iter()
        .find_map(|entry| match entry {
            BotTranscriptEntry::Assistant { id, text, .. } if text == reply => Some(id.clone()),
            _ => None,
        })
        .expect("assistant reply entry");
    let actions_key = format!("bcp-message-actions-{reply_id}");
    let reply_key = format!("bcp-message-reply-{reply_id}");
    app.h.focus(&actions_key);
    app.pump();
    assert_eq!(
        app.h.by_key(&actions_key).and_then(|n| n.name().map(str::to_owned)).as_deref(),
        Some("Message actions for Chief of Staff’s message")
    );
    app.h.rt.key(KeyEvent { key: Key::Function(10), mods: Mods { shift: true, ..Mods::default() } });
    app.pump();
    let reply_item = app.h.by_key(&reply_key).expect("Reply menuitem");
    assert_eq!(reply_item.name(), Some("Reply"));
    assert!(app.hittable(&reply_item), "Reply can be clicked: {:?}", reply_item.info.rect);
    app.h.click_node(&reply_item);
    app.pump();
    assert_eq!(app.state().bots_ui.chat_pane.message_menu, None, "Reply closes the menu");
    assert_eq!(app.state().bots_ui.chat_pane.draft, "> Start with your 10am review.\n\n");
    app.fill("bcp-composer", "");
    assert_eq!(app.state().bots_ui.chat_pane.draft, "");

    // The Bot asks an A–E question: the card takes the composer's place.
    let question_rx = spawn_question(&app, question_request(&bot_id));
    app.wait_until("question heading visible", |a| a.role("heading", "Which area matters most this week?").is_some());
    assert!(app.h.by_key("bcp-composer").is_none(), "composer hidden while a question waits");

    // The person starts answering: Family is picked but not submitted yet.
    app.click_key("bcp-question-option-Family");
    assert!(has_state(&app.h, "bcp-question-option-Family", "checked"), "Family is selected");

    // While the question waits, a hand-off arrives; both live in one Needs-you slot and the
    // question on show stays put with the half-made answer kept.
    let action_rx = spawn_handoff(&app, action_handoff_request(&bot_id));
    app.wait_until("Needs you header counts both cards", |a| header_contains(a, "2 of 2"));
    assert!(app.role("heading", "Which area matters most this week?").is_some(), "question stays on show");
    assert!(has_state(&app.h, "bcp-question-option-Family", "checked"), "half-made answer kept");
    assert!(
        app.role("group", "Chief of Staff needs you").is_none(),
        "the hand-off card is not shown while another slot is on show"
    );

    app.click_key("needs-you-previous");
    app.wait_until("Previous moves to the hand-off card", |a| header_contains(a, "1 of 2"));
    assert!(app.role("group", "Chief of Staff needs you").is_some(), "hand-off card visible");
    assert!(app.has_text("Needs you: Approve the calendar invite from Sam"));
    assert!(app.button("Take control").is_some(), "Take control button visible");
    assert!(
        app.role("heading", "Which area matters most this week?").is_none(),
        "question heading hidden on the hand-off card"
    );

    app.click_key("needs-you-next");
    app.wait_until("Next returns to the question", |a| header_contains(a, "2 of 2"));
    assert!(app.role("heading", "Which area matters most this week?").is_some());
    // Family is chosen again so this passes whether the pick was kept or cleared on the move.
    app.click_key("bcp-question-option-Family");
    assert!(has_state(&app.h, "bcp-question-option-Family", "checked"));
    app.click_key("bcp-question-submit");
    let response = question_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the real question service settles the answer")
        .expect("the answer is valid");
    assert_eq!(
        response,
        AskUserQuestionResponse {
            prompt_id: QUESTION_WAIT_ID.to_owned(),
            cancelled: false,
            answers: vec![AskUserQuestionAnswer::Option { question_index: 0, answer: "Family".to_owned() }],
            timed_out: false,
        }
    );
    assert!(
        app.state().services.bots.runtime.questions.pending(Some(&bot_id)).is_empty(),
        "the real BotQuestions wait is settled"
    );
    app.wait_until("the question settles", |a| a.role("heading", "Which area matters most this week?").is_none());

    // The question settles; only the hand-off card remains above the composer.
    assert!(app.has_text("Needs you: Approve the calendar invite from Sam"), "hand-off card remains");
    assert!(app.role("navigation", "Needs you").is_none(), "Needs you header gone with one card left");
    assert!(
        app.role("textbox", "Add a note and send to mark it done").is_some(),
        "composer note placeholder visible while a hand-off waits"
    );
    assert!(app.button("I’m done").is_none(), "I’m done is hidden until Take control");
    app.click_key("bcp-ho-take");
    assert!(
        app.state().bots_ui.chat_pane.handoff_taken.contains(ACTION_WAIT_ID),
        "Take control marks the hand-off taken"
    );
    assert!(app.button("I’m done").is_some(), "I’m done appears after Take control");
    app.click_key("bcp-ho-done");
    let answered = action_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the real hand-off service settles the answer")
        .expect("the hand-off answer is valid");
    assert_eq!(answered, BotHandoffAnswer { outcome: BotHandoffOutcome::Done, note: None });
    app.wait_until("the action hand-off clears", |a| a.role("group", "Chief of Staff needs you").is_none());
    let mut handoffs = vec![json!({ "botId": bot_id, "waitId": ACTION_WAIT_ID, "outcome": "done" })];

    // The Bot asks the person to sign in to a site in its own browser. The host opener records the
    // real `bots:openHandoff` request and reports the Bot's browser opened.
    type OpenedHandoff = (String, String, Option<String>, String);
    let opened: Arc<Mutex<Vec<OpenedHandoff>>> = Arc::new(Mutex::new(Vec::new()));
    let opened_sink = Arc::clone(&opened);
    let opener: BotBrowserHandoffOpener = Arc::new(
        move |bot_id: String,
              wait_id: String,
              url: Option<String>,
              hold: String,
              _owner: Option<BotBrowserOwner>|
              -> Pin<Box<dyn Future<Output = BotResult<bool>> + Send>> {
            opened_sink.lock().unwrap().push((bot_id, wait_id, url, hold));
            Box::pin(async { Ok(true) })
        },
    );
    app.h.update(move |s, _| {
        s.services.bots.runtime.services.set_browser_handoff_opener(Some(opener));
    });

    app.resize((1280.0, 800.0));
    let sign_in_rx = spawn_handoff(&app, sign_in_handoff_request(&bot_id));
    app.wait_until("sign-in card group visible", |a| a.role("group", "Chief of Staff needs you").is_some());
    assert!(app.has_text("Sign in to github.com for Chief of Staff"), "sign-in card names the site and Bot");
    assert!(
        app.has_text("Opens in Chief of Staff’s own browser. Chief of Staff never sees your password."),
        "sign-in card explains the password boundary"
    );
    assert!(
        app.has_text("Sign in for Chief of Staff with Take control above, then choose I’m done."),
        "composer says how to finish sign-in"
    );
    assert!(
        app.role("textbox", "Add a note and send to mark it done").is_none(),
        "no note composer placeholder during sign-in"
    );

    app.click_key("bcp-ho-take");
    app.wait_until("Bot panel opens on Browser tab on sign-in", |a| {
        a.state().bots_ui.panel_open
            && a.state().bots_ui.panel_tab == "browser"
            && a.state().bots_ui.chat_pane.panel_open
            && a.state().bots_ui.chat_pane.panel_tab == "browser"
    });
    assert_eq!(
        *opened.lock().unwrap(),
        vec![
            (bot_id.clone(), SIGN_IN_WAIT_ID.to_owned(), Some("https://github.com".to_owned()), "sign_in".to_owned(),)
        ],
        "the sign-in card asked the host to open the Bot's own browser"
    );
    assert!(app.opener.requests().is_empty(), "the person's external browser never opens");
    assert!(app.state().bots_ui.chat_pane.handoff_taken.contains(SIGN_IN_WAIT_ID));

    app.resize((900.0, 720.0));
    assert!(app.state().bots_ui.panel_open, "panel state stays open while narrower");
    assert_eq!(app.state().bots_ui.panel_tab, "browser", "panel stays on the Browser tab");
    assert!(app.h.by_key("bot-side-panel").is_some(), "Bot panel stays mounted while narrower");

    // Narrower, the panel floats over the chat and its card, so it carries the card's buttons.
    crate::bot_open_work::snap_if_requested(&mut app, "bot-panel-floating");
    app.click_key("bcp-panel-ho-done");
    let answered = sign_in_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the real sign-in hand-off settles the answer")
        .expect("the sign-in answer is valid");
    assert_eq!(answered, BotHandoffAnswer { outcome: BotHandoffOutcome::Done, note: None });
    handoffs.push(json!({ "botId": bot_id, "waitId": SIGN_IN_WAIT_ID, "outcome": "done" }));
    app.wait_until("the sign-in hand-off clears", |a| a.role("group", "Chief of Staff needs you").is_none());
    assert_eq!(
        handoffs,
        vec![
            json!({ "botId": bot_id, "waitId": ACTION_WAIT_ID, "outcome": "done" }),
            json!({ "botId": bot_id, "waitId": SIGN_IN_WAIT_ID, "outcome": "done" }),
        ]
    );
    assert_no_real_keychain_checkpoint(&app);
}

/// ts: post-onboarding Try a Bot opens Templates, creates the preset Bot, and opens its chat focused
#[test]
fn onboarding_makes_the_first_bot_by_itself_and_its_chat_opens_on_its_first_message_when_setup_finishes() {
    let mut app = AppHarness::launch(Options::default());
    app.wait_until("the setup dialog", |a| a.role("dialog", "Set up Aiden").is_some());
    app.fill("onboarding-name", E2E_PROFILE_NAME);
    app.click_starting("button", "Continue");
    app.wait_until("heading \"Connect your AI\"", |a| a.role("heading", "Connect your AI").is_some());
    app.connect_onboarding_lm_studio();

    let hello = "Hi, I’m Chief. What would you like help with?";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Introduce yourself to me for the first time".to_owned(),
            calls: Vec::new(),
            final_text: hello.to_owned(),
        })
        .expect("script the first Bot greeting");

    // The E2E harness normally hides the first-Bot card so non-Bot onboarding specs land on the
    // chat composer (mirroring the TS fixture's unavailable Bot store). This Bot spec opts into
    // the card: the production step then makes the first Bot by itself through BotStarter.
    app.h.update(|s, _| {
        s.onboarding_ui.first_bot_shown = true;
        s.sync();
    });
    app.pump();
    app.wait_until("the first Bot card is ready", |a| {
        a.role("region", "Your first Bot").is_some() && document_has_text(a, "Chief is ready")
    });
    let first_bot = app.role("region", "Your first Bot").expect("Your first Bot region");
    let prefix = format!("{}/", first_bot.info.path);
    assert!(
        app.h
            .elements()
            .iter()
            .any(|e| !e.inert && e.path.starts_with(&prefix) && e.text.as_deref() == Some("Chief is ready")),
        "the first Bot status reads Chief is ready"
    );
    let bots = app.state().services.bots.list_bots().expect("list first Bots");
    assert_eq!(bots.len(), 1, "onboarding made exactly one first Bot");
    assert_eq!(bots[0].name, "Chief");
    let bot_id = bots[0].id.clone();

    app.click_button("Start using Aiden");
    app.wait_until("the setup dialog to close", |a| a.role("dialog", "Set up Aiden").is_none());
    app.pump();
    assert!(!app.state().onboarding_ui.open, "onboarding closed");
    assert!(app.state().onboarding_ui.started_bot_id.is_none(), "started Bot id consumed on finish");
    assert_eq!(app.state().bots_ui.active_bot_id.as_deref(), Some(bot_id.as_str()), "first Bot's chat opened");
    let notice = app.state().services.bots.access_notice().expect("access notice");
    let BotNoticeStatus::Acknowledged { accepted_decision, .. } = notice else {
        panic!("Start using Aiden accepted the first Bot access notice");
    };
    assert_eq!(accepted_decision.as_str(), "continue_full", "the accepted decision is recorded");

    app.wait_until("the first Bot's greeting shows in its chat", |a| {
        a.has_text(hello) && !a.state().bots_ui.chat_pane.is_running()
    });
    let played = scenario.state();
    assert_eq!(played.error, None, "{played:?}");
    assert!(played.completed, "the first Bot's greeting came from its real intro turn");
    assert!(app.h.by_key("bcp-composer").is_some(), "Message Chief composer visible");
    assert!(app.role("textbox", "Message Chief").is_some(), "composer names Chief");
    assert!(app.role("button", "Chief settings").is_some(), "Chief settings button visible");
    assert!(live_snapshot_from_feed(&app), "first Bot chat snapshot arrives through BotLiveFeed");
    assert_no_real_keychain_checkpoint(&app);
}

/// ts: under Reduce Motion a working Bot's sprite holds its thinking pose without moving, and an idle one looks ahead
#[test]
fn under_reduce_motion_a_working_bots_sprite_holds_its_thinking_pose_without_moving_and_an_idle_one_looks_ahead() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();

    seed_app_bot(&app, "bot-chief", "Chief of Staff");
    seed_app_bot(&app, "bot-owl", "Night Owl");
    app.state().services.bots.acknowledge_notice("continue_full", false).expect("accept Full Access notice");
    app.provider.hold_completions();
    app.h.update(|s, _| {
        s.services.bots.send_message_async(
            "bot-chief",
            BotChatMessage {
                text: "Check my week.".to_owned(),
                attachments: Vec::new(),
                request_id: Some("running-check".to_owned()),
                when_busy: None,
            },
        );
    });
    app.pump();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    app.wait_until("the working Bot is running", |a| {
        rt.block_on(a.state().services.bots.runtime.live_projection.summary("bot-chief"))
            .is_ok_and(|summary| summary.state.is_running())
    });

    app.h.rt.set_system_reduced_motion(true);
    app.h.update(move |s, _| {
        let mut next = s.appearance.clone();
        next.reduce_motion = ReduceMotionPref::On;
        aiden_feature_settings::SettingsHost::preview_appearance(s, &next);
        s.navigate(Route::NotFound { pathname: "/bots".to_owned() });
        s.sync();
    });
    app.pump();
    assert!(app.state().applied.reduce_motion, "Reduce Motion applies to the window");

    app.wait_until("the working Bot's row reads Thinking…", |a| {
        has_text_under_key(a, "row-line-row-bot-chief", "Thinking…")
    });
    assert_eq!(app.state().bots_ui.sidebar.rows().len(), 2, "only the two seeded Bots are listed");
    // A face settles a moment after its row.
    app.wait_until("the working Bot's thinking face", |a| {
        face_marker(a, "bot-chief").state == BotAvatarState::Thinking
    });
    let chief = face_marker(&app, "bot-chief");
    assert!(chief.working && chief.live, "working face is live");

    let owl = face_marker(&app, "bot-owl");
    assert_eq!(owl.state, BotAvatarState::Idle, "idle Bot looks ahead");
    assert!(!owl.working && !owl.live, "idle face is still");

    // Under Reduce Motion the face state stays the thinking still pose as time advances.
    app.h.update(|s, _| {
        s.bots_ui.sidebar.advance_clock(500);
        s.sync();
    });
    app.pump();
    let chief = face_marker(&app, "bot-chief");
    assert_eq!(chief.state, BotAvatarState::Thinking, "thinking pose holds without moving");
    assert!(chief.working && chief.live);
    let owl = face_marker(&app, "bot-owl");
    assert_eq!(owl.state, BotAvatarState::Idle);
    assert!(!owl.working && !owl.live);
    assert_no_real_keychain_checkpoint(&app);
}

//! Rust-only: a spending limit counts what a sign-in charges for (`spendCounts`,
//! main/services/spending-service.ts:65). One OpenRouter stand-in bills each kind of request at more
//! than the limit: used with an API key the next request pauses, used through the account's sign-in
//! nothing ever does, and Usage lists the tokens both times.

use std::sync::Arc;

use aiden_bot_runtime::bot_session_service::{BotInputAttachment, BotSendInput};
use aiden_bot_runtime::bot_tool_assembly::bot_image_reference;
use aiden_bots::application_service::{AppBotAccessUpdate, UpdateBotAccessInput};
use aiden_bots::memory::review::BotMemoryReviewOutcome;
use aiden_core::{Clock as _, SystemClock};
use aiden_desktop::bots::runtime::DESKTOP_AUDIENCE_ID;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, ScriptedCall, ToolScenario};
use aiden_fake_provider::FakeProvider;
use aiden_feature_settings::SettingsHost as _;
use aiden_json::{Object, Value, json};
use aiden_limits::spending_core::ScopeKind;

use super::account_sign_in::{choose, store};
use super::bot_live_chat::outside_content::{ask, call, create_bot, open};
use super::bot_live_chat::pause_and_stop::{on_app, running, say_notes};
use super::goal_loop_wiring::REVIEW_PROMPT;
use super::helper_workspace::second_model::REVIEW as WATCHDOG_PROMPT;
use super::subagent_custom_agent_background::{agent_md, write_and_approve_agent};

const PROVIDER: &str = "openrouter";
/// More than the limit of ten cents.
const BILL: f64 = 0.25;
const REFUSED: &str = "reached its $0.10 spending limit.";

#[derive(Debug, Clone, Copy, PartialEq)]
enum SignIn {
    Account,
    ApiKey,
}

const BOTH: [SignIn; 2] = [SignIn::Account, SignIn::ApiKey];

/// The app with OpenRouter in use through `sign_in` and a limit of ten cents a chat. Only the requests
/// whose prompt holds `billed` cost anything.
fn launched(sign_in: SignIn, billed: &str) -> AppHarness {
    let provider = Arc::new(FakeProvider::start().expect("the stand-in"));
    provider.bill_completions_with(billed, BILL);
    let hosted = provider.base_url().trim_end_matches("/v1").to_owned();
    let options = Options { hosted_providers: Some(hosted), ..Options::default() };
    let mut app = AppHarness::launch(options.with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.provider = provider;
    let in_a_day = (app.state().now() + 24 * 3_600_000) as f64;
    let credential = match sign_in {
        SignIn::Account => json!({ "type": "oauth", "access": "account", "refresh": "r", "expires": in_a_day }),
        SignIn::ApiKey => json!({ "type": "api_key", "key": "key" }),
    };
    store(&mut app, PROVIDER, credential);
    choose(&mut app, PROVIDER, &model());
    patch(&mut app, "spendingLimits", json!({ "chatUsd": 0.1 }));
    app
}

fn model() -> String {
    let mut models = aiden_pi_ai::catalog::pinned_models(PROVIDER).into_iter();
    models
        .find(|model| model.api == "openai-completions" && !model.id.starts_with('~'))
        .expect("a Chat Completions model")
        .id
}

fn patch(app: &mut AppHarness, name: &'static str, value: Value) {
    app.h.update(move |s, _| {
        s.services.stores.patch_settings([(name, value)].into_iter().collect::<Object>()).expect("save the settings");
        s.reload_settings();
        s.sync();
    });
}

fn sent(app: &AppHarness) -> usize {
    app.provider.requests().iter().filter(|request| request.url.ends_with("/chat/completions")).count()
}

/// The tokens of the billed requests, as Usage lists them. No other request reports any.
fn listed(app: &AppHarness) -> f64 {
    app.state().services.limits.usage.summary("all").expect("the usage").totals.reported_token_requests
}

fn spent(app: &AppHarness, kind: ScopeKind, id: &str) -> f64 {
    app.state().services.limits.spending.status(kind, id).expect("the ledger").map_or(0.0, |status| status.spent_usd)
}

fn open_chat(app: &AppHarness) -> String {
    app.state().open_chat_id().expect("an open chat").to_owned()
}

/// What counted in the open chat, and whether its next message goes out.
fn assert_next_message(app: &mut AppHarness, sign_in: SignIn) {
    let chat = open_chat(app);
    let counted = if sign_in == SignIn::Account { 0.0 } else { BILL };
    assert!((spent(app, ScopeKind::Chat, &chat) - counted).abs() < 1e-9, "{sign_in:?}");
    let before = sent(app);
    app.provider.bill_completions_with("nothing", 0.0);
    app.send("One more thing");
    if sign_in == SignIn::Account {
        app.wait_until("the next message is answered", |a| sent(a) > before && a.button("Stop generating").is_none());
        assert!(!app.has_text_containing(REFUSED));
    } else {
        app.wait_until("the next message is refused", |a| a.has_text_containing(REFUSED));
        assert_eq!(sent(app), before);
    }
}

#[test]
fn a_chats_replies_pause_it_with_a_key_and_never_with_an_account() {
    for sign_in in BOTH {
        let mut app = launched(sign_in, "Hello there");
        app.send("Hello there");
        app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
        app.wait_until("Usage lists the reply", |a| listed(a) >= 1.0);
        assert_next_message(&mut app, sign_in);
    }
}

fn ask_a_helper(app: &mut AppHarness, prompt: &str, task: Value) {
    let arguments = json!({ "execution": "foreground", "tasks": [task] }).as_object().expect("arguments").clone();
    let calls = vec![ScriptedCall { name: "subagent".to_owned(), arguments }];
    let scenario = ToolScenario { prompt: prompt.to_owned(), calls, final_text: "The helper is done.".to_owned() };
    app.provider.enqueue_tool_scenario(scenario).expect("scripted reply");
    app.send(prompt);
    app.wait_until("the turn ends", |a| {
        a.button("Stop generating").is_none() && a.state().open_chat_subagent_views().iter().any(|view| view.terminal)
    });
}

#[test]
fn a_helpers_replies_pause_its_chat_with_a_key_and_never_with_an_account() {
    for sign_in in BOTH {
        let mut app = launched(sign_in, "Read the notes");
        let task = json!({ "role": "scout", "label": "Check the notes", "task": "Read the notes" });
        ask_a_helper(&mut app, "Ask one scout.", task);
        assert_eq!(listed(&app), 1.0, "{sign_in:?}");
        assert_eq!(app.has_text_containing("The helper is done."), sign_in == SignIn::Account);
        assert_next_message(&mut app, sign_in);
    }
}

#[test]
fn a_suggested_refinement_pauses_the_next_with_a_key_and_never_with_an_account() {
    const ASKED: &str = "Propose a concise workflow refinement overlay";
    let suggest = |app: &mut AppHarness| {
        let mut answer = None;
        app.h.update(|s, _| {
            answer = Some(aiden_desktop::subagent_refinements::suggest(s, "auditor", "user").and_then(|ask| ask()));
        });
        answer.expect("an answer")
    };
    for sign_in in BOTH {
        let mut app = launched(sign_in, ASKED);
        write_and_approve_agent(&app, "auditor.md", &agent_md("auditor", "scout", "", "Look for loose ends."));
        let task = json!({ "role": "scout", "label": "Audit", "task": "Audit the notes", "agent": "auditor" });
        ask_a_helper(&mut app, "Ask the auditor.", task);
        patch(&mut app, "subagentModels", json!({ "defaultModel": format!("{PROVIDER}/{}", model()) }));
        let proposal = r#"{"proposedText": "- Check the dates.", "rationale": "One run."}"#;
        app.provider.answer_tool_free_completions(ASKED, proposal, None).expect("a proposal");

        assert_eq!(suggest(&mut app).expect("a proposal").proposed_text, "- Check the dates.");
        assert_eq!(listed(&app), 1.0, "{sign_in:?}");
        match (sign_in, suggest(&mut app)) {
            (SignIn::Account, answer) => drop(answer.expect("the next proposal")),
            (SignIn::ApiKey, answer) => {
                let refusal = answer.expect_err("the next proposal is refused");
                assert!(refusal.contains(REFUSED), "{refusal}");
            }
        }
    }
}

/// The sheet's button waits for the model beside the window.
#[test]
fn the_window_goes_on_while_a_refinement_is_suggested() {
    const ASKED: &str = "Propose a concise workflow refinement overlay";
    let mut app = launched(SignIn::Account, ASKED);
    write_and_approve_agent(&app, "auditor.md", &agent_md("auditor", "scout", "", "Look for loose ends."));
    let task = json!({ "role": "scout", "label": "Audit", "task": "Audit the notes", "agent": "auditor" });
    ask_a_helper(&mut app, "Ask the auditor.", task);
    patch(&mut app, "subagentModels", json!({ "defaultModel": format!("{PROVIDER}/{}", model()) }));
    let proposal = r#"{"proposedText": "- Check the dates.", "rationale": "One run."}"#;
    app.provider.answer_tool_free_completions(ASKED, proposal, None).expect("a proposal");

    app.provider.hold_completions();
    let before = sent(&app);
    app.h.update(|s, _| {
        s.settings_ui.subagents.inspecting_agent_id = Some("auditor".to_owned());
        s.settings_ui.subagents.refinement_suggesting = Some("auditor".to_owned());
        assert!(s.subagent_refinement_suggest("auditor", "user").is_none(), "the answer comes later");
    });
    app.wait_until("the model to be asked", |a| sent(a) > before);
    app.click_button("Settings");
    assert!(app.state().settings_ui.subagents.refinement_proposal.is_none());
    app.provider.release_completions();
    app.wait_until("the proposal", |a| {
        let shown = a.state().settings_ui.subagents.refinement_proposal.as_ref();
        shown.is_some_and(|proposal| proposal.proposed_text == "- Check the dates.")
    });
    assert!(app.state().settings_ui.subagents.refinement_suggesting.is_none());
}

#[test]
fn a_goals_review_pauses_its_chat_with_a_key_and_never_with_an_account() {
    for sign_in in BOTH {
        let mut app = launched(sign_in, REVIEW_PROMPT);
        let verdict = r#"{"verdict": "done", "reason": "The notes exist."}"#;
        app.provider.answer_tool_free_completions(REVIEW_PROMPT, verdict, None).expect("a reviewer");
        app.send("/goal Write the release notes");
        app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
        app.wait_until("Usage lists the review", |a| listed(a) >= 1.0);
        let chat = open_chat(&app);
        app.wait_until("the goal is done", |a| {
            a.state()
                .goal_for(&chat)
                .is_some_and(|goal| goal.status == aiden_chat_orchestration::goal::GoalStatus::Done)
        });
        assert_next_message(&mut app, sign_in);
    }
}

#[test]
fn a_second_models_review_pauses_its_chat_with_a_key_and_never_with_an_account() {
    for sign_in in BOTH {
        let mut app = launched(sign_in, WATCHDOG_PROMPT);
        let verdict = r#"{"severity":"pass","scopeDrift":false,"findings":[]}"#;
        app.provider.answer_tool_free_completions(WATCHDOG_PROMPT, verdict, None).expect("a reviewer");
        app.with_app(|app| app.set_subagent_watchdog(Some(json!({ "enabled": true }))).expect("turn it on"));
        let task = json!({ "role": "scout", "label": "Check the notes", "task": "Read the notes" });
        ask_a_helper(&mut app, "Ask one scout.", task);
        assert_eq!(listed(&app), 1.0, "{sign_in:?}");
        assert_eq!(app.has_text_containing("The helper is done."), sign_in == SignIn::Account);
        assert_next_message(&mut app, sign_in);
    }
}

const BOT: &str = "bot-spender";

/// The app with a Bot that thinks with OpenRouter, under a limit of ten cents a month.
fn with_a_bot(sign_in: SignIn, billed: &str) -> AppHarness {
    let mut app = launched(sign_in, billed);
    app.wait_until("the Bot store", |a| a.state().services.bots.access_notice().is_ok());
    app.state().services.bots.acknowledge_notice("continue_full", false).expect("acknowledge full access");
    create_bot(&app, BOT);
    give_models(&app, &model(), None);
    app.state().services.limits.spending.set_bot_limit(BOT, Some(Some(0.1))).expect("the limit");
    open(&mut app, BOT);
    app
}

/// The Bot thinks with `model`, and `pictures` looks at its photos.
fn give_models(app: &AppHarness, model: &str, pictures: Option<&str>) {
    let runtime = &app.state().services.bots.runtime;
    let catalog = runtime.capability_catalog_snapshot().expect("the catalog").catalog;
    let of_catalog = |id: &str| {
        let name = aiden_pi_ai::catalog::pinned_models(PROVIDER).into_iter().find(|m| m.id == id).expect("it").name;
        let mut providers = catalog.providers.iter().filter(|provider| provider.label.contains("OpenRouter"));
        providers
            .find_map(|provider| {
                let model = provider.models.iter().find(|model| model.label == name || model.label == id)?;
                Some((provider.id.clone(), model.id.clone()))
            })
            .expect("the model in the catalog")
    };
    let (provider_id, model_id) = of_catalog(model);
    let access = AppBotAccessUpdate {
        access_mode: "full".to_owned(),
        catalog_revision: catalog.revision.clone(),
        confirmed_foreground: Some(true),
        web_search_enabled: None,
        provider_id: Some(provider_id),
        model_id: Some(model_id),
        custom: None,
        vision_model: pictures.map(|id| Some(of_catalog(id))),
    };
    let input = UpdateBotAccessInput {
        audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
        bot_id: BOT.to_owned(),
        expected_revision: runtime.capability_store.get_bot_policy(BOT).expect("its access").revision,
        access,
        refuse_drifted_grants: None,
        no_wider_than_full: false,
    };
    runtime.app_service.update_bot_access(&input).expect("choose the models");
}

/// What counted for the Bot, and whether its next message goes out.
fn assert_next_bot_message(app: &mut AppHarness, sign_in: SignIn) {
    let before = sent(app);
    assert!(before > 0, "the Bot asked OpenRouter");
    if sign_in == SignIn::Account {
        assert_eq!(spent(app, ScopeKind::Bot, BOT), 0.0);
        ask(app, "And on television?", vec![]);
        assert!(sent(app) > before);
    } else {
        assert_eq!(spent(app, ScopeKind::Bot, BOT), BILL);
        app.fill("bcp-composer", "And on television?");
        app.press("Enter");
        app.wait_until("the refusal", |a| a.has_text_containing("$0.10 spending limit"));
        assert_eq!(sent(app), before);
    }
}

/// Usage does not list a Bot's own replies, as in main (`usageStore.record` has no caller for them).
#[test]
fn a_bots_replies_pause_it_with_a_key_and_never_with_an_account() {
    for sign_in in BOTH {
        let mut app = with_a_bot(sign_in, "in the news?");
        ask(&mut app, "What is in the news?", vec![]);
        assert_next_bot_message(&mut app, sign_in);
    }
}

#[test]
fn a_bots_helper_pauses_it_with_a_key_and_never_with_an_account() {
    for sign_in in BOTH {
        let mut app = with_a_bot(sign_in, "Read the notes");
        let task = json!({ "role": "scout", "label": "Look", "task": "Read the notes" });
        let calls = vec![call("subagent", json!({ "context": "fresh", "tasks": [task] }))];
        let scenario = ToolScenario { prompt: "Get some help.".to_owned(), calls, final_text: "Helped.".to_owned() };
        app.provider.enqueue_tool_scenario(scenario).expect("scripted reply");
        app.fill("bcp-composer", "Get some help.");
        app.press("Enter");
        app.wait_until("Usage lists the helper", |a| listed(a) >= 1.0);
        app.wait_until("the turn ends", |a| !a.state().bots_ui.chat_pane.is_running());
        assert_eq!(app.has_text_containing("Helped."), sign_in == SignIn::Account);
        assert_next_bot_message(&mut app, sign_in);
    }
}

/// main: bot-session-main.ts:787 `beforeDispatch` stands before every request a Bot's tools make. The first
/// helper goes over the limit, so the second one asks nothing.
#[test]
fn a_bots_helpers_ask_nothing_more_once_the_bot_is_over_its_limit() {
    let mut app = with_a_bot(SignIn::ApiKey, "Read the notes");
    let task = |task: &str| json!({ "role": "scout", "label": "Look", "task": task });
    let tasks = json!([task("Read the notes"), task("Read the letters")]);
    let calls = vec![call("subagent", json!({ "context": "fresh", "tasks": tasks }))];
    let scenario = ToolScenario { prompt: "Get some help.".to_owned(), calls, final_text: "Helped.".to_owned() };
    let scenario = app.provider.enqueue_tool_scenario(scenario).expect("scripted reply");
    app.fill("bcp-composer", "Get some help.");
    app.press("Enter");
    app.wait_until("the first helper asked", |a| listed(a) >= 1.0);
    app.wait_until("the turn ends", |a| !a.state().bots_ui.chat_pane.is_running());
    assert_eq!(sent(&app), 2, "the Bot and one helper: {:?}", scenario.state());
    assert_eq!(spent(&app, ScopeKind::Bot, BOT), BILL);
}

/// main: the same, for the model that looks at a picture for the Bot
#[test]
fn a_picture_is_not_looked_at_once_the_bot_is_over_its_limit() {
    let mut app = with_a_bot(SignIn::ApiKey, "Look at this.");
    let mut models = aiden_pi_ai::catalog::pinned_models(PROVIDER);
    models.retain(|model| model.api == "openai-completions" && !model.id.starts_with('~'));
    let id = |pictures: bool| {
        let reads = |model: &&aiden_pi_ai::Model| model.input.iter().any(|kind| kind == "image") == pictures;
        models.iter().find(reads).expect("a model").id.clone()
    };
    give_models(&app, &id(false), Some(&id(true)));
    let data = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    let question = "What colour is the cup?";
    let look = call("inspect_image", json!({ "imageRef": bot_image_reference(data), "question": question }));
    let scenario =
        ToolScenario { prompt: "Look at this.".to_owned(), calls: vec![look], final_text: "Blue.".to_owned() };
    let scenario = app.provider.enqueue_tool_scenario(scenario).expect("scripted reply");
    app.provider.answer_tool_free_completions(question, "The cup is blue.", None).expect("an answer");
    let sessions = app.state().services.bots.runtime.sessions.clone();
    let mut input = BotSendInput::new("Look at this.");
    input.attachments = vec![BotInputAttachment { mime_type: "image/png".to_owned(), data: data.to_owned() }];
    on_app(&app, async move { sessions.send(BOT, input).await }).expect("send the picture");
    app.wait_until("the turn ends", |a| spent(a, ScopeKind::Bot, BOT) >= BILL && !running(a, BOT));
    let requests = app.provider.requests();
    let looks = requests.iter().filter(|sent| sent.body.get("tools").is_none());
    assert_eq!(looks.filter(|sent| format!("{:?}", sent.body).contains(question)).count(), 0, "{:?}", scenario.state());
    assert_eq!(sent(&app), 1, "{:?}", scenario.state());
}

/// `createBotBackgroundExecutionModels` (bot-execution.ts:295) counts memory work as the Bot's own requests.
#[test]
fn a_bots_memory_work_pauses_it_with_a_key_and_never_with_an_account() {
    for sign_in in BOTH {
        let mut app = with_a_bot(sign_in, "Conversation to review");
        say_notes(&mut app, BOT);
        let review = |app: &mut AppHarness| {
            let review = Arc::clone(&app.state().services.bots.runtime.services.memory_review);
            let run = std::thread::spawn(move || review.run_now(BOT));
            app.wait_until("the review ends", |_| run.is_finished());
            run.join().expect("the review")
        };
        let outcome = review(&mut app);
        assert!(matches!(outcome, BotMemoryReviewOutcome::Reviewed { .. }), "{sign_in:?}: {outcome:?}");
        assert_next_bot_message(&mut app, sign_in);
        if sign_in == SignIn::ApiKey {
            let before = sent(&app);
            let outcome = review(&mut app);
            assert!(!matches!(outcome, BotMemoryReviewOutcome::Reviewed { .. }), "{outcome:?}");
            assert_eq!(sent(&app), before, "a Bot at its limit starts no memory work");
        }
    }
}

/// The app works on by itself.
fn a_second_passes(app: &mut AppHarness) {
    let clock = SystemClock::new();
    let until = clock.now_ms() + 1_000;
    app.wait_until("a second", |_| clock.now_ms() > until);
}

/// `beforeDispatch` of a Bot's requests (bot-session-main.ts:777-787): a reply that starts while the review
/// runs only delays it. The review saves all it learned, with a change the person can undo.
#[test]
fn a_bots_memory_review_and_a_reply_take_turns() {
    const REVIEW: &str = "Conversation to review";
    const MESSAGE: &str = "I moved to Lisbon";
    let mut app = with_a_bot(SignIn::Account, "nothing");
    say_notes(&mut app, BOT);
    let learned = app.provider.enqueue_streamed_reply(REVIEW).expect("the review's first answer");
    let answer = app.provider.enqueue_streamed_reply(MESSAGE).expect("the Bot's answer");
    let asked = |app: &AppHarness, text: &str| {
        app.provider.requests().iter().filter(|request| aiden_json::to_string(&request.body).contains(text)).count()
    };
    let review = Arc::clone(&app.state().services.bots.runtime.services.memory_review);
    let run = std::thread::spawn(move || review.run_now(BOT));
    app.wait_until("the review asks its model", |a| asked(a, REVIEW) == 1);
    app.fill("bcp-composer", MESSAGE);
    app.press("Enter");
    a_second_passes(&mut app);

    let add = r#"{"target":"user","operations":[{"action":"add","content":"Likes short notes."}]}"#;
    let save = json!({ "name": "bot_memory", "arguments": add });
    learned.push_delta(json!({ "tool_calls": [{ "index": 0, "id": "call-1", "type": "function", "function": save }] }));
    learned.finish(true);
    app.wait_until("the reply asks its model", |a| asked(a, MESSAGE) == 1);
    // Long enough for the review to save this and want its next answer.
    a_second_passes(&mut app);
    answer.push("Lisbon is lovely.");
    answer.finish(false);
    app.wait_until("the review ends", |_| run.is_finished());
    let outcome = run.join().expect("the review");
    assert!(matches!(outcome, BotMemoryReviewOutcome::Reviewed { added: 1, .. }), "{outcome:?}");
    assert_eq!(asked(&app, REVIEW), 2);
    let history = &app.state().services.bots.runtime.services.learning_history;
    assert_eq!(history.list(BOT).expect("what it learned").len(), 1);
    app.wait_until("the reply", |a| a.has_text_containing("Lisbon is lovely."));
}

/// Stop on a reply that still waits for the review's request takes it out of the queue, as in main, where a
/// waiting request never had the turn (bot-dispatch-coordinator.ts:7-29): the Bot's next reply goes out.
#[test]
fn stopping_a_reply_that_waits_for_a_memory_review_leaves_the_bot_usable() {
    const REVIEW: &str = "Conversation to review";
    const MESSAGE: &str = "I moved to Lisbon";
    let mut app = with_a_bot(SignIn::Account, "nothing");
    say_notes(&mut app, BOT);
    let learned = app.provider.enqueue_streamed_reply(REVIEW).expect("the review's answer");
    let asked = |app: &AppHarness, text: &str| {
        app.provider.requests().iter().filter(|request| aiden_json::to_string(&request.body).contains(text)).count()
    };
    let review = Arc::clone(&app.state().services.bots.runtime.services.memory_review);
    let run = std::thread::spawn(move || review.run_now(BOT));
    app.wait_until("the review asks its model", |a| asked(a, REVIEW) == 1);
    app.fill("bcp-composer", MESSAGE);
    app.press("Enter");
    a_second_passes(&mut app);
    assert_eq!(asked(&app, MESSAGE), 0, "the reply waits for the review");
    app.click_button("Stop generating");
    app.wait_until("the reply stops", |a| !running(a, BOT) && !a.state().bots_ui.chat_pane.is_running());

    learned.push("Nothing to save.");
    learned.finish(false);
    app.wait_until("the review ends", |_| run.is_finished());
    let outcome = run.join().expect("the review");
    assert!(matches!(outcome, BotMemoryReviewOutcome::Reviewed { .. }), "{outcome:?}");
    ask(&mut app, "Are you still there?", vec![]);
}

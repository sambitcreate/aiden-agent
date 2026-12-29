//! What a Bot's tools ask a model waits out a provider's usage limit as the Bot's own reply does
//! (`bindBotExecutionHelperRuntime` and `inspect_image` in `main/services/bot-runtime/bot-session-main.ts`).

use aiden_bot_runtime::bot_session_service::{BotInputAttachment, BotSendInput};
use aiden_bot_runtime::bot_tool_assembly::bot_image_reference;
use aiden_bots::application_service::{AppBotAccessUpdate, UpdateBotAccessInput};
use aiden_desktop::bots::runtime::DESKTOP_AUDIENCE_ID;
use aiden_e2e::ToolScenarioHandle;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, E2E_MODEL_ID, Options, ScriptedCall, ToolScenario};
use aiden_generation_core::contracts::UsageOwner;
use aiden_json::json;

use super::limits::{AN_HOUR, BOT, asked, held};
use super::outside_content::{call, create_bot, launch, open};
use super::pause_and_stop::{block_on, on_app, running};

fn helper(task: &str) -> ScriptedCall {
    call("subagent", json!({ "context": "fresh", "tasks": [{ "role": "scout", "label": "Look", "task": task }] }))
}

fn script(app: &AppHarness, prompt: &str, calls: Vec<ScriptedCall>) -> ToolScenarioHandle {
    let scenario = ToolScenario { prompt: prompt.to_owned(), calls, final_text: format!("Done with: {prompt}") };
    app.provider.enqueue_tool_scenario(scenario).expect("scripted reply")
}

fn retry_now(app: &AppHarness) {
    app.state().services.limits.retry_now_for(&UsageOwner::Bot(BOT.to_owned()));
}

fn told(scenario: &ToolScenarioHandle) -> String {
    scenario.state().results.iter().map(|(_, told)| aiden_json::to_string(told)).collect()
}

/// rust-only: a Bot's helper waits out a usage limit and then answers; Stop ends a wait nobody wants
#[test]
fn a_bots_helper_waits_out_a_providers_usage_limit() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    open(&mut app, BOT);
    let task = "Count the forks.";
    app.provider.rate_limit_tool_free_completions(task, 1, AN_HOUR).expect("a limit");
    let scenario = script(&app, "Send a helper.", vec![helper(task)]);
    app.fill("bcp-composer", "Send a helper.");
    app.press("Enter");
    app.wait_until("the helper waits", |a| held(a) || !scenario.state().results.is_empty());
    assert!(held(&app), "the helper gave up: {}", told(&scenario));
    let sent = asked(&app, task);
    retry_now(&app);
    app.wait_until("the reply", |a| scenario.state().completed && !running(a, BOT));
    assert!(told(&scenario).contains(E2E_ASSISTANT_RESPONSE), "{}", told(&scenario));
    assert!(asked(&app, task) > sent && !held(&app));

    let task = "Count the knives.";
    app.provider.rate_limit_tool_free_completions(task, 1, AN_HOUR).expect("a limit");
    let scenario = script(&app, "Send another helper.", vec![helper(task)]);
    app.wait_until("the composer is free", |a| !a.state().bots_ui.chat_pane.is_running());
    app.fill("bcp-composer", "Send another helper.");
    app.press("Enter");
    app.wait_until("the helper waits", held);
    let sent = asked(&app, task);
    let sessions = app.state().services.bots.runtime.sessions.clone();
    block_on(sessions.stop(BOT)).expect("Stop");
    app.wait_until("the wait ended", |a| !held(a) && !running(a, BOT));
    assert_eq!(asked(&app, task), sent);
    assert!(!scenario.state().completed);
}

/// The Bot thinks with a model that takes no pictures, and has another one look at them.
pub(super) fn give_picture_model(app: &AppHarness, bot: &str) {
    let text_model = "aiden-e2e-text";
    let mut providers = app.state().services.providers.all();
    let provider = providers.iter_mut().find(|p| p.models.iter().any(|model| model == E2E_MODEL_ID));
    let provider = provider.expect("the provider");
    let metadata = provider.model_metadata.get_or_insert_default();
    let mut text = metadata.get(E2E_MODEL_ID).cloned().expect("the model's facts");
    text.vision = Some(false);
    metadata.insert(text_model.to_owned(), text);
    provider.models.push(text_model.to_owned());
    app.state().services.providers.set(providers);

    let runtime = &app.state().services.bots.runtime;
    let catalog = runtime.capability_catalog_snapshot().expect("the catalog").catalog;
    let provider = catalog.providers.iter().find(|p| p.models.len() == 2).expect("both models");
    let model = |pictures| provider.models.iter().find(|m| m.supports_images == Some(pictures)).expect("a model");
    let (text, pictures) = (model(false).id.clone(), model(true).id.clone());
    let expected_revision = runtime.capability_store.get_bot_policy(bot).expect("its access").revision;
    let access = AppBotAccessUpdate {
        access_mode: "full".to_owned(),
        catalog_revision: catalog.revision.clone(),
        confirmed_foreground: Some(true),
        web_search_enabled: None,
        provider_id: Some(provider.id.clone()),
        model_id: Some(text),
        custom: None,
        vision_model: Some(Some((provider.id.clone(), pictures))),
    };
    let input = UpdateBotAccessInput {
        audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
        bot_id: bot.to_owned(),
        expected_revision,
        access,
        refuse_drifted_grants: None,
        no_wider_than_full: false,
    };
    runtime.app_service.update_bot_access(&input).expect("choose the models");
}

/// rust-only: the model that looks at a picture for a Bot waits out a usage limit too
#[test]
fn a_look_at_a_picture_waits_out_a_providers_usage_limit() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    give_picture_model(&app, BOT);
    open(&mut app, BOT);
    let data = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    let question = "What colour is the cup?";
    let look = call("inspect_image", json!({ "imageRef": bot_image_reference(data), "question": question }));
    let scenario = script(&app, "Look at this.", vec![look]);
    app.provider.rate_limit_tool_free_completions(question, 1, AN_HOUR).expect("a limit");
    app.provider.answer_tool_free_completions(question, "The cup is blue.", None).expect("an answer");
    let sessions = app.state().services.bots.runtime.sessions.clone();
    let mut input = BotSendInput::new("Look at this.");
    input.attachments = vec![BotInputAttachment { mime_type: "image/png".to_owned(), data: data.to_owned() }];
    on_app(&app, async move { sessions.send(BOT, input).await }).expect("send the picture");
    app.wait_until("the look waits", |a| held(a) || !scenario.state().results.is_empty() || !running(a, BOT));
    assert!(held(&app), "it gave up: {:?}", scenario.state());
    retry_now(&app);
    app.wait_until("the reply", |a| scenario.state().completed && !running(a, BOT));
    assert!(told(&scenario).contains("The cup is blue."), "{}", told(&scenario));
    // The Bot's own requests also hold the question, with the tools it may use.
    let sent = app.provider.requests();
    let looks = sent.iter().filter(|sent| sent.body.get("tools").is_none());
    assert_eq!(looks.filter(|sent| format!("{:?}", sent.body).contains(question)).count(), 2, "sent again");
}

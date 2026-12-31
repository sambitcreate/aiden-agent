//! port-of: main/handlers/bot-access.test.ts
//!
//! A Bot made from Templates can use the model from its first moment, whatever this computer has
//! answered to the full access notice: its self-intro is the first turn that would be refused.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use aiden_bot_runtime::bot_app_adapters::BOT_SERVICE_DIRECTORY;
use aiden_bot_runtime::bot_starter::{BOT_TEMPLATE_STALE_MESSAGE, BotPreset, get_bot_preset};
use aiden_bots::application_service::AppBotAccessUpdate;
use aiden_bots::capability::shared::BotNoticeStatus;
use aiden_e2e::{AppHarness, Options, ToolScenario};

const HELLO: &str = "Hello! Tell me what is in your fridge.";

fn launch() -> (AppHarness, &'static BotPreset) {
    let mut app = AppHarness::launch(Options::default());
    app.resize((1280.0, 800.0));
    app.finish_lm_studio_onboarding();
    // Setup answers the notice. A profile from before Bots, or whose setup was closed early, has no answer.
    let app = app.relaunch_with(|profile| {
        let answers = profile.paths.user_data.join(BOT_SERVICE_DIRECTORY);
        std::fs::remove_dir_all(answers).expect("the profile's Bot files");
    });
    let notice = app.state().services.bots.access_notice().unwrap();
    assert!(matches!(notice, BotNoticeStatus::Pending), "nobody answered the notice yet: {notice:?}");
    (app, get_bot_preset("meal-planner").unwrap())
}

fn accepted_decision(app: &AppHarness) -> Option<&'static str> {
    match app.state().services.bots.access_notice().unwrap() {
        BotNoticeStatus::Pending => None,
        BotNoticeStatus::Acknowledged { accepted_decision, .. } => Some(accepted_decision.as_str()),
    }
}

/// Presses through Create > Templates and waits for the new Bot's own first message.
fn create_through_templates(app: &mut AppHarness, preset: &BotPreset) -> String {
    let intro = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Introduce yourself to me for the first time".to_owned(),
            calls: Vec::new(),
            final_text: HELLO.to_owned(),
        })
        .unwrap();
    app.click_button("Bots");
    app.wait_until("the Bots page", |a| a.role("button", "Create").is_some());
    app.click_role("button", "Create");
    app.wait_until("the Templates menuitem", |a| a.role("menuitem", "Templates").is_some());
    app.click_role("menuitem", "Templates");
    let card = format!("{}: {}", preset.name, preset.subtitle);
    app.wait_until("the template's card", |a| a.role("button", &card).is_some());
    app.click_role("button", &card);
    app.wait_until("the template", |a| a.role("button", "Create bot").is_some());
    app.click_button("Create bot");
    app.wait_until("the Bot introduces itself", |a| a.has_text(HELLO) && !a.state().bots_ui.chat_pane.is_running());
    let played = intro.state();
    assert!(played.completed && played.error.is_none(), "{played:?}");
    app.state().bots_ui.active_bot_id.clone().expect("the Bot's chat is open")
}

/// ts: template Bot creation acknowledges Full access for the active desktop document before starting and introducing
#[test]
fn a_template_bot_accepts_the_unanswered_notice_before_it_starts_and_introduces_itself() {
    let (mut app, preset) = launch();

    let bots = std::sync::Arc::clone(&app.state().services.bots);
    let stale = bots.create_from_preset(preset.id, Some(preset.version + 1), None).unwrap_err();
    assert_eq!(stale, BOT_TEMPLATE_STALE_MESSAGE);
    assert!(bots.create_from_preset("unknown-preset", Some(1), None).unwrap_err().contains("isn't available"));
    assert_eq!(accepted_decision(&app), None, "a template that cannot start answers nothing");

    let bot_id = create_through_templates(&mut app, preset);
    assert_eq!(accepted_decision(&app), Some("continue_full"));
    let access = bots.runtime.app_service.bot_access(&bot_id).unwrap();
    assert_eq!(access.access_mode, "full");

    let (again, created) = bots.create_from_preset(preset.id, Some(preset.version), None).unwrap();
    assert_eq!((again.id.as_str(), created), (bot_id.as_str(), false));
}

/// ts: a template Bot made after a review-first choice starts with only a model, so it can still introduce itself
#[test]
fn a_template_bot_made_after_a_review_first_choice_starts_with_only_a_model() {
    let (mut app, preset) = launch();
    let bots = std::sync::Arc::clone(&app.state().services.bots);
    bots.acknowledge_notice("customize_first", false).unwrap();

    let bot_id = create_through_templates(&mut app, preset);

    assert_eq!(accepted_decision(&app), Some("customize_first"), "the choice is never overwritten");
    let access = bots.runtime.app_service.bot_access(&bot_id).unwrap();
    assert_eq!(access.access_mode, "custom");
    let custom = access.custom.expect("a model of its own");
    assert!(!custom.provider_id.is_empty() && !custom.model_id.is_empty());
    assert!(!custom.shell_enabled);
    for nothing in [custom.file_scope_ids, custom.connection_ids, custom.skill_ids, custom.other_capability_ids] {
        assert!(nothing.is_empty(), "{nothing:?}");
    }
}

/// ts: a template Bot given Full access the person confirmed accepts the notice over a review-first choice, as New bot does
#[test]
fn a_template_bot_given_confirmed_full_access_replaces_a_review_first_choice() {
    let (app, preset) = launch();
    let bots = std::sync::Arc::clone(&app.state().services.bots);
    bots.acknowledge_notice("customize_first", false).unwrap();
    let catalog = bots.runtime.app_service.capability_catalog("desktop:local", None).unwrap();
    let full = AppBotAccessUpdate {
        access_mode: "full".to_owned(),
        catalog_revision: catalog.revision,
        confirmed_foreground: Some(true),
        web_search_enabled: None,
        provider_id: None,
        model_id: None,
        custom: None,
        vision_model: None,
    };

    let (bot, created) = bots.create_from_preset(preset.id, Some(preset.version), Some(full)).unwrap();

    assert!(created);
    assert_eq!(accepted_decision(&app), Some("continue_full"));
    assert_eq!(bots.runtime.app_service.bot_access(&bot.id).unwrap().access_mode, "full");
}

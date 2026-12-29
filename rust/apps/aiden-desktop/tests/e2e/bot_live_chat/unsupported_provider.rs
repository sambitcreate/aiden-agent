//! Rust-only: a Bot whose model was chosen in Electron, from a provider that this app can't send to.

use aiden_bots::application_service::{AppBotAccessUpdate, UpdateBotAccessInput};
use aiden_bots::scheduled_routines::{BotRoutineCreateInput, BotRoutineRunNowInput, BotRoutineSchedule};
use aiden_desktop::bots::routine_events::host_for_profile;
use aiden_desktop::bots::runtime::DESKTOP_AUDIENCE_ID;
use aiden_json::json;
use aiden_provider_prefs::types::Provider;

use super::*;

const WHY: &str = "Mistral doesn't work in this version of Aiden yet. Choose another provider.";
const MODEL: &str = "mistral-medium-latest";

/// Gives the Bot a Mistral model as an app does that offers them, and reads the providers again.
fn choose_mistral(app: &mut AppHarness, bot_id: &str) {
    let key = json!({ "type": "api_key", "key": "stored-mistral-credential" }).as_object().unwrap().clone();
    let store = app.state().services.provider_services.pi_credentials.clone();
    store.modify("mistral", Box::new(move |_| Ok(Some(key))), None).expect("stored");
    let mut providers = app.state().services.providers.all();
    providers.push(Provider {
        id: "mistral".to_owned(),
        kind: "openai".to_owned(),
        label: "Mistral".to_owned(),
        base_url: "https://api.mistral.ai".to_owned(),
        models: vec![MODEL.to_owned()],
        needs_key: true,
        has_key: true,
        is_builtin: Some(true),
        ..Provider::default()
    });
    app.state().services.providers.set(providers);
    let runtime = &app.state().services.bots.runtime;
    let catalog = runtime.capability_catalog_snapshot().expect("the catalog").catalog;
    let provider = catalog.providers.iter().find(|provider| provider.label == "Mistral").expect("Mistral");
    let access = AppBotAccessUpdate {
        access_mode: "full".to_owned(),
        catalog_revision: catalog.revision.clone(),
        confirmed_foreground: Some(true),
        web_search_enabled: None,
        provider_id: Some(provider.id.clone()),
        model_id: Some(provider.models[0].id.clone()),
        custom: None,
        vision_model: None,
    };
    let input = UpdateBotAccessInput {
        audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
        bot_id: bot_id.to_owned(),
        expected_revision: runtime.capability_store.get_bot_policy(bot_id).expect("its access").revision,
        access,
        refuse_drifted_grants: None,
        no_wider_than_full: false,
    };
    runtime.app_service.update_bot_access(&input).expect("choose the model");
    app.h.update(|s, _| s.reload_providers());
    app.pump();
}

#[test]
fn a_bot_and_its_routine_say_that_their_provider_does_not_work_here() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Bot provider E2E"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    let bot_id = create_bot(&mut app, "Meal Planner");
    app.wait_until("the self-intro finished", |a| {
        let pane = &a.state().bots_ui.chat_pane;
        !pane.entries().is_empty() && !pane.is_running()
    });
    choose_mistral(&mut app, &bot_id);
    assert!(app.state().providers.list.iter().all(|provider| provider.id != "mistral"));
    let runtime = std::sync::Arc::clone(&app.state().services.bots.runtime);
    let chosen = || {
        let model = runtime.capability_store.get_bot_model_authority(&bot_id).expect("readable").expect("its model");
        (model.binding.source_provider_id, model.binding.source_model_id)
    };
    let sent = app.provider.requests().len();

    app.fill("bcp-composer", QUESTION);
    app.press("Enter");
    app.wait_until("the reason", |a| a.has_text_containing(WHY));
    snap(&mut app, "bot-unsupported-provider");

    let routines = host_for_profile(&app.state().paths.user_data).expect("the routine host");
    let routine = routines
        .routines()
        .create(BotRoutineCreateInput {
            bot_id: bot_id.clone(),
            name: "Morning review".to_owned(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".to_owned() },
            prompt: "Review the morning updates.".to_owned(),
            timezone: Some("UTC".to_owned()),
            source_proposal_id: None,
            wake_up: None,
            enabled: Some(true),
        })
        .expect("create the routine");
    let run =
        BotRoutineRunNowInput { bot_id: bot_id.clone(), routine_id: routine.id.clone(), expected_updated_at: None };
    let ran = routines.routines().run_now(run);
    app.wait_until("the run is recorded", |_| !runtime.schedule_store.runs(&routine.id).is_empty());
    let runs = runtime.schedule_store.runs(&routine.id);
    assert!(runs[0].error.as_deref().is_some_and(|error| error.contains(WHY)), "{ran:?} {runs:?}");

    assert_eq!(app.provider.requests().len(), sent, "nothing else answers for the Bot");
    assert_eq!(chosen(), ("mistral".to_owned(), MODEL.to_owned()), "its choice stays");
}

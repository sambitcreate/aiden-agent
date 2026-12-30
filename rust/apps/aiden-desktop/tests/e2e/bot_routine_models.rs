//! port-of: tests/e2e/bot-routine-models.spec.ts
//!
//! Drives the app's own Routines tab and its model dialog over the running routine host.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use)]

mod hooks;
mod reads;
mod sent_once;
mod stalled;
mod wake_ups;

use std::collections::BTreeMap;
use std::sync::Arc;

use aiden_bot_handlers::ipc::RendererDocumentOwner;
use aiden_bots::application_service::CreateBotApplicationInput;
use aiden_bots::capability::state_checkpoint::BOT_CAPABILITY_STATE_HEAD_FILE;
use aiden_bots::routine_models::{BotRoutineClaimInput, BotRoutineInputOrigin};
use aiden_bots::scheduled_routines::{BotRoutineCreateInput, BotRoutineSchedule};
use aiden_bots::types::BotCreateInput;
use aiden_core::Platform;
use aiden_desktop::bots::handlers::DesktopBotHandlers;
use aiden_desktop::bots::panel::BotPanelPart;
use aiden_desktop::bots::pending_changes::{Attempt, ChangeSlot};
use aiden_desktop::bots::routine_events::host_for_profile;
use aiden_desktop::bots::runtime::DESKTOP_AUDIENCE_ID;
use aiden_e2e::{AppHarness, Options};
use aiden_provider_prefs::types::{Provider, ProviderModelMetadata};
use serde_json::{Value, json};

const BOT_ID: &str = "bot_model";
const SAVED_MESSAGE: &str = "Routine model saved. Future runs use this choice.";
const STALE_MUTATION_ID: &str = "0f4e91c2-5b11-4f32-9b19-1c2d3e4f5a6b";

pub(crate) fn invoke_bot(handlers: &Arc<DesktopBotHandlers>, channel: &str, input: Value) -> Result<Value, String> {
    let payload = aiden_json::Value::from(input);
    let handlers = Arc::clone(handlers);
    let channel = channel.to_owned();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    rt.block_on(async move {
        let reply = handlers.invoke(&channel, RendererDocumentOwner::always_live(), payload).await?;
        Ok(Value::from(&reply))
    })
}

fn configure_two_local_providers(app: &AppHarness) {
    let base_url = app.provider.base_url();
    let mut primary_meta = BTreeMap::new();
    primary_meta.insert(
        "Reasoner".to_owned(),
        ProviderModelMetadata {
            source: "lmstudio".to_owned(),
            name: Some("Reasoner".to_owned()),
            model_type: Some("llm".to_owned()),
            tool_call: Some(true),
            reasoning: Some(true),
            ..ProviderModelMetadata::default()
        },
    );
    let mut fallback_meta = BTreeMap::new();
    fallback_meta.insert(
        "Writer".to_owned(),
        ProviderModelMetadata {
            source: "lmstudio".to_owned(),
            name: Some("Writer".to_owned()),
            model_type: Some("llm".to_owned()),
            tool_call: Some(true),
            reasoning: Some(false),
            ..ProviderModelMetadata::default()
        },
    );

    let mut providers = app.state().services.providers.all();
    providers.retain(|p| p.id != "provider_primary" && p.id != "provider_fallback");
    providers.push(Provider {
        id: "provider_primary".to_owned(),
        kind: "openai".to_owned(),
        label: "Primary service".to_owned(),
        base_url: base_url.clone(),
        models: vec!["Reasoner".to_owned()],
        model_metadata: Some(primary_meta),
        default_model: Some("Reasoner".to_owned()),
        needs_key: false,
        deployment: Some("local".to_owned()),
        has_key: false,
        ..Provider::default()
    });
    providers.push(Provider {
        id: "provider_fallback".to_owned(),
        kind: "openai".to_owned(),
        label: "Fallback service".to_owned(),
        base_url,
        models: vec!["Writer".to_owned()],
        model_metadata: Some(fallback_meta),
        default_model: Some("Writer".to_owned()),
        needs_key: false,
        deployment: Some("local".to_owned()),
        has_key: false,
        ..Provider::default()
    });
    app.state().services.providers.set(providers);
}

fn read_settings(app: &AppHarness, routine_id: &str) -> Value {
    let request = json!({ "botId": BOT_ID, "routineId": routine_id });
    invoke_bot(&app.state().services.bots.handlers, "bots:routineModels:read", request).expect("routine model")
}

/// Opens the Bot's own Routines tab, which reads from the running routine host.
fn open_routines(app: &mut AppHarness) {
    app.h.update(|s, _| {
        s.open_bot_route(BOT_ID);
        s.bots_ui.panel_open = true;
        s.bots_ui.panel_tab = "routines".to_owned();
    });
    app.state().services.bots.load_panel_async(BOT_ID, BotPanelPart::of_tab("routines"));
    app.wait_until("the routine is listed", |a| a.button("Model for Morning review").is_some());
}

fn open_model_dialog(app: &mut AppHarness) {
    app.click_button("Model for Morning review");
    app.wait_until("the routine's model is read", |a| a.button("Save model").is_some());
}

/// Chooses `model` with the chooser called `label` (`BotModelPicker`, `bot-routine-models.tsx`).
fn choose_model(app: &mut AppHarness, label: &str, model: &str) {
    app.click_key(if label == "Primary model" { "rm-primary-btn" } else { "rm-fallback-btn" });
    app.wait_until("the models are offered", |a| a.starting_with("option", model).is_some());
    app.click_starting("option", model);
}

/// ts: a routine model and its explicit fallback can be saved from the Routines tab with responsive controls
#[test]
fn a_routine_model_and_its_explicit_fallback_can_be_saved_from_the_routines_tab_with_responsive_controls() {
    let mut app = AppHarness::launch(Options::default().with_platform(Platform::MacOs));
    app.finish_lm_studio_onboarding();
    configure_two_local_providers(&app);

    // Create the real Bot through DesktopBots' application service (canonical chat + policy).
    app.wait_until("Bot capability store initialized", |a| a.state().services.bots.access_notice().is_ok());
    app.state().services.bots.acknowledge_notice("continue_full", false).expect("acknowledge full access notice");
    app.state()
        .services
        .bots
        .runtime
        .app_service
        .create_bot(CreateBotApplicationInput {
            audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
            bot_id: Some(BOT_ID.to_owned()),
            bot: BotCreateInput::new("Model Helper", "Chooses routine models."),
            preset_id: None,
            source: Some("test".to_owned()),
            access: None,
            grant_full_web_search: true,
        })
        .expect("create Model Helper");
    assert_eq!(
        app.state().services.bots.get_bot(BOT_ID).expect("get Bot").map(|b| b.name),
        Some("Model Helper".to_owned())
    );

    // Create the real scheduled routine through the running DesktopBotEventRoutinesHost.
    let routine_host = host_for_profile(&app.state().paths.user_data).expect("desktop routine host started at launch");
    let routine = routine_host
        .routines()
        .create(BotRoutineCreateInput {
            bot_id: BOT_ID.to_owned(),
            name: "Morning review".to_owned(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".to_owned() },
            prompt: "Review the morning updates.".to_owned(),
            timezone: Some("UTC".to_owned()),
            source_proposal_id: None,
            wake_up: None,
            enabled: Some(true),
        })
        .expect("create Morning review routine");
    let routine_id = routine.id.clone();

    open_routines(&mut app);
    open_model_dialog(&mut app);
    // `bot-routine-models.tsx:322`.
    assert!(app.role("dialog", "Model for Morning review").is_some());
    crate::bot_side_panel::look::snap(&mut app, "routine-model");
    let initial = read_settings(&app, &routine_id);
    assert_eq!(initial["selection"], json!({ "mode": "inherit" }));
    assert!(initial.get("lastMutationId").is_none_or(Value::is_null), "nothing was saved yet: {initial}");

    // A routine model and its thinking come from the live catalog.
    app.click_key("rm-mode");
    app.click_key("rm-mode-list-selected");
    choose_model(&mut app, "Primary model", "Reasoner");
    app.click_key("rm-primary-thinking");
    app.click_key("rm-primary-thinking-list-high");
    assert!(!app.is_disabled("button", "Save model"));

    // A fallback is never chosen for the person: Save waits until they pick one.
    app.click_key("rm-fallback-switch");
    assert!(app.has_state("switch", "Allow a fallback I choose", "checked"));
    assert!(app.is_disabled("button", "Save model"));
    // The dialog is longer than the window, so the person scrolls to the last choices.
    app.h.update(|_, tx| tx.scroll_into_view("rm-fallback-row".to_owned()));
    app.pump();
    choose_model(&mut app, "Fallback model", "Writer");
    assert!(!app.is_disabled("button", "Save model"));

    for width in [1280.0_f32, 600.0, 390.0] {
        app.resize((width, 900.0));
        for key in ["rm-save-btn", "rm-mode", "bot-routine-model-dialog"] {
            // The panel glides to its new place after a resize.
            app.wait_until(&format!("{key} fits a {width} window"), |a| {
                a.h.by_key(key).is_some_and(|node| {
                    let [x, _, w, _] = node.info.rect;
                    x >= -1.0 && x + w <= width + 1.0
                })
            });
        }
    }
    app.resize((1280.0, 900.0));

    app.click_key("rm-save-btn");
    app.wait_until("the saved status", |a| a.has_text(SAVED_MESSAGE));
    let saved = read_settings(&app, &routine_id);
    // Choices are saved by the catalog's own ids.
    let catalog = app
        .state()
        .bots_ui
        .routine_model_dialog
        .as_ref()
        .and_then(|dialog| dialog.catalog.clone())
        .expect("the dialog's catalog");
    let choice = |service: &str, model: &str, thinking: &str| {
        let provider = catalog.providers.iter().find(|p| p.label == service).expect("the provider is offered");
        let model = provider.models.iter().find(|m| m.label == model).expect("the model is offered");
        json!({ "providerId": provider.id, "modelId": model.id, "thinkingLevel": thinking })
    };
    let expected = json!({
        "mode": "selected",
        "primary": choice("Primary service", "Reasoner", "high"),
        "fallback": choice("Fallback service", "Writer", "off"),
    });
    assert_eq!(saved["selection"], expected);
    assert_ne!(saved["revision"], initial["revision"]);
    let mutation_id = saved["lastMutationId"].as_str().expect("the host keeps the change's identity").to_owned();
    let slot = ChangeSlot::RoutineModel { routine_id: routine_id.clone() };
    let pending = Arc::clone(&app.state().services.bots.runtime.pending_changes);
    assert_eq!(pending.waiting(BOT_ID, &slot), Ok(Vec::new()), "a confirmed change isn't kept");

    // The same change sent again is recognised; another one against the old revision is refused.
    let mut request = json!({
        "botId": BOT_ID,
        "routineId": routine_id,
        "mutationId": mutation_id,
        "expectedRevision": initial["revision"],
        "catalogRevision": catalog.revision,
        "selection": expected,
    });
    let handlers = Arc::clone(&app.state().services.bots.handlers);
    let replay = invoke_bot(&handlers, "bots:routineModels:save", request.clone()).expect("replay");
    assert_eq!((&replay["ok"], &replay["replayed"]), (&json!(true), &json!(true)));
    assert_eq!(replay["settings"]["revision"], saved["revision"]);
    request["mutationId"] = json!(STALE_MUTATION_ID);
    let conflict = invoke_bot(&handlers, "bots:routineModels:save", request.clone()).expect("conflict reply");
    assert_eq!((&conflict["ok"], &conflict["code"]), (&json!(false), &json!("conflict")));

    // A run that fell back says which model it used, and why.
    let now_ms = app.state().env.clock.now_ms();
    let routine_models = Arc::clone(&app.state().services.bots.runtime.routine_models);
    let claim = routine_models
        .claim(
            BOT_ID,
            &BotRoutineClaimInput {
                request_id: "run_morning_fallback".to_owned(),
                peer_origin: None,
                routine_origin: Some(BotRoutineInputOrigin {
                    version: 1,
                    bot_id: BOT_ID.to_owned(),
                    routine_id: routine_id.clone(),
                    run_id: "run_morning_fallback".to_owned(),
                    kind: "scheduled".to_owned(),
                    model_authored_prompt: false,
                }),
                connector_server_id: None,
                connector_restriction: None,
                scheduled_for: Some(now_ms - 120_000),
                timezone: Some("UTC".to_owned()),
                retry_of: None,
                expected_choice_hash: None,
            },
        )
        .expect("claim routine execution");
    routine_models.select_fallback(BOT_ID, &claim.id, "model_unavailable").expect("select explicit fallback");
    routine_models.started(BOT_ID, &claim.id).expect("mark routine run started");

    app.click_key("rm-close");
    open_model_dialog(&mut app);
    app.wait_until("the run's models are shown", |a| {
        a.has_text_containing("Chosen Reasoner · Primary service · High thinking")
            && a.has_text_containing("Used Writer")
            && a.has_text_containing("Configured fallback used because the primary model was unavailable.")
    });

    // E2E profiles must never touch the host Keychain.
    let head = app.state().services.bots.runtime.profile_dir.join("bot-service").join(BOT_CAPABILITY_STATE_HEAD_FILE);
    assert!(!head.exists(), "an e2e profile must never write a host Keychain rollback checkpoint");

    // Aiden closes with a change sent but never answered. The next launch offers that same change.
    request["expectedRevision"] = saved["revision"].clone();
    request["selection"] = json!({ "mode": "inherit" });
    pending
        .record(BOT_ID, &slot, STALE_MUTATION_ID, &request, app.state().env.clock.now_ms(), Attempt::First)
        .expect("saved before it is sent");
    let mut app = app.relaunch();
    app.wait_until("providers loaded after restart", |a| a.state().providers.loaded);
    configure_two_local_providers(&app);
    app.wait_until("Bots are ready after the restart", |a| a.state().services.bots.access_notice().is_ok());
    assert_eq!(read_settings(&app, &routine_id)["selection"], expected, "the saved choice survives a restart");
    open_routines(&mut app);
    open_model_dialog(&mut app);
    assert!(app.is_disabled("button", "Save model"), "nothing else is saved until it is confirmed");
    app.click_button("Retry saved request");
    app.wait_until("the change is confirmed", |a| {
        a.button("Retry saved request").is_none() && a.has_text(SAVED_MESSAGE)
    });
    let retried = read_settings(&app, &routine_id);
    assert_eq!(retried["selection"], json!({ "mode": "inherit" }));
    assert_eq!(retried["lastMutationId"], STALE_MUTATION_ID);
}

//! What reaches a Bot's computer in the real app: its turns, its routines, the Computer tab and the
//! cards. Once with Set up done, and once as the app ships, with computers that Electron set up.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use aiden_bot_computers::shared::{
    BOT_COMPUTER_SET_UP_OFF, BOT_COMPUTER_SHARED_ID, BotComputerRunState, BotComputersStatus,
};
use aiden_bot_computers::types::BotComputerStartReason;
use aiden_bot_computers::vm_names::BOT_COMPUTER_SHARED_VM;
use aiden_bot_runtime::bot_handoffs::BotHandoffRequest;
use aiden_bot_runtime::contracts::{BotHandoffKind, BotHandoffSource, BotHandoffTarget, HandoffOpenUrl};
use aiden_bots::application_service::{AppBotAccessUpdate, CreateBotApplicationInput};
use aiden_bots::capability::shared::{BotCustomSelection, BotFileScopeKind};
use aiden_bots::scheduled_routines::{BotRoutineCreateInput, BotRoutineRunNowInput, BotRoutineSchedule};
use aiden_bots::settings_changes::BotSettingsChangeContext;
use aiden_bots::types::BotCreateInput;
use aiden_core::Platform;
use aiden_desktop::bots::routine_events::host_for_profile;
use aiden_desktop::bots::runtime::DESKTOP_AUDIENCE_ID;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_feature_settings::bot_computers::{REMOVE_CONFIRM_KEY, REMOVE_EVERYTHING_KEY, SET_UP_KEY};
use aiden_settings_core::SettingsSection;
use serde_json::{Value, json};

use crate::bot_computers::fakes::{Computers, GUEST_ANSWER, GUEST_COMMAND, World, electron_state};

const BOT_ID: &str = "bot-planner";

fn app_with_planner() -> AppHarness {
    let app = app_ready_for_bots();
    create_planner(&app, None);
    app
}

fn app_ready_for_bots() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_platform(Platform::MacOs));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    app.wait_until("the Bot store", |a| a.state().services.bots.access_notice().is_ok());
    app.state().services.bots.acknowledge_notice("continue_full", false).expect("full access");
    app
}

fn create_planner(app: &AppHarness, access: Option<AppBotAccessUpdate>) {
    let input = CreateBotApplicationInput {
        audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
        bot_id: Some(BOT_ID.to_owned()),
        bot: BotCreateInput::new("Planner", "Plans meals").description("Plans meals"),
        access,
        grant_full_web_search: false,
        preset_id: None,
        source: Some("e2e".to_owned()),
    };
    app.state().services.bots.runtime.app_service.create_bot(input).unwrap();
}

fn status(app: &AppHarness) -> BotComputersStatus {
    app.state().services.bot_computers.status_snapshot().unwrap().unwrap()
}

fn open_planner(app: &mut AppHarness) {
    app.click_role("button", "Bots");
    app.wait_until("Planner", |a| a.button("Planner").is_some());
    app.click_button("Planner");
    app.wait_until("Planner's chat", |a| {
        a.state().bots_ui.chat_pane.snapshot().is_some() && a.role("textbox", "Message Planner").is_some()
    });
}

/// The model asks for one command in the Bot's computer when it reads `prompt`.
fn script_command(app: &AppHarness, prompt: &str) -> aiden_fake_provider::ToolScenarioHandle {
    let aiden_json::Value::Object(arguments) = aiden_json::json!({ "command": GUEST_COMMAND }) else {
        unreachable!("object literal")
    };
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall { name: "computer_shell".to_owned(), arguments }],
            final_text: "Looked.".to_owned(),
        })
        .expect("script the turn")
}

fn run_routine(app: &AppHarness, prompt: &str) {
    let routines = host_for_profile(&app.paths().user_data).expect("the routine host");
    let routine = routines
        .routines()
        .create(BotRoutineCreateInput {
            bot_id: BOT_ID.to_owned(),
            name: "Look around".to_owned(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".to_owned() },
            prompt: prompt.to_owned(),
            timezone: Some("UTC".to_owned()),
            source_proposal_id: None,
            wake_up: None,
            enabled: Some(true),
        })
        .expect("create the routine");
    let run = BotRoutineRunNowInput { bot_id: BOT_ID.to_owned(), routine_id: routine.id, expected_updated_at: None };
    routines.routines().run_now(run).expect("run it now");
}

/// A Bot with a computer gets its tools without a restart once Set up is done, in chat and in a
/// routine; its first command starts the computer, and the answer comes from inside.
#[test]
fn a_bots_command_starts_its_computer_and_runs_there() {
    let mut app = app_with_planner();
    let computers = Computers::install(&mut app, World::default());
    let service = Arc::clone(&app.state().services.bot_computers);
    crate::open_settings_section(&mut app, SettingsSection::BotComputers);
    app.click_key(SET_UP_KEY);
    app.wait_until("the base", |_| service.base_ready());
    assert!(!service.bot_has_computer(BOT_ID));
    let host = service.host();
    service.handle().unwrap().block_on(async move { host.give(BOT_ID).await }).unwrap();
    assert!(service.bot_has_computer(BOT_ID));
    let runs = || computers.calls.lume("run").into_iter().filter(|name| name == BOT_COMPUTER_SHARED_VM).count();
    assert_eq!(runs(), 0, "giving one doesn't start it");

    app.click_button("Back to app");
    open_planner(&mut app);
    let prompt = "What does your computer run?";
    let turn = script_command(&app, prompt);
    app.fill("bcp-composer", prompt);
    app.press("Enter");
    app.wait_until("Planner's answer", |_| turn.state().completed || turn.state().error.is_some());
    let played = turn.state();
    assert_eq!((played.error.as_deref(), played.issued_tool_names.len()), (None, 1), "{played:?}");
    assert!(Value::from(&played.results[0].1).to_string().contains(GUEST_ANSWER), "{played:?}");
    assert_eq!(runs(), 1);
    app.wait_until("it running", |a| status(a).computers[0].state == BotComputerRunState::Running);

    let prompt = "Look at your computer every morning.";
    let routine = script_command(&app, prompt);
    run_routine(&app, prompt);
    app.wait_until("the routine's answer", |_| routine.state().completed || routine.state().error.is_some());
    let played = routine.state();
    assert_eq!(played.error, None, "{played:?}");
    assert!(Value::from(&played.results[0].1).to_string().contains(GUEST_ANSWER), "{played:?}");
    assert_eq!(runs(), 1, "it was running already");
    service.shutdown();
}

/// As the app ships, a computer that Electron set up starts for nobody: its Bot isn't offered it in a
/// chat or a routine, and the Computer tab, a sign-in card and the tools' own services are refused.
/// Remove everything still removes it.
#[test]
fn a_computer_electron_set_up_starts_for_nobody_while_set_up_is_off() {
    let mut app = app_with_planner();
    let saved = electron_state();
    let computers = Computers::install_over(&mut app, World { set_up_off: true, ..World::default() }, Some(&saved));
    let service = Arc::clone(&app.state().services.bot_computers);
    let quiet = |when: &str| computers.calls.assert_untouched(when);
    assert!(service.bot_has_computer(BOT_ID), "Electron gave Planner one");
    // main host.ts:2378-2380: a base that is there counts as set up; only its use is off.
    assert!(service.base_ready() && !service.bot_can_use_computer(BOT_ID));

    open_planner(&mut app);
    for (at, prompt) in ["What does your computer run?", "Look at your computer every morning."].iter().enumerate() {
        let turn = script_command(&app, prompt);
        if at == 0 {
            app.fill("bcp-composer", prompt);
            app.press("Enter");
        } else {
            run_routine(&app, prompt);
        }
        app.wait_until("the answer", |_| turn.state().completed || turn.state().error.is_some());
        let error = turn.state().error.expect("no computer_shell to call");
        assert!(error.contains("did not advertise required tool computer_shell"), "{error}");
        quiet(prompt);
    }

    // Picking the computer starts nothing while Set up is off, and Start and Try again are refused.
    app.click_button("Show panel");
    app.wait_until("the computer's card", |a| a.h.by_key("bot-computer-card").is_some());
    app.click_key("bot-computer-card");
    app.wait_until("Start", |a| a.button("Start").is_some());
    quiet("the computer's card");
    app.click_button("Start");
    app.wait_until("why it stays off", |a| a.has_text_containing(BOT_COMPUTER_SET_UP_OFF));
    quiet("Start in the Computer view");
    app.click_button("Try again");
    app.wait_until("why it still stays off", |a| {
        a.has_text_containing(BOT_COMPUTER_SET_UP_OFF) && a.button("Try again").is_some()
    });
    quiet("Try again in the Computer view");

    let runtime = Arc::clone(&app.state().services.bots.runtime);
    let waiting = runtime.handoffs.request(BotHandoffRequest {
        bot_id: BOT_ID.to_owned(),
        wait_id: "wait-sign-in".to_owned(),
        tool_call_id: "call-sign-in".to_owned(),
        kind: BotHandoffKind::SignIn,
        action: "Sign in to the shop".to_owned(),
        why: None,
        open: Some(HandoffOpenUrl { url: "https://shop.example/sign-in".to_owned() }),
        origin: None,
        target: Some(BotHandoffTarget::Computer),
        source: BotHandoffSource::Tool,
        rule: None,
        browser_target: None,
        signal: None,
    });
    let open = json!({ "botId": BOT_ID, "waitId": "wait-sign-in" });
    let opened =
        crate::bot_routine_models::invoke_bot(&app.state().services.bots.handlers, "bots:openHandoff", open).unwrap();
    assert_eq!(opened["opened"], "none");
    quiet("a sign-in card");
    drop(waiting);

    let tools = service.tool_services();
    let refused = service.handle().unwrap().block_on(async move {
        let screen = tools.sessions.screen(BOT_ID, BotComputerStartReason::Tool, None).await.err();
        (tools.host.ensure_running(BOT_ID, BotComputerStartReason::Routine, None, None).await.err(), screen.is_some())
    });
    assert_eq!((refused.0.unwrap().message.as_str(), refused.1), (BOT_COMPUTER_SET_UP_OFF, true));
    let changes = Arc::clone(&app.state().services.bots.runtime.services.settings_changes);
    let owner = BotSettingsChangeContext { owner: true, read_outside: false, append: Some(&|_: &str, _| Ok(())) };
    let new_one = json!({ "computer": { "kind": "new", "name": "Another" } });
    let asked = changes.call(BOT_ID, &new_one, &owner).unwrap_err().to_string();
    assert_eq!(asked, BOT_COMPUTER_SET_UP_OFF);
    let host = service.host();
    let given = service.handle().unwrap().block_on(async move { host.give("bot-new").await });
    assert_eq!(given.unwrap_err().message, BOT_COMPUTER_SET_UP_OFF);
    quiet("a tool call that got through, `update_bot` and Give");
    let kept = status(&app);
    assert_eq!((kept.vms.len(), kept.computers.len()), (2, 2), "nothing Electron saved is lost");
    assert!(kept.vms.iter().any(|vm| vm.id == BOT_COMPUTER_SHARED_ID));

    app.click_button("Back to Aiden");
    crate::open_settings_section(&mut app, SettingsSection::BotComputers);
    app.wait_until("Remove everything", |a| a.h.by_key(REMOVE_EVERYTHING_KEY).is_some());
    super::click_down_the_page(&mut app, REMOVE_EVERYTHING_KEY);
    app.wait_until("the question", |a| a.h.by_key(REMOVE_CONFIRM_KEY).is_some());
    app.click_key(REMOVE_CONFIRM_KEY);
    app.wait_until("nothing left", |a| status(a).vms.is_empty() && status(a).computers.is_empty());
    assert!(!service.bot_has_computer(BOT_ID));
    assert!(computers.calls.lume("run").is_empty());
    service.shutdown();
}

/// A Bot whose own Custom access names the computer keeps working while Set up is off: it chats and
/// its routines run, only without the computer, and its saved access stays as it was
/// (main bot-capability-services-main.ts:306-310: the base alone decides whether the access is valid).
#[test]
fn custom_access_to_a_computer_stays_valid_while_set_up_is_off() {
    let mut app = app_ready_for_bots();
    let saved = electron_state();
    let computers = Computers::install_over(&mut app, World { set_up_off: true, ..World::default() }, Some(&saved));
    let service = Arc::clone(&app.state().services.bot_computers);
    let runtime = Arc::clone(&app.state().services.bots.runtime);
    let catalog = runtime.capability_catalog_snapshot().unwrap();
    let provider = catalog.catalog.providers.iter().find(|provider| !provider.models.is_empty()).unwrap();
    let computer = catalog.resources.other_capabilities.iter().find(|other| other.kind == "computer").unwrap();
    let home = catalog.catalog.file_scopes.iter().find(|scope| scope.kind == BotFileScopeKind::BotHome).unwrap();
    let access = AppBotAccessUpdate {
        access_mode: "custom".to_owned(),
        catalog_revision: catalog.catalog.revision.clone(),
        confirmed_foreground: None,
        web_search_enabled: None,
        provider_id: None,
        model_id: None,
        vision_model: None,
        custom: Some(BotCustomSelection {
            provider_id: provider.id.clone(),
            model_id: provider.models[0].id.clone(),
            file_scope_ids: vec![home.id.clone()],
            shell_enabled: false,
            connection_ids: Vec::new(),
            skill_ids: Vec::new(),
            other_capability_ids: vec![computer.option.id.clone()],
        }),
    };
    create_planner(&app, Some(access));
    let access = || format!("{:?}", runtime.app_service.bot_access(BOT_ID).unwrap());
    let before = access();
    assert!(before.contains(&computer.option.id), "{before}");

    open_planner(&mut app);
    for (at, prompt) in ["What does your computer run?", "Look at your computer every morning."].iter().enumerate() {
        let turn = script_command(&app, prompt);
        if at == 0 {
            app.fill("bcp-composer", prompt);
            app.press("Enter");
        } else {
            run_routine(&app, prompt);
        }
        // The model was asked, so the turn ran; it was only never offered the computer.
        app.wait_until("the turn to reach the model", |_| turn.state().completed || turn.state().error.is_some());
        let error = turn.state().error.expect("no computer_shell to call");
        assert!(error.contains("did not advertise required tool computer_shell"), "{error}");
    }
    assert_eq!(access(), before, "the saved access stays as it was");
    computers.calls.assert_untouched("a turn while Set up is off");
    service.shutdown();
}

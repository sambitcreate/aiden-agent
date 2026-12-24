//! The person's hooks on a Bot routine's end, through the app's own routine host.

use aiden_bots::application_service::CreateBotApplicationInput;
use aiden_bots::scheduled_routines::{BotRoutineCreateInput, BotRoutineRunNowInput, BotRoutineSchedule};
use aiden_bots::types::BotCreateInput;
use aiden_desktop::bots::routine_events::host_for_profile;
use aiden_desktop::bots::runtime::DESKTOP_AUDIENCE_ID;
use aiden_e2e::{AppHarness, Options};
use serde_json::{Value, json};

const BOT: &str = "bot-hooked";

/// rust-only: a finished routine runs the Bot's RoutineRun hook in the Bot's folder with what happened
/// (scheduled-bot-routines.ts:214-259, scheduled-bot-routines-main.ts:149-154)
#[test]
fn a_finished_routine_runs_the_bots_hook_in_its_folder() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app.wait_until("the Bot store", |a| a.state().services.bots.access_notice().is_ok());
    let runtime = std::sync::Arc::clone(&app.state().services.bots.runtime);
    app.state().services.bots.acknowledge_notice("continue_full", false).expect("acknowledge full access");
    runtime
        .app_service
        .create_bot(CreateBotApplicationInput {
            audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
            bot_id: Some(BOT.to_owned()),
            bot: BotCreateInput::new("Ada", "Writes the digest."),
            preset_id: None,
            source: Some("e2e".to_owned()),
            access: None,
            grant_full_web_search: false,
        })
        .expect("create the Bot");
    let tokio = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    let saved = tokio.block_on(app.state().hooks.save_hook(aiden_hooks::HookProposalInput {
        scope: aiden_hooks::HookScope::Bot { bot_id: BOT.to_owned() },
        event: "RoutineRun".to_owned(),
        matcher: None,
        handler: Some(json!({ "type": "command", "command": "cat > told.tmp && mv told.tmp told.json" })),
        name: None,
        existing_id: None,
        delete: false,
        origin: aiden_hooks::HookOrigin::Owner,
    }));
    assert!(saved.is_ok_and(|hook| hook.is_some()), "the owner's hook saves");
    let routines = host_for_profile(&app.state().paths.user_data).expect("the routine host");
    let routine = routines
        .routines()
        .create(BotRoutineCreateInput {
            bot_id: BOT.to_owned(),
            name: "Digest".to_owned(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".to_owned() },
            prompt: "Write the digest.".to_owned(),
            timezone: Some("UTC".to_owned()),
            source_proposal_id: None,
            wake_up: None,
            enabled: Some(true),
        })
        .expect("create the routine");
    let run =
        BotRoutineRunNowInput { bot_id: BOT.to_owned(), routine_id: routine.id.clone(), expected_updated_at: None };
    routines.routines().run_now(run).expect("run it now");

    let folder = runtime.managed_workspace.resolve(BOT).expect("the Bot's folder").home_path;
    let file = std::path::Path::new(&folder).join("told.json");
    app.wait_until("the hook ran", |_| file.exists());
    let told: Value = serde_json::from_str(&std::fs::read_to_string(&file).expect("told.json")).expect("its JSON");
    assert_eq!(
        (&told["hook_event_name"], &told["routine_id"], &told["result"], &told["trigger"]),
        (&json!("RoutineRun"), &json!(routine.id), &json!("success"), &json!("manual"))
    );
    assert!(runtime.schedule_store.runs(&routine.id).iter().any(|run| json!(run.id) == told["run_id"]));
}

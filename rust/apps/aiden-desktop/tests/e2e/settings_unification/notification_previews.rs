//! One rule for the text of the banners of scheduled tasks, Bots and goals (#1197,
//! `main/services/os-notification-main.ts` at 949c8031c2), with a recording banner service.
//! rust-only: main has unit tests of the rule alone. The senders here are the running app's:
//! a goal a reviewer ends, a task a person runs, a Bot's message, a routine's result, a hand-off and an access card.

use std::sync::Arc;

use aiden_bot_runtime::bot_access_requests::{BotAccessChoice, BotAccessRequestInput, BotAccessTarget};
use aiden_bot_runtime::bot_handoffs::BotHandoffRequest;
use aiden_bot_runtime::contracts::{BotAccessAuthorization, BotHandoffKind, BotHandoffSource};
use aiden_bots::BotCreateInput;
use aiden_bots::delivery::{BotDeliveryClass, BotDeliveryInput, BotDeliveryOutcome};
use aiden_bots::plans::model::AccessIdentity;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, ToolScenario, read_optional_json};
use aiden_feature_scheduled::ScheduledViewHost as _;
use aiden_json::Value;
use aiden_settings_core::SettingsSection;
use aiden_shell_core::route::Route;

use crate::bot_access_requests::{fresh_owner, spawn_access_request};
use crate::bots_starter::create_app_bot;
use crate::goal_loop_wiring::REVIEW_PROMPT;
use crate::open_settings_section;
use crate::scheduled_storage_mcp::save_scheduled_task;

const BOT: &str = "bot-ada";
const SWITCH: &str = "Message previews";
/// Made up, in the shape the redactor knows.
const KEY: &str = "ghp_1234567890abcdef1234567890abcdef1234";

type Banner = (String, String);

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.wait_until("the Bots are ready", |a| a.state().services.bots.access_notice().is_ok());
    app.state().services.bots.acknowledge_notice("continue_full", false).expect("the access notice");
    create_app_bot(&app, BOT, BotCreateInput::new("Ada", "You are Ada."));
    app
}

fn private_text(subject: &str) -> String {
    format!("**{subject}** with `{KEY}`\nBalance: $912,400")
}

/// The banner of a goal that ends while its chat is off screen.
fn goal_banner(app: &mut AppHarness) -> Banner {
    let verdict = aiden_json::json!({ "verdict": "done", "reason": private_text("Rotated") });
    app.provider
        .answer_tool_free_completions(REVIEW_PROMPT, &aiden_json::to_string(&verdict), None)
        .expect("script the reviewer");
    app.send("/goal Rotate the deploy key");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.provider.hold_completions();
    app.h.update(|s, _| s.navigate(Route::Home));
    app.pump();
    app.provider.release_completions();
    app.wait_until("the goal's banner", |a| !a.state().goals.engine.notifications().is_empty());
    let shown = app.state().goals.engine.notifications().remove(0);
    (shown.title, shown.body)
}

/// The banner of a scheduled task a person runs now.
fn task_banner(app: &mut AppHarness) -> Banner {
    let prompt = "Read the account for the payroll sync.";
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: Vec::new(),
            final_text: private_text("Synced"),
        })
        .expect("script the task's reply");
    let (id, _) = save_scheduled_task(app, "Payroll sync", prompt);
    app.h.update(|s, _| s.scheduled_run_now(id.clone()));
    app.wait_until("the task's banner", |a| !a.state().scheduled_notifications().is_empty());
    app.state().scheduled_notifications()[0].clone()
}

/// The banners of a Bot's message, its routine's result, its hand-off and its access card, in this order.
fn bot_banners(app: &mut AppHarness) -> [Banner; 4] {
    let runtime = Arc::clone(&app.state().services.bots.runtime);
    let services = &runtime.services;
    services.set_window_focused(false);
    services.clear_recorded_banners();
    for (class, subject) in [(BotDeliveryClass::Digest, "Drafted"), (BotDeliveryClass::RoutineResult, "Checked")] {
        let sent = services.delivery_funnel.deliver(&BotDeliveryInput {
            bot_id: BOT.to_owned(),
            class,
            required_capability: None,
            dedupe_key: subject.to_owned(),
            title: "Ada".to_owned(),
            body: private_text(subject),
            status: "succeeded".to_owned(),
            routine_task: None,
            request_id: None,
            chat_id: None,
            quiet: None,
            publication: None,
        });
        assert_eq!(sent.expect("delivered"), BotDeliveryOutcome::Sent);
    }
    let handoffs = Arc::clone(&runtime.handoffs);
    let background = app.state().services.background.as_ref().expect("a background runtime").runtime.handle().clone();
    let waiting = background.spawn(async move {
        handoffs
            .request(BotHandoffRequest {
                bot_id: BOT.to_owned(),
                wait_id: "wait-code".to_owned(),
                tool_call_id: "call-code".to_owned(),
                kind: BotHandoffKind::Action,
                action: private_text("Approve"),
                why: None,
                open: None,
                origin: None,
                target: None,
                source: BotHandoffSource::Tool,
                rule: None,
                browser_target: None,
                signal: None,
            })
            .await
    });
    app.wait_until("the hand-off's banner", |_| services.recorded_banners().len() == 3);
    // An access card waits in a store of its own and has its own notifier.
    let card = folder_card(format!("Taxes `{KEY}`"));
    let asked = spawn_access_request(app, card);
    app.wait_until("the access card's banner", |_| services.recorded_banners().len() == 4);
    waiting.abort();
    drop(asked);
    let banners: Vec<Banner> = services.recorded_banners().into_iter().map(|b| (b.title, b.body)).collect();
    banners.try_into().expect("four banners")
}

fn folder_card(label: String) -> BotAccessRequestInput {
    let choices = vec![BotAccessChoice::NotNow, BotAccessChoice::Once];
    BotAccessRequestInput {
        bot_id: BOT.to_owned(),
        tool_call_id: "call-taxes".to_owned(),
        logical_request_id: "logical-taxes".to_owned(),
        target: BotAccessTarget::Folder,
        label,
        place: Some("~/Documents/Taxes".to_owned()),
        why: "To read the receipts.".to_owned(),
        choices: choices.clone(),
        approval_count: None,
        authorization: BotAccessAuthorization {
            policy_revision: "revision".to_owned(),
            request_ids: vec!["call-taxes".to_owned()],
            target: BotAccessTarget::Folder,
            root: "/Documents/Taxes".to_owned(),
            identity: Some(AccessIdentity { device: "1".to_owned(), inode: "2".to_owned() }),
            root_id: None,
            choices,
            inventory_revision: None,
        },
        grant: None,
        owner: Some(fresh_owner()),
        signal: None,
    }
}

fn banner(title: &str, body: &str) -> Banner {
    (title.to_owned(), body.to_owned())
}

/// The choice made in Settings > Notifications outlives a restart, is saved under Electron's key,
/// and leaves no text of any sender.
#[test]
fn with_message_previews_turned_off_in_settings_every_banner_shows_only_its_phrase() {
    let mut app = launched();
    open_settings_section(&mut app, SettingsSection::Notifications);
    assert!(app.has_state("switch", SWITCH, "checked"), "on unless turned off");
    assert!(app.has_text("Drafted the Q3 summary — ready for your review."));
    app.click_role("switch", SWITCH);
    app.wait_until("the picture without text", |a| a.has_text("Needs your input"));
    assert!(!app.has_state("switch", SWITCH, "checked"));
    let settings = read_optional_json(&app.paths().user_data.join("settings.json")).expect("saved settings");
    let saved = settings.get("settings").and_then(|s| s.get("notificationPreviews")).and_then(Value::as_bool);
    assert_eq!(saved, Some(false));

    let mut app = app.relaunch();
    open_settings_section(&mut app, SettingsSection::Notifications);
    assert!(!app.has_state("switch", SWITCH, "checked"), "the choice outlives a restart");
    app.click_button("Back to app");
    assert_eq!(goal_banner(&mut app), banner("Goal done", "New update in chat"));
    assert_eq!(task_banner(&mut app), banner("Payroll sync", "New update in chat"));
    let (update, waits) = (banner("Ada", "New update in chat"), banner("Ada", "Needs your input"));
    assert_eq!(bot_banners(&mut app), [update.clone(), update, waits.clone(), waits]);
}

#[test]
fn with_message_previews_on_no_banner_shows_markdown_or_a_key() {
    let mut app = launched();
    let goal = goal_banner(&mut app);
    let task = task_banner(&mut app);
    let [message, routine, handoff, access] = bot_banners(&mut app);
    assert!(access.1.starts_with("Ada needs you to: use Taxes [REDACTED"), "{access:?}");
    assert!(!access.1.contains("1234567890") && !access.1.contains('`'), "{access:?}");
    for ((title, body), (sender, start)) in [goal, task, message, routine, handoff].into_iter().zip([
        ("Goal done", "Rotated with [REDACTED"),
        ("Payroll sync", "Synced with [REDACTED"),
        ("Ada", "Drafted with [REDACTED"),
        ("Ada", "Checked with [REDACTED"),
        ("Ada", "Ada needs you to: Approve with [REDACTED"),
    ]) {
        assert_eq!(title, sender);
        assert!(body.starts_with(start) && body.contains("Balance: $912,400"), "{sender}: {body}");
        assert!(!body.contains("1234567890") && !body.contains(['*', '`', '\n']), "{sender}: {body}");
        assert!(body.chars().count() <= 120, "{sender}: {body}");
    }
}

/// Main fails closed when the setting cannot be read (`os-notification-main.ts`).
#[test]
fn a_damaged_settings_file_leaves_no_text_in_a_banner() {
    let mut app = launched().relaunch_with(|profile| {
        std::fs::write(profile.paths.user_data.join("settings.json"), r#"{"settings":{"notificationPreviews":fal"#)
            .expect("a damaged file");
    });
    app.wait_until("the Bots are ready", |a| a.state().services.bots.access_notice().is_ok());
    let (update, waits) = (banner("Ada", "New update in chat"), banner("Ada", "Needs your input"));
    assert_eq!(bot_banners(&mut app), [update.clone(), update, waits.clone(), waits]);
}

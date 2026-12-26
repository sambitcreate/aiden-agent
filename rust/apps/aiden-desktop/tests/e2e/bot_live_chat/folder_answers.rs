//! What the person answers on a Bot's folder card is remembered: from the window, from a phone, and
//! after a crash (`answerBotAccessRequest` in `bot-access-requests-main.ts`, `reconcileBotAllowList` in
//! `bot-allow-list-main.ts`).

use std::path::PathBuf;

use aiden_bot_runtime::contracts::BotPendingAccessRequest;
use aiden_bots::folder_grant_journal::BotFolderApprovalTally;
use aiden_bots::issues::BotIssueKind;
use aiden_bots::issues::service::BotIssueRaise;
use aiden_bots::routine_notifications::BotNotificationFeedOptions;
use aiden_core::Clock as _;
use aiden_desktop::bots::routine_events::host_for_profile;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario, ToolScenarioHandle};
use aiden_json::json;

use super::outside_content::call;
use crate::bot_access_requests::{create_custom_bot, share_folder};
use crate::remote_restart_and_media::pair;

/// A Bot that may use only its own folder, its chat open, and a Receipts folder it has to ask for.
pub(super) fn asking_for_receipts() -> (AppHarness, String) {
    let mut app = AppHarness::launch(Options::default().empty().with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"));
    app.finish_lm_studio_onboarding();
    std::fs::create_dir_all(app.paths().home.join("Documents").join("Receipts")).expect("the Receipts folder");
    let bot = create_custom_bot(&mut app, "Planner");
    open(&mut app, &bot);
    (app, bot)
}

fn open(app: &mut AppHarness, bot: &str) {
    app.h.update(|s, _| s.open_bot_route(bot));
    app.wait_until("the Bot's chat opens", |a| a.state().bots_ui.chat_pane.bot_found);
}

pub(super) fn request() -> ScriptedCall {
    call("request_access", json!({ "path": "~/Documents/Receipts", "why": "To sort the receipts." }))
}

fn send(app: &mut AppHarness, prompt: &str) -> ToolScenarioHandle {
    let (prompt, final_text) = (prompt.to_owned(), format!("Done with: {prompt}"));
    let scenario = ToolScenario { prompt: prompt.clone(), calls: vec![request()], final_text };
    let scenario = app.provider.enqueue_tool_scenario(scenario).expect("scripted reply");
    app.fill("bcp-composer", &prompt);
    app.press("Enter");
    scenario
}

pub(super) fn waiting(app: &AppHarness, bot: &str) -> Vec<BotPendingAccessRequest> {
    app.state().services.bots.runtime.services.access_requests.pending(Some(bot))
}

/// Sends `prompt`, answers the folder card it opens, and returns what the Bot was told.
fn answered(app: &mut AppHarness, bot: &str, prompt: &str, answer: impl FnOnce(&mut AppHarness)) -> String {
    let scenario = send(app, prompt);
    app.wait_until("the card", |a| a.h.by_key("bcp-access-once").is_some() || scenario.state().completed);
    assert!(!scenario.state().completed, "no card: {:?}", scenario.state());
    answer(app);
    app.wait_until("the reply", |a| scenario.state().completed && !a.state().bots_ui.chat_pane.is_running());
    assert!(waiting(app, bot).is_empty());
    app.wait_until("the card is gone", |a| a.h.by_key("bcp-access-once").is_none());
    scenario.state().results.iter().map(|(_, told)| aiden_json::to_string(told)).collect()
}

fn always(app: &mut AppHarness) {
    app.click_key("bcp-access-more");
    app.wait_until("Always", |a| a.h.by_key("bcp-access-always").is_some());
    app.click_key("bcp-access-always");
}

fn answers_file(app: &AppHarness, bot: &str) -> PathBuf {
    let profile = &app.state().services.bots.runtime.profile_dir;
    aiden_bots::plans::model::bot_session_directory(profile, bot).join("approval-tallies.json")
}

/// rust-only: a folder card counts the earlier answers, wherever they were given; Always then needs no card, and
/// a phone's answer reaches the Bot as the window's does
#[test]
fn folder_answers_from_the_window_and_a_phone_are_counted() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, bot) = asking_for_receipts();
    let phone = pair(&mut app, "iphone", true);
    let asks = json!({ "accepts": ["bot:access-requests"] });
    let (status, granted) = phone.post("/device/capabilities", "negotiate-key-folders01", &asks);
    assert_eq!(status, 200, "{granted:?}");
    let counted = "You’ve allowed this folder 3 times in the last 2 weeks.";
    for round in 1..=3 {
        let told = answered(&mut app, &bot, &format!("Sort them, round {round}."), |app| {
            assert!(!app.has_text_containing("You’ve allowed this"), "round {round} has nothing to say yet");
            if round == 2 {
                let card = waiting(app, &bot)[0].wait_id.clone();
                let path = format!("/bots/{bot}/access-requests/{card}/answer");
                let (status, receipt) = phone.post(&path, "folder-answer-key-0000001", &json!({ "choice": "once" }));
                assert_eq!(status, 200, "{receipt:?}");
            } else {
                app.click_key("bcp-access-once");
            }
        });
        assert!(told.contains("allowed Receipts for this task"), "{told}");
    }
    let told = answered(&mut app, &bot, "Sort them once more.", |app| {
        assert!(app.has_text_containing(counted), "the card counts the answers");
        always(app);
    });
    assert!(told.contains("stays allowed from your next task"), "{told}");
    let scenario = send(&mut app, "And the last ones.");
    app.wait_until("the reply", |a| scenario.state().completed || !waiting(a, &bot).is_empty());
    let told = aiden_json::to_string(&scenario.state().results.first().expect("no card this time").1);
    assert!(told.contains("You can already read and change Receipts"), "{told}");
}

/// rust-only: a folder put in place of the one on the card gets no access, for this task or for good
#[test]
fn a_folder_replaced_while_its_card_waits_is_not_allowed() {
    let (mut app, bot) = asking_for_receipts();
    let folder = app.paths().home.join("Documents").join("Receipts");
    for always_allow in [false, true] {
        let prompt = format!("Sort them, for good: {always_allow}.");
        let told = answered(&mut app, &bot, &prompt, |app| {
            std::fs::rename(&folder, folder.with_file_name(format!("Kept {always_allow}"))).expect("move it away");
            std::fs::create_dir(&folder).expect("another folder in its place");
            if always_allow { always(app) } else { app.click_key("bcp-access-once") }
        });
        assert!(told.contains("Access changed while this request was waiting."), "{told}");
        assert!(app.state().services.bots.allowances().expect("the allowances").is_empty());
    }
}

/// rust-only: a crash between saving a folder and writing its answer down loses nothing: the next start completes
/// the record. A folder the person took back stays taken back
#[test]
fn a_start_completes_the_record_of_a_saved_folder_and_allows_nothing_new() {
    let (mut app, bot) = asking_for_receipts();
    answered(&mut app, &bot, "Look at them.", |app| app.click_key("bcp-access-once"));
    let file = answers_file(&app, &bot);
    let always_answers = || std::fs::read_to_string(&file).expect("the answers").matches("allow_always").count();
    let answered_at = app.state().env.clock.now_ms();
    let answer = BotFolderApprovalTally {
        version: 1,
        authorization_fingerprint: "a".repeat(64),
        offered: false,
        decided_at: answered_at,
    };
    share_folder(&app, &bot, "Receipts", Some(answer));
    let allowed = |app: &AppHarness| app.state().services.bots.allowances().expect("the allowances");
    assert_eq!((allowed(&app).len(), always_answers()), (1, 0), "saved, and the answer is not written down");

    let mut app = app.relaunch();
    app.wait_until("the record is complete", |_| always_answers() > 0);
    let kept = allowed(&app);
    assert_eq!(kept.len(), 1);
    assert!(app.state().services.bots.remove_allowance(&bot, &kept[0].id).expect("taken back"));

    let mut app = app.relaunch();
    open(&mut app, &bot);
    assert!(allowed(&app).is_empty(), "history gives nothing back");
    let told = answered(&mut app, &bot, "Sort them again.", |app| app.click_key("bcp-access-deny"));
    assert!(told.contains("said not now"), "{told}");
}

/// rust-only: a phone too old to answer an access card hears nothing about one, also when an older Aiden wrote
/// the notice and left out what the card needs
#[test]
fn an_old_phone_hears_nothing_about_an_access_card_it_cannot_answer() {
    let (mut app, bot) = asking_for_receipts();
    let runtime = &app.state().services.bots.runtime;
    let raised = runtime.services.issues.raise(&BotIssueRaise {
        bot_id: bot.clone(),
        kind: BotIssueKind::AccessNeeded,
        dedupe_key: "access:receipts".to_owned(),
        title: "Wants to use Receipts".to_owned(),
        body: "To sort the receipts.".to_owned(),
        routine_id: None,
        access: None,
        actions: vec![],
        quiet: false,
    });
    raised.expect("the issue");
    let file = answers_file(&app, &bot).with_file_name("deliveries.json");
    let saved = std::fs::read_to_string(&file).expect("the notices");
    let mut rows: serde_json::Value = serde_json::from_str(&saved).expect("JSON");
    let dropped = rows[0].as_object_mut().expect("the notice").remove("requiredCapability");
    assert_eq!(dropped, Some("bot:access-requests".into()));
    std::fs::write(&file, rows.to_string()).expect("the notice as an older Aiden wrote it");

    app.advance_clock(1_000);
    let host = host_for_profile(&app.state().paths.user_data).expect("the routine host");
    let heard = |access_requests: bool| {
        let options = BotNotificationFeedOptions { issues: true, access_requests, ..Default::default() };
        host.notification_feed(None, options).expect("the notices").notifications.len()
    };
    assert_eq!((heard(false), heard(true)), (0, 1));
}

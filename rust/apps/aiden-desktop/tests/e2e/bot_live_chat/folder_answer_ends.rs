//! When the access a folder card gives ends: with its time limit, and with the turn that asked for it
//! (`main/services/bot-runtime/bot-access-authorization.ts`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_bot_runtime::bot_access_requests::BotAccessAnswerOutcome;
use aiden_bot_runtime::bot_session_service::{BotSendInput, BotSessionState};
use aiden_bot_runtime::contracts::BotAccessChoice;
use aiden_e2e::ToolScenario;
use aiden_json::json;

use super::folder_answers::{asking_for_receipts, request, waiting};
use super::hooks::{of, save_hook};
use super::outside_content::call;
use super::pause_and_stop::{block_on, on_app, running};

/// rust-only: Allow once ends after an hour, also in the middle of the turn that asked
#[test]
fn allow_once_ends_after_an_hour() {
    let (mut app, bot) = asking_for_receipts();
    let receipts = app.paths().home.join("Documents").join("Receipts");
    std::fs::write(receipts.join("lunch.txt"), "Two soups.").expect("a receipt");
    let folder = app.state().services.bots.runtime.managed_workspace.resolve(&bot).expect("its folder").home_path;
    let folder = std::path::PathBuf::from(folder);
    let (asked, gate) = (folder.join("asked"), folder.join("go-on"));
    // The hook holds the second look until the hour is over.
    let wait = format!("touch '{}'; while [ ! -e '{}' ]; do sleep 0.05; done", asked.display(), gate.display());
    save_hook(&app, of(&bot), "PreToolUse", Some("grep"), serde_json::json!({ "command": wait }));
    let read = call("read_file", json!({ "location": "run.access", "path": "lunch.txt" }));
    let search = call("grep", json!({ "location": "run.access", "pattern": "soups" }));
    let prompt = "What was lunch?";
    let scenario = ToolScenario {
        prompt: prompt.to_owned(),
        calls: vec![request(), read, search],
        final_text: "Soup.".to_owned(),
    };
    let scenario = app.provider.enqueue_tool_scenario(scenario).expect("scripted reply");
    app.fill("bcp-composer", prompt);
    app.press("Enter");
    app.wait_until("the card", |a| a.h.by_key("bcp-access-once").is_some());
    app.click_key("bcp-access-once");
    app.wait_until("the second look", |_| asked.exists() || scenario.state().completed);
    assert!(asked.exists(), "{:?}", scenario.state());
    app.clock.advance(60 * 60_000);
    std::fs::write(&gate, "").expect("let the second look go on");
    app.wait_until("the reply", |a| scenario.state().completed && !running(a, &bot));
    let told: Vec<_> = scenario.state().results.iter().map(|(_, told)| aiden_json::to_string(told)).collect();
    assert!(told[1].contains("Two soups."), "allowed at first: {told:?}");
    assert!(!told[2].contains("Two soups."), "and no longer: {told:?}");
}

/// rust-only: the turn that asked ends while its Always is being saved. The folder is saved for later turns, the
/// person hears that, and the turn that ended gets nothing
#[test]
fn an_always_saved_after_its_turn_ended_is_for_later_turns_only() {
    let (mut app, bot) = asking_for_receipts();
    let prompt = "Sort the receipts.";
    let scenario = ToolScenario { prompt: prompt.to_owned(), calls: vec![request()], final_text: "Sorted.".to_owned() };
    app.provider.enqueue_tool_scenario(scenario).expect("scripted reply");
    let runtime = Arc::clone(&app.state().services.bots.runtime);
    let request_id = "desk-receipts-1".to_owned();
    let input = BotSendInput { request_id: Some(request_id.clone()), ..BotSendInput::new(prompt) };
    let (sessions, asked) = (runtime.sessions.clone(), bot.clone());
    on_app(&app, async move { sessions.send(&asked, input).await }).expect("send");
    app.wait_until("the card", |a| !waiting(a, &bot).is_empty());
    let card = waiting(&app, &bot)[0].wait_id.clone();

    // The policy is saved, and the answer goes on when the turn is over.
    let ended = Arc::new(AtomicBool::new(false));
    let unsubscribe = runtime.app_service.on_access_change(Arc::new({
        let (sessions, ended) = (runtime.sessions.clone(), Arc::clone(&ended));
        move |bot: &str| {
            let (sessions, bot) = (sessions.clone(), bot.to_owned());
            let stopped = std::thread::spawn(move || {
                block_on(sessions.stop(&bot)).expect("Stop");
                block_on(sessions.state(&bot)).expect("the state") == BotSessionState::Idle
            });
            ended.store(stopped.join().expect("the turn's end"), Ordering::SeqCst);
        }
    }));
    let outcome = block_on(runtime.services.access_answers.answer(&bot, &card, BotAccessChoice::Always));
    unsubscribe();
    assert!(ended.load(Ordering::SeqCst), "the turn ended while the folder was saved");
    assert_eq!(outcome.expect("the answer"), BotAccessAnswerOutcome::SavedForFuture);
    assert_eq!(app.state().services.bots.allowances().expect("the allowances").len(), 1);
    let revision = runtime.capability_store.get_bot_policy(&bot).expect("its access").revision;
    assert!(runtime.services.run_access.location(&bot, &[Some(request_id)], &revision).is_none());
}

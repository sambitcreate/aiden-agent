//! What a pause, a Stop and a delete also end: work for other Bots, memory review and, in
//! `bot_connector_watches`, a connector check (`onPaused`, `onUnpaused`, `onSourceStop` and
//! `beforeDelete` in `main/services/bot-runtime/bot-session-main.ts`).

use std::sync::Arc;

use aiden_bot_handlers::ipc::RendererDocumentOwner;
use aiden_bot_runtime::bot_linked_work::LINKED_STOP_DEADLINE;
use aiden_bot_runtime::bot_session_service::{BotSessionState, BotStopOutcome, BotStopTarget};
use aiden_bots::memory::review::BotMemoryReviewOutcome;
use aiden_bots::scheduled_routines::{BotRoutineCreateInput, BotRoutineSchedule, ScheduledRun};
use aiden_desktop::bots::routine_events::host_for_profile;
use aiden_e2e::{AppHarness, Options, ToolScenario};
use aiden_json::{Value, json};

use super::hooks::{asks, of, save_hook};
use super::outside_content::{approve_peer, ask, call, create_bot, launch, open};

const SENDER: &str = "bot-sender";
const RECEIVER: &str = "bot-receiver";
const REQUEST: &str = "Please count every spoon in the kitchen.";

pub(super) fn block_on<T>(work: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime").block_on(work)
}

/// [`block_on`] for work that goes on after its answer: it runs with the app's own.
pub(super) fn on_app<T: Send + 'static>(app: &AppHarness, work: impl Future<Output = T> + Send + 'static) -> T {
    let app = app.state().services.background.as_ref().expect("the app's runtime");
    block_on(app.runtime.handle().spawn(work)).expect("the work")
}

fn pause(app: &mut AppHarness, bot: &str) {
    app.state().services.bots.pause_bot_async(bot);
    app.wait_until("the pause is saved", |a| {
        a.state().services.bots.runtime.pause_store.get(bot).is_ok_and(|record| record.is_some())
    });
}

/// The window's own call.
fn invoke(app: &AppHarness, channel: &str, input: Value) -> Value {
    let handlers = app.state().services.bots.handlers.clone();
    block_on(handlers.invoke(channel, RendererDocumentOwner::always_live(), input))
        .unwrap_or_else(|error| panic!("{channel}: {error}"))
}

pub(super) fn running(app: &AppHarness, bot: &str) -> bool {
    let sessions = app.state().services.bots.runtime.sessions.clone();
    matches!(block_on(sessions.state(bot)), Ok(BotSessionState::Running { .. }))
}

/// Whether `bot` waits for its model's answer to words of ours.
pub(super) fn asked_model(app: &AppHarness, bot: &str, words: &str) -> bool {
    running(app, bot)
        && app.provider.requests().iter().any(|sent| {
            let messages = sent.body.get("messages").and_then(Value::as_array);
            messages
                .and_then(|m| m.iter().rfind(|m| m.get("role") == Some(&"user".into())))
                .is_some_and(|last| aiden_json::to_string(last).contains(words))
        })
}

fn message(pair: &str) -> aiden_e2e::ScriptedCall {
    let send = json!({ "action": "send", "peerId": pair, "kind": "request", "title": "Spoons", "text": REQUEST });
    call("message_peer", send)
}

/// rust-only: pausing a Bot ends the reply another Bot is writing for it, which would have gone on alone
#[test]
fn pausing_a_bot_ends_the_reply_another_bot_writes_for_it() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, SENDER);
    create_bot(&app, RECEIVER);
    let pair = approve_peer(&app, SENDER, RECEIVER);
    let _never_finished = app.provider.enqueue_streamed_reply(REQUEST).expect("a reply that hangs");
    open(&mut app, SENDER);
    let answers = ask(&mut app, "Have the spoons counted.", vec![message(&pair)]);
    assert!(answers[0].1.contains("accepted"), "{answers:?}");
    app.wait_until("the other Bot works on it", |a| asked_model(a, RECEIVER, REQUEST));

    pause(&mut app, SENDER);
    app.wait_until("the other Bot's reply ended", |a| !running(a, RECEIVER));
}

/// rust-only: Stop on a Bot's reply also stops what that reply asked another Bot for
#[test]
fn stopping_a_reply_stops_what_it_asked_another_bot_for() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, SENDER);
    create_bot(&app, RECEIVER);
    let pair = approve_peer(&app, SENDER, RECEIVER);
    save_hook(&app, of(SENDER), "PreToolUse", Some("bot_recall"), asks("Wait here"));
    let _never_finished = app.provider.enqueue_streamed_reply(REQUEST).expect("a reply that hangs");
    open(&mut app, SENDER);
    let prompt = "Have the spoons counted, then look back.";
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![message(&pair), call("bot_recall", json!({ "query": "spoons" }))],
            final_text: "Counted.".to_owned(),
        })
        .expect("scripted reply");
    app.fill("bcp-composer", prompt);
    app.press("Enter");
    app.wait_until("both Bots work", |a| a.has_text_containing("Wait here") && asked_model(a, RECEIVER, REQUEST));

    app.click_button("Stop generating");
    app.wait_until("both replies ended", |a| !running(a, SENDER) && !running(a, RECEIVER));
}

/// rust-only: Stop also counts when the reply is slow to end: the window is told so and the Bot is let go
/// (`stopWithOutcome` in `bot-session-service.ts`)
#[test]
fn stopping_a_reply_that_is_slow_to_end_still_stops_it() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, SENDER);
    create_bot(&app, RECEIVER);
    let pair = approve_peer(&app, SENDER, RECEIVER);
    save_hook(&app, of(SENDER), "PreToolUse", Some("bot_recall"), asks("Wait here"));
    let _never_finished = app.provider.enqueue_streamed_reply(REQUEST).expect("a reply that hangs");
    open(&mut app, SENDER);
    // The call can't hear Stop while its card is being shown.
    let runtime = Arc::clone(&app.state().services.bots.runtime);
    let (showing, shown) = std::sync::mpsc::channel();
    let (answer, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let unsubscribe = runtime.approvals.on_change(move |bot| {
        if bot == SENDER && showing.send(()).is_ok() {
            let past_the_deadline = LINKED_STOP_DEADLINE + std::time::Duration::from_secs(2);
            held.lock().expect("held").recv_timeout(past_the_deadline).ok();
        }
    });
    let prompt = "Have the spoons counted, then look back.";
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![message(&pair), call("bot_recall", json!({ "query": "spoons" }))],
            final_text: "Counted.".to_owned(),
        })
        .expect("scripted reply");
    app.fill("bcp-composer", prompt);
    app.press("Enter");
    app.wait_until("the call is stuck", |_| shown.try_recv().is_ok());
    drop(shown);

    let stopped = block_on(runtime.sessions.stop_with_outcome(SENDER, BotStopTarget::Current));
    drop(answer);
    assert_eq!(stopped.expect("Stop"), BotStopOutcome::Stopped);
    app.wait_until("both replies ended", |a| !running(a, SENDER) && !running(a, RECEIVER));
    unsubscribe.call();
}

/// Says enough to `bot` that its memory is due for a review.
pub(crate) fn say_notes(app: &mut AppHarness, bot: &str) {
    for turn in 0..aiden_bots::memory::review::BOT_MEMORY_REVIEW_INTERVAL {
        let asked = app.provider.requests().len();
        app.fill("bcp-composer", &format!("Note number {turn}."));
        app.press("Enter");
        app.wait_until("the reply", |a| {
            a.provider.requests().len() > asked && !running(a, bot) && !a.state().bots_ui.chat_pane.is_running()
        });
    }
}

/// Talks to `bot` until its memory is due for a review, then starts one whose model never answers.
fn reviewing(app: &mut AppHarness, bot: &str) -> std::thread::JoinHandle<BotMemoryReviewOutcome> {
    create_bot(app, bot);
    open(app, bot);
    say_notes(app, bot);
    app.provider.hold_completions_silently();
    let asked = app.provider.requests().len();
    let review = Arc::clone(&app.state().services.bots.runtime.services.memory_review);
    let bot = bot.to_owned();
    let run = std::thread::spawn(move || review.run_now(&bot));
    app.wait_until("the review asks its model", |a| a.provider.requests().len() > asked);
    assert!(!run.is_finished());
    run
}

/// rust-only: a pause or a delete ends the memory review that reads this Bot's chat, and nothing is saved
#[test]
fn pausing_or_deleting_a_bot_ends_its_memory_review() {
    for bot in ["bot-paused", "bot-deleted"] {
        let mut app = launch(Options::default().empty());
        let run = reviewing(&mut app, bot);
        if bot == "bot-paused" {
            pause(&mut app, bot);
        } else {
            app.state().services.bots.delete_bot(bot).expect("delete the Bot");
        }
        app.wait_until("the review ended", |_| run.is_finished());
        assert_eq!(run.join().expect("the review"), BotMemoryReviewOutcome::Aborted, "{bot}");
        app.provider.release_completions();
    }
}

/// rust-only: a memory review that a pause put off comes after the unpause, without another reply
#[test]
fn unpausing_a_bot_takes_up_its_memory_review_again() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, SENDER);
    open(&mut app, SENDER);
    say_notes(&mut app, SENDER);
    pause(&mut app, SENDER);
    let reviewed = |app: &AppHarness| {
        app.provider.requests().iter().any(|sent| format!("{:?}", sent.body).contains("Conversation to review"))
    };
    assert!(!reviewed(&app), "the pause came before the review");

    app.state().services.bots.unpause_bot_async(SENDER);
    // A review starts ten real seconds after the Bot is free.
    assert!(app.try_wait_until(60_000, &reviewed), "no review after the unpause");
}

/// rust-only: unpausing a Bot lists the routines that came due meanwhile in its chat, and runs none
#[test]
fn unpausing_a_bot_lists_the_routines_it_skipped() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, SENDER);
    open(&mut app, SENDER);
    let host = host_for_profile(&app.state().paths.user_data).expect("the routine host");
    let routine = host
        .routines()
        .create(BotRoutineCreateInput {
            bot_id: SENDER.to_owned(),
            name: "Daily digest".to_owned(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".to_owned() },
            prompt: "Write the digest.".to_owned(),
            timezone: Some("UTC".to_owned()),
            source_proposal_id: None,
            wake_up: None,
            enabled: Some(true),
        })
        .expect("create the routine");
    pause(&mut app, SENDER);
    let now = app.state().env.clock.now_ms() + 1_000;
    let skipped = ScheduledRun {
        id: String::new(),
        task_id: routine.id.clone(),
        chat_id: None,
        started_at: now,
        finished_at: now,
        routine_timing: None,
        result: "skipped".to_owned(),
        reason: Some("paused_by_person".to_owned()),
        output: String::new(),
        error: None,
        failure: None,
        claim_check: None,
        fingerprint: None,
    };
    app.state().services.bots.runtime.schedule_store.record_run(skipped).expect("a skipped run");
    let asked = app.provider.requests().len();

    app.state().services.bots.unpause_bot_async(SENDER);
    app.wait_until("the chat lists it", |a| {
        a.has_text_containing("Daily digest") && a.button("Run now: Daily digest").is_some()
    });
    assert_eq!(app.provider.requests().len(), asked, "nothing ran on its own");
}

/// rust-only: pausing a Bot stops the chats it started in the person's workspaces
#[test]
fn pausing_a_bot_stops_the_chats_it_started() {
    let mut app = launch(Options::default().with_workspace("Repo"));
    create_bot(&app, SENDER);
    let place = app.state().workspaces.iter().find(|row| row.name == "Repo").expect("the workspace").id.clone();
    let places = json!([{ "workspaceId": place, "approval": "always" }]);
    invoke(&app, "bots:setChatPlaces", json!({ "botId": SENDER, "places": places }));
    let _never_finished = app.provider.enqueue_streamed_reply(REQUEST).expect("a reply that hangs");
    open(&mut app, SENDER);
    let chats = json!([{ "place": place, "title": "Spoons", "task": REQUEST }]);
    let start = call("workspace_chats", json!({ "action": "start", "chats": chats }));
    ask(&mut app, "Start a chat about the spoons.", vec![start]);
    let state = |app: &AppHarness| {
        let chats = invoke(app, "bots:startedChats", json!({ "botId": SENDER }));
        chats.as_array().and_then(|chats| chats.first()?.get("state")?.as_str().map(str::to_owned)).unwrap_or_default()
    };
    app.wait_until("the started chat works", |a| state(a) == "running");

    pause(&mut app, SENDER);
    app.wait_until("the started chat stopped", |a| state(a) != "running");
}

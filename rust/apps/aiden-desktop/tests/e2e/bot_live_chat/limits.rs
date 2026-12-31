//! A Bot at a provider's usage limit waits, and one at its own spending limit is refused
//! (`createBotRuntimeModels({ usageLimits })`, `spendingRefusal` and `botSpendingStop` in
//! `main/services/bot-runtime/bot-session-main.ts`).

use std::sync::Arc;

use aiden_bot_runtime::bot_session_service::BotSendInput;
use aiden_bots::memory::review::BotMemoryReviewOutcome;
use aiden_bots::scheduled_routines::{BotRoutineCreateInput, BotRoutineRunNowInput, BotRoutineSchedule};
use aiden_desktop::bots::routine_events::host_for_profile;
use aiden_e2e::{AppHarness, Options};
use aiden_generation_core::contracts::UsageOwner;
use aiden_json::json;
use aiden_limits::spending_core::SpendingOwner;

use super::outside_content::{ask, call, create_bot, launch, open};
use super::pause_and_stop::{block_on, running, say_notes};

pub(super) const BOT: &str = "bot-limited";
pub(super) const AN_HOUR: &[(&str, &str)] = &[("retry-after", "3600")];

pub(super) fn held(app: &AppHarness) -> bool {
    app.state().services.limits.gate.waits().iter().any(|wait| wait.owner == UsageOwner::Bot(BOT.to_owned()))
}

/// Starts the Bot's routine now; answers with its id.
fn run_routine(app: &AppHarness, prompt: &str) -> String {
    let host = host_for_profile(&app.state().paths.user_data).expect("the routine host");
    let routine = host
        .routines()
        .create(BotRoutineCreateInput {
            bot_id: BOT.to_owned(),
            name: "Digest".to_owned(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".to_owned() },
            prompt: prompt.to_owned(),
            timezone: Some("UTC".to_owned()),
            source_proposal_id: None,
            wake_up: None,
            enabled: Some(true),
        })
        .expect("create the routine");
    let run =
        BotRoutineRunNowInput { bot_id: BOT.to_owned(), routine_id: routine.id.clone(), expected_updated_at: None };
    host.routines().run_now(run).expect("run it now");
    routine.id
}

pub(super) fn asked(app: &AppHarness, words: &str) -> usize {
    app.provider.requests().iter().filter(|request| format!("{:?}", request.body).contains(words)).count()
}

/// rust-only: a Bot's reply, its routine and its memory review wait out a provider's usage limit; Retry now
/// sends each again
#[test]
fn a_bots_work_waits_out_a_providers_usage_limit() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    open(&mut app, BOT);

    let prompt = "How do I bake bread?";
    app.provider.rate_limit_completions(prompt, 1, AN_HOUR).expect("a limit");
    app.fill("bcp-composer", prompt);
    app.press("Enter");
    app.wait_until("the chat waits", |a| a.button("Retry now").is_some());
    assert!(running(&app, BOT) && held(&app));
    let sent = asked(&app, prompt);
    app.click_button("Retry now");
    app.wait_until("the reply", |a| !running(a, BOT) && !held(a));
    assert!(asked(&app, prompt) > sent, "sent again");
    assert!(app.button("Retry now").is_none());

    let prompt = "Write the morning digest.";
    app.provider.rate_limit_completions(prompt, 1, AN_HOUR).expect("a limit");
    run_routine(&app, prompt);
    app.wait_until("the routine waits", held);
    app.state().services.limits.retry_now_for(&UsageOwner::Bot(BOT.to_owned()));
    app.wait_until("the routine's reply", |a| !running(a, BOT) && !held(a));

    say_notes(&mut app, BOT);
    app.provider.rate_limit_completions("Note number 9.", 1, AN_HOUR).expect("a limit");
    let review = Arc::clone(&app.state().services.bots.runtime.services.memory_review);
    let run = std::thread::spawn(move || review.run_now(BOT));
    app.wait_until("the review waits", |a| held(a) || run.is_finished());
    assert!(!run.is_finished(), "the review gave up: {:?}", run.join());
    app.state().services.limits.retry_now_for(&UsageOwner::Bot(BOT.to_owned()));
    app.wait_until("the review ended", |_| run.is_finished());
    assert!(!matches!(run.join().expect("the review"), BotMemoryReviewOutcome::Aborted));
}

/// rust-only: a Bot's reply that waited, then met a reset past the longest wait, says so outside the app
/// (`onGiveUp`, usage-limit-main.ts:40-73)
#[test]
fn a_bots_reply_that_stops_waiting_notifies_the_person() {
    let mut app = launch(Options::default().empty());
    app.h.update(|s, _| {
        let mut patch = aiden_json::Object::new();
        patch.insert("usageLimitWaitHours", aiden_json::Value::Number(1.0));
        s.services.stores.patch_settings(patch).expect("one hour");
        s.reload_settings();
    });
    create_bot(&app, BOT);
    open(&mut app, BOT);
    let prompt = "How long do lentils take?";
    app.provider.rate_limit_completions(prompt, 1, &[("retry-after", "60")]).expect("a limit");
    app.provider.rate_limit_completions(prompt, 1, &[("retry-after", "7200")]).expect("a limit");
    app.fill("bcp-composer", prompt);
    app.press("Enter");
    app.wait_until("the chat waits", |a| a.button("Retry now").is_some());
    let notices = |a: &AppHarness| a.state().goals.engine.notifications();
    assert_eq!(notices(&app).len(), 0, "a wait is no news");
    app.click_button("Retry now");
    app.wait_until("the stopped wait is notified", |a| !notices(a).is_empty());
    let shown = notices(&app);
    assert_eq!(shown.len(), 1);
    assert!(shown[0].title.starts_with("Stopped waiting for "), "{}", shown[0].title);
}

/// rust-only: a Bot at its monthly limit sends nothing: its chat and its routine say why, and other Bots
/// see it as unavailable
#[test]
fn a_bot_at_its_spending_limit_is_refused_and_says_why() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    create_bot(&app, "bot-other");
    open(&mut app, BOT);
    ask(&mut app, "Hello.", vec![]);
    let spending = app.state().services.limits.spending.clone();
    spending.set_bot_limit(BOT, Some(Some(1.0))).expect("the limit");
    spending.record(&SpendingOwner::bot(BOT), 1.0).expect("what it spent");
    let refusal = format!("{BOT} reached its $1.00 spending limit for this month. Allow more to keep going.");

    app.wait_until("the chat says so", |a| a.has_text("Spending limit reached"));
    let sessions = app.state().services.bots.runtime.sessions.clone();
    let input = BotSendInput::new("Tell me more.");
    assert_eq!(block_on(sessions.send(BOT, input)).map(|_| ()), Err(refusal));
    assert_eq!(asked(&app, "Tell me more."), 0, "no provider was asked");

    let routine = run_routine(&app, "Write the evening digest.");
    let runs = Arc::clone(&app.state().services.bots.runtime.schedule_store);
    app.wait_until("the routine's run ended", |_| !runs.runs(&routine).is_empty());
    let run = runs.runs(&routine).remove(0);
    assert!(run.error.as_deref().is_some_and(|error| error.contains("spending limit")), "{run:?}");
    assert_eq!(asked(&app, "Write the evening digest."), 0);

    open(&mut app, "bot-other");
    let request = call("message_bot", json!({ "bot": BOT, "message": "Please count the spoons." }));
    let answers = ask(&mut app, "Get some help.", vec![request]);
    assert!(answers[0].1.contains("spending_limit"), "{answers:?}");
}

/// rust-only: a limit reached during a reply ends it before its next request, and a routine's run keeps why
#[test]
fn a_limit_reached_during_a_routine_stops_its_next_request() {
    use super::hooks::{of, save_hook};
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    let spending = app.state().services.limits.spending.clone();
    spending.set_bot_limit(BOT, Some(Some(1.0))).expect("the limit");
    // The hook holds the call until the money is spent.
    let folder = app.state().services.bots.runtime.managed_workspace.resolve(BOT).expect("its folder").home_path;
    let gate = std::path::PathBuf::from(folder).join("spent");
    let wait = format!("while [ ! -e '{}' ]; do sleep 0.05; done", gate.display());
    save_hook(&app, of(BOT), "PreToolUse", Some("bot_recall"), serde_json::json!({ "command": wait }));
    let prompt = "Write the noon digest.";
    app.provider
        .enqueue_tool_scenario(aiden_e2e::ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![call("bot_recall", json!({ "query": "noon" }))],
            final_text: "Done.".to_owned(),
        })
        .expect("scripted reply");
    let routine = run_routine(&app, prompt);
    app.wait_until("its first request", |a| asked(a, prompt) == 1);
    spending.record(&SpendingOwner::bot(BOT), 1.0).expect("what it spent");
    std::fs::write(&gate, "").expect("let the call run");
    let runs = Arc::clone(&app.state().services.bots.runtime.schedule_store);
    app.wait_until("the routine's run ended", |_| !runs.runs(&routine).is_empty());
    let run = runs.runs(&routine).remove(0);
    assert!(run.error.as_deref().is_some_and(|error| error.contains("$1.00 spending limit")), "{run:?}");
    assert_eq!(asked(&app, prompt), 1, "nothing more was asked");
}

/// rust-only: a Bot keeps the person's facts before it shortens its chat. When that brings it to its limit,
/// no summary is asked for, and the chat says why
#[test]
fn a_memory_step_that_reaches_the_limit_is_followed_by_no_summary() {
    let mut app = launch(Options::default().empty());
    super::spent_once::billed(&mut app);
    app.provider.bill_completions_with("Conversation to review", 2.0);
    create_bot(&app, BOT);
    app.state().services.limits.spending.set_bot_limit(BOT, Some(Some(1.0))).expect("the limit");
    open(&mut app, BOT);
    for garden in 0..4 {
        super::long_chats::long_exchange(&mut app, garden);
    }
    let kept = |app: &AppHarness| asked(app, "Conversation to review");
    let shortened = |app: &AppHarness| asked(app, "context summarization assistant");
    assert_eq!((kept(&app), shortened(&app)), (0, 0), "the chat is nearly full");

    app.fill("bcp-composer", "Which garden is the largest?");
    app.press("Enter");
    app.wait_until("the memory step", |a| kept(a) > 0);
    app.wait_until("the chat says why it stopped", |a| a.has_text("Spending limit reached"));
    assert_eq!((shortened(&app), asked(&app, "Which garden is the largest?")), (0, 0), "nothing more was asked");
}

//! Bot routines on `aiden serve` (`packages/cli/src/bot-durable.ts`, `main/services/scheduled-bot-routines.ts`).

use std::sync::{Arc, Mutex};

use aiden_bots::pause_store::BotPauseOrigin;
use aiden_core::EnvSnapshot;
use aiden_server::daemon_turns::DaemonChats;
use aiden_server::serve_parity::state::atomic_json;
use aiden_server::serve_startup::{CliScheduler, LegacyBotChatFence, enable_cli_durable_bots, schedule_admin_command};
use serde_json::{Value, json};

use crate::serve_parity::bot::electron_files::routine_file;
use crate::serve_parity::bot::routine_turns::{Host, Reply, TASK};
use crate::serve_parity::bot::setup::{Ticked, accept_notice, create_custom_bot, tick};
use crate::serve_parity::bots_and_subagents::{mutable_http_mcp_server, open_live_bots};
use crate::serve_parity::support::{
    LoopbackServer, openai_sse_text, openai_sse_tool_call, temp_dir, write_models_json_for,
};

/// rust-only: a routine needs durable Bots, uses the `routine:<task>:<fireTime>` run id its spending
/// limit and restart check go by, runs an approved read and refuses every other connector call at
/// once, and is skipped when it already ran or the Bot is paused
#[tokio::test(flavor = "multi_thread")]
async fn serve_bot_routines_enforce_durable_mode_routine_run_id_spending_and_unattended_approvals() {
    use aiden_schedule::service::ScheduledRunTrigger;
    use aiden_schedule::types::{ScheduledRunResult, ScheduledTask, ScheduledTaskMode};

    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();

    let tools_state = Arc::new(Mutex::new(vec![
        json!({
            "name": "list_events",
            "description": "List calendar events",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "delete_event",
            "description": "Delete a calendar event",
            "inputSchema": {
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "required": ["id"]
            }
        }),
    ]));
    let (mcp_srv, mcp_calls) = mutable_http_mcp_server(Arc::clone(&tools_state)).await;
    atomic_json(
        &dir.join("aiden-mcp.json"),
        &json!([{
            "id": "srv-cal",
            "name": "Calendar",
            "transport": "http",
            "url": mcp_srv.base_url(),
            "enabled": true
        }]),
    )
    .unwrap();

    let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let reqs_c = Arc::clone(&requests);
    let llm_srv = LoopbackServer::start_sync(move |_m, _p, _h, body| {
        let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let round = {
            let mut g = reqs_c.lock().unwrap();
            g.push(parsed);
            g.len()
        };
        match round {
            1 => (
                200,
                "text/event-stream".into(),
                openai_sse_tool_call("call_read_1", "srv-cal__list_events", &json!({})),
            ),
            2 => (
                200,
                "text/event-stream".into(),
                openai_sse_tool_call("call_mut_1", "srv-cal__delete_event", &json!({ "id": "ev-1" })),
            ),
            _ => (200, "text/event-stream".into(), openai_sse_text("Checked calendar.", "stop")),
        }
    })
    .await;
    write_models_json_for(&dir, "cli-test", "openai-completions", &llm_srv.base_url(), "test");

    let daemon = DaemonChats::new(&dir);
    let legacy_bots = open_live_bots(&dir, daemon.clone()).await;
    accept_notice(&legacy_bots);
    let instructions = "Check calendar on schedule.";
    let bot_id = create_custom_bot(&legacy_bots, "RoutineCalBot", instructions, &Ticked::default()).await;

    let routine_task = ScheduledTask {
        id: "r-serve-1".to_owned(),
        name: "Calendar check".to_owned(),
        mode: ScheduledTaskMode::Llm,
        cron: "0 9 * * *".to_owned(),
        timezone: "UTC".to_owned(),
        bot_id: Some(bot_id.clone()),
        prompt: Some("Check upcoming events.".to_owned()),
        approved_read_actions: Some(vec!["srv-cal:list_events".to_owned()]),
        ..ScheduledTask::default()
    };
    atomic_json(&dir.join("schedules.json"), &json!({ "version": 1, "tasks": [&routine_task] })).unwrap();

    // M5: Without durable mode enabled, `aiden serve` refuses to run the Bot routine.
    legacy_bots.attach_scheduler(&CliScheduler::open(dir.clone()));
    let legacy_exec = legacy_bots.bot_routine_executor();
    let refused = legacy_exec(
        routine_task.clone(),
        None,
        ScheduledRunTrigger::Automatic { fire_time: 1_699_999_000_000 },
        tokio_util::sync::CancellationToken::new(),
    )
    .await
    .unwrap();
    // The refusal is the run's error (schedules.ts:653, scheduled-bot-routines.ts:726-760).
    let error = refused.error.as_deref().unwrap_or_default();
    assert_eq!(refused.result, ScheduledRunResult::Error);
    assert!(error.contains("Durable Bot routines are not available"), "{error}");
    assert!(requests.lock().unwrap().is_empty(), "refused non-durable routine must never call the LLM");
    legacy_bots.stop().await;

    // Enable durable mode and grant `srv-cal` MCP access to the Bot.
    let fence = LegacyBotChatFence::new();
    let _ = enable_cli_durable_bots(&dir, &daemon, &fence, 500).await.unwrap();
    let bots = open_live_bots(&dir, daemon.clone()).await;
    accept_notice(&bots);
    tick(&bots, &bot_id, &Ticked { connections: &["Calendar"], ..Ticked::default() }).await;

    // B2: Unattended routine allows approved read (`srv-cal:list_events`) immediately and refuses
    // unapproved (`srv-cal:delete_event`) immediately without waiting for approval.
    bots.attach_scheduler(&CliScheduler::open(dir.clone()));
    let exec = bots.bot_routine_executor();
    // An approval waits for the person without an end, so any limit finds it; a busy Mac took over 10 s.
    let run = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        exec(
            routine_task.clone(),
            None,
            ScheduledRunTrigger::Automatic { fire_time: 1_700_000_000_000 },
            tokio_util::sync::CancellationToken::new(),
        ),
    )
    .await
    .expect("unattended routine must never hang waiting for approval")
    .unwrap();
    assert_eq!(run.id, "routine:r-serve-1:1700000000000");
    assert_eq!(run.result, ScheduledRunResult::Success);
    assert_eq!(run.output, "Checked calendar.");

    // MCP server saw ONLY `list_events`, NEVER `delete_event`.
    let called_names: Vec<String> = mcp_calls
        .lock()
        .unwrap()
        .iter()
        .filter_map(|call| call.get("params").and_then(|p| p.get("name")).and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(called_names, vec!["list_events".to_owned()]);
    assert_eq!(bots.command(&["approvals".into(), bot_id.clone()]).await.unwrap(), json!([]));

    // Round 3 request to the LLM carries the immediate refusal message for `delete_event`.
    let round3_body = requests.lock().unwrap()[2].to_string();
    assert!(
        round3_body.contains("nobody is watching a routine run"),
        "expected unattended refusal in round 3 tool result, got: {round3_body}"
    );

    // M4: Canonical `routine:<task>:<fireTime>` run id causes per-run `routineRunUsd` spending rule to apply.
    let calls_before_spend = requests.lock().unwrap().len();
    atomic_json(&dir.join("aiden.json"), &json!({ "spendingLimits": { "routineRunUsd": 0.50 } })).unwrap();
    bots.spending()
        .record_request(&bot_id, Some("routine:r-serve-1:1700000060000"), 0.75, false, Some("api_key"))
        .unwrap();
    let blocked_run = exec(
        routine_task.clone(),
        None,
        ScheduledRunTrigger::Automatic { fire_time: 1_700_000_060_000 },
        tokio_util::sync::CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(blocked_run.id, "routine:r-serve-1:1700000060000");
    assert_eq!(blocked_run.result, ScheduledRunResult::Error);
    // spending-core.ts:179
    assert_eq!(
        blocked_run.error.as_deref(),
        Some("This routine run reached its $0.50 spending limit. The next run starts fresh.")
    );
    assert_eq!(requests.lock().unwrap().len(), calls_before_spend, "per-run spending limit must block before LLM");

    // A fire this Bot already answered, and one while the person paused it, are skipped and never
    // reach the model (scheduled-bot-routines.ts:443-453, 535-537).
    let again = exec(
        routine_task.clone(),
        None,
        ScheduledRunTrigger::Automatic { fire_time: 1_700_000_000_000 },
        tokio_util::sync::CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!((again.result, again.skip_reason.as_deref()), (ScheduledRunResult::Skipped, Some("duplicate")));
    bots.pause_bot(&bot_id, BotPauseOrigin::Cli).await.unwrap();
    let paused = exec(
        routine_task,
        None,
        ScheduledRunTrigger::Automatic { fire_time: 1_700_000_120_000 },
        tokio_util::sync::CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!((paused.result, paused.skip_reason.as_deref()), (ScheduledRunResult::Skipped, Some("paused_by_person")));
    assert_eq!(requests.lock().unwrap().len(), calls_before_spend, "a skipped fire never reaches the model");

    bots.stop().await;
    llm_srv.close();
    mcp_srv.close();
}

/// rust-only: a routine that fires while its Bot answers a message runs at once, in its own conversation.
/// Stop in the chat leaves it running, and removing the routine removes its folder
/// (main/services/bot-runtime/harness-host.ts:823, 895 of Electron v0.75.0)
#[tokio::test(flavor = "multi_thread")]
async fn a_serve_routine_runs_beside_the_bots_running_turn() {
    let tmp = temp_dir();
    let mut host = Host::open(tmp.path()).await;
    let scheduler = host.scheduler();
    let routine = Arc::new(tokio::sync::Notify::new());
    host.script_routine([
        Reply::Say("First digest."),
        Reply::After(Arc::clone(&routine), Box::new(Reply::Say("Second digest."))),
    ]);
    host.script([Reply::Hold]);
    let message = host.say("Hello");
    host.wait_asked(1).await;
    let run = |scheduler: &Arc<CliScheduler>| {
        let scheduler = Arc::clone(scheduler);
        tokio::spawn(async move { scheduler.run_now(TASK, None).await })
    };
    let first = tokio::time::timeout(std::time::Duration::from_secs(10), run(&scheduler));
    let first = first.await.expect("it does not wait for the chat").unwrap().unwrap();
    assert_eq!(first.output, "First digest.");
    assert!(!message.is_finished());
    assert!(!host.last_asked().contains("Hello"), "{}", host.last_asked());

    let second = run(&scheduler);
    host.wait_asked(3).await;
    host.stop_bot().await;
    drop(message.await.unwrap());
    assert!(!second.is_finished(), "Stop in the chat is about the chat");
    routine.notify_one();
    assert_eq!(second.await.unwrap().unwrap().output, "Second digest.");
    let reports: Vec<_> = host.cards("aiden.bot-notice").await;
    let reports = reports.iter().filter(|notice| notice["notice"] == "routine_report");
    assert_eq!(reports.map(|report| &report["text"]).collect::<Vec<_>>(), ["First digest.", "Second digest."]);

    // The next server goes on with both conversations.
    let scheduler = host.restart().await;
    host.script([Reply::Say("Third digest."), Reply::Say("Hi.")]);
    assert_eq!(run(&scheduler).await.unwrap().unwrap().output, "Third digest.");
    let asked = host.last_asked();
    assert!(asked.contains("Second digest.") && !asked.contains("Hello"), "{asked}");
    assert_eq!(host.say("Hello again").await.unwrap().unwrap()["reply"], "Hi.");
    assert!(!host.last_asked().contains("Write the digest."), "{}", host.last_asked());

    let folder = routine_file(&host.dir, &host.bot_id).parent().unwrap().to_owned();
    assert!(folder.join("session.sqlite").exists());
    let _ = scheduler.command(&["remove".to_owned(), TASK.to_owned()]).await.unwrap();
    assert!(!folder.exists(), "its conversation goes with it");
    host.close().await;
}

/// rust-only: `aiden schedule remove` while the server is off removes the routine's conversation too
#[tokio::test(flavor = "multi_thread")]
async fn a_routine_removed_while_the_server_is_off_leaves_no_conversation() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let _scheduler = host.scheduler();
    host.bots.stop().await;
    let file = routine_file(&host.dir, &host.bot_id);
    std::fs::write(&file, "").unwrap();
    let removed = schedule_admin_command(&host.dir, &["remove".into(), TASK.into()], &EnvSnapshot::default()).await;
    assert_eq!(removed.unwrap(), json!({ "removed": TASK }));
    assert!(!file.parent().unwrap().exists());
    host.close().await;
}

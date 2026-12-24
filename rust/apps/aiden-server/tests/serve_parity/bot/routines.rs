//! Bot routines on `aiden serve` (`packages/cli/src/bot-durable.ts`, `main/services/scheduled-bot-routines.ts`).

use std::sync::{Arc, Mutex};

use aiden_bots::pause_store::BotPauseOrigin;
use aiden_server::daemon_turns::DaemonChats;
use aiden_server::serve_parity::state::atomic_json;
use aiden_server::serve_startup::{CliScheduler, LegacyBotChatFence, enable_cli_durable_bots};
use serde_json::{Value, json};

use crate::serve_parity::bots_and_subagents::{mutable_http_mcp_server, open_live_bots};
use crate::serve_parity::support::{
    LoopbackServer, openai_sse_text, openai_sse_tool_call, temp_dir, write_models_json_for,
};

/// rust-only: a routine needs durable Bots, uses the `routine:<task>:<fireTime>` run id its spending
/// limit and restart check go by, runs an approved read and refuses every other connector call at
/// once, and is skipped when it already ran or the Bot is paused
#[tokio::test]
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
    legacy_bots.acknowledge_notice(true).unwrap();
    let bot = legacy_bots
        .create_bot(&json!({
            "name": "RoutineCalBot",
            "instructions": "Check calendar on schedule.",
            "providerId": "cli-test",
            "model": "test"
        }))
        .await
        .unwrap();
    let bot_id = bot["id"].as_str().unwrap().to_owned();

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
    bots.acknowledge_notice(true).unwrap();
    let _ = bots.update_access(&bot_id, &json!({ "mcpServers": ["srv-cal"] })).await.unwrap();

    // B2: Unattended routine allows approved read (`srv-cal:list_events`) immediately and refuses
    // unapproved (`srv-cal:delete_event`) immediately without waiting for approval.
    bots.attach_scheduler(&CliScheduler::open(dir.clone()));
    let exec = bots.bot_routine_executor();
    let run = tokio::time::timeout(
        std::time::Duration::from_secs(10),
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
    assert_eq!(bots.command(&["approvals".into(), bot_id.clone()]).await.unwrap()["pending"], json!([]));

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

/// rust-only: a routine that fires while its Bot answers a message waits for that turn, then runs in
/// the same conversation; a stop while it waits ends the fire without a turn
#[tokio::test]
async fn a_serve_routine_fire_waits_for_the_bots_running_turn() {
    use aiden_schedule::service::ScheduledRunTrigger;
    use aiden_schedule::types::{ScheduledRunResult, ScheduledTask, ScheduledTaskMode};
    use tokio_util::sync::CancellationToken;

    let tmp = temp_dir();
    let dir = tmp.path().to_path_buf();
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let (seen, gate) = (Arc::clone(&asked), Arc::clone(&release));
    let llm_srv = LoopbackServer::start(move |_m, _p, _h, body| {
        let (seen, gate) = (Arc::clone(&seen), Arc::clone(&gate));
        async move {
            let round = {
                let mut seen = seen.lock().unwrap();
                seen.push(body);
                seen.len()
            };
            let reply = if round == 1 {
                gate.acquire().await.unwrap().forget();
                "Answered the message."
            } else {
                "Ran the routine."
            };
            (200, "text/event-stream".to_owned(), openai_sse_text(reply, "stop"))
        }
    })
    .await;
    write_models_json_for(&dir, "cli-test", "openai-completions", &llm_srv.base_url(), "test");

    let daemon = DaemonChats::new(&dir);
    let _ = enable_cli_durable_bots(&dir, &daemon, &LegacyBotChatFence::new(), 500).await.unwrap();
    let bots = open_live_bots(&dir, daemon.clone()).await;
    bots.acknowledge_notice(true).unwrap();
    let bot = bots
        .create_bot(&json!({ "name": "Busy", "instructions": "", "providerId": "cli-test", "model": "test" }))
        .await
        .unwrap();
    let bot_id = bot["id"].as_str().unwrap().to_owned();
    let task = ScheduledTask {
        id: "r-busy".to_owned(),
        name: "Digest".to_owned(),
        mode: ScheduledTaskMode::Llm,
        cron: "0 9 * * *".to_owned(),
        timezone: "UTC".to_owned(),
        bot_id: Some(bot_id.clone()),
        prompt: Some("Write the digest.".to_owned()),
        ..ScheduledTask::default()
    };
    atomic_json(&dir.join("schedules.json"), &json!({ "tasks": [&task] })).unwrap();
    bots.attach_scheduler(&CliScheduler::open(dir.clone()));
    let fire = |fire_time: i64, cancel: &CancellationToken| {
        tokio::spawn(bots.bot_routine_executor()(
            task.clone(),
            None,
            ScheduledRunTrigger::Automatic { fire_time },
            cancel.clone(),
        ))
    };

    let message = {
        let (bots, bot_id) = (Arc::clone(&bots), bot_id.clone());
        tokio::spawn(async move { bots.send_durable(&bot_id, "Hello", None, None).await })
    };
    while asked.lock().unwrap().is_empty() {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let stopped = CancellationToken::new();
    let waiting = [fire(1_700_000_000_000, &CancellationToken::new()), fire(1_700_000_060_000, &stopped)];
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(waiting.iter().all(|fire| !fire.is_finished()), "both fires wait for the message's turn");
    let [first, second] = waiting;
    stopped.cancel();
    // scheduled-bot-routines.ts:730-733: a cancelled fire is blocked, not failed.
    let stopped = second.await.unwrap().expect("a run to record");
    assert_eq!(
        (stopped.result, stopped.error.as_deref()),
        (ScheduledRunResult::Blocked, Some("Routine was cancelled."))
    );
    release.add_permits(1);

    message.await.unwrap().expect("the message is answered");
    let run = first.await.unwrap().expect("the routine runs");
    assert_eq!((run.result, run.output.as_str()), (ScheduledRunResult::Success, "Ran the routine."));
    let asked = asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 2, "the stopped fire never reached the model");
    assert!(asked[1].contains("Answered the message.") && asked[1].contains("Write the digest."), "{}", asked[1]);

    bots.stop().await;
    llm_srv.close();
}

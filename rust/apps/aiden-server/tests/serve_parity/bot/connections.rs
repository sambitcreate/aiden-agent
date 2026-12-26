//! What a durable Bot does on `aiden serve` when a connection the person approved does not answer.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aiden_core::{Clock, EnvSnapshot, SystemClock};
use aiden_schedule::types::ScheduledRunResult;
use aiden_server::serve_startup::CliBots;
use serde_json::{Value, json};

use crate::serve_parity::bot::routine_turns::{Host, Reply, TASK};
use crate::serve_parity::bot::setup::{
    Ticked, catalog, create_custom_bot, create_full_bot, custom_access, save_access,
};
use crate::serve_parity::bots_and_subagents::open_live_bots;
use crate::serve_parity::support::{LoopbackServer, ManualClock, temp_dir};

/// Less than the 10 s a connection has to connect.
const SOON: Duration = Duration::from_secs(5);

/// A calendar that is down until `up` is set.
async fn calendar(up: Arc<AtomicBool>) -> LoopbackServer {
    LoopbackServer::start_sync(move |_method, _path, _headers, body| {
        if !up.load(Ordering::SeqCst) {
            return (503, "text/plain".into(), "down".into());
        }
        let request: Value = serde_json::from_str(&body).unwrap_or_default();
        let tool = json!({ "name": "list_events", "description": "Lists", "inputSchema": { "type": "object" } });
        let result = match request["method"].as_str() {
            Some("initialize") => json!({ "protocolVersion": "2024-11-05" }),
            Some("tools/list") => json!({ "tools": [tool] }),
            _ => json!({}),
        };
        let answer = json!({ "jsonrpc": "2.0", "id": request["id"], "result": result });
        (200, "application/json".into(), answer.to_string())
    })
    .await
}

fn save_connection(dir: &Path, connection: &Value) {
    std::fs::write(dir.join("aiden-mcp.json"), json!([connection]).to_string()).unwrap();
}

fn over_http(server: &LoopbackServer) -> Value {
    json!({ "id": "cal", "name": "Calendar", "transport": "http", "url": server.base_url(), "enabled": true })
}

/// A connection that answers at first, and never again once `quiet` exists. Then it leaves its process
/// id in `quiet`.
fn quiet_later(quiet: &Path) -> Value {
    let script = r#"
if [ -e "$0" ]; then echo $$ > "$0.new"; mv "$0.new" "$0"; exec sleep 60; fi
while read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*) result='{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"c","version":"1"}}' ;;
    *'"tools/list"'*) result='{"tools":[{"name":"list_events","inputSchema":{"type":"object"}}]}' ;;
    *) result='{}' ;;
  esac
  if [ -n "$id" ]; then printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"; fi
done"#;
    json!({ "id": "cal", "name": "Calendar", "transport": "stdio", "command": "/bin/sh",
        "args": ["-c", script, quiet.to_str().unwrap()], "enabled": true })
}

/// The process of the connection that went quiet.
fn quiet_process(quiet: &Path) -> Option<i32> {
    std::fs::read_to_string(quiet).unwrap().trim().parse().ok()
}

async fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let wait = async {
        while !ready() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(SOON, wait).await.unwrap_or_else(|_| panic!("{what}"));
}

async fn left_out(bots: &Arc<CliBots>, bot_id: &str) -> Vec<Value> {
    let session = bots.durable_session_snapshot(bot_id).await.unwrap();
    let entries = session["entries"].as_array().unwrap().iter();
    entries.filter(|entry| entry["data"]["notice"] == "connectors_left_out").cloned().collect()
}

/// rust-only: a Bot whose chosen connection is away does not answer without it: the refusal names it, and
/// the model is not asked. As soon as the connection answers, so does the Bot (`MCP server ... is
/// unavailable`, main/services/mcp-tool-discovery-core.ts:155)
#[tokio::test(flavor = "multi_thread")]
async fn a_bot_never_answers_without_a_connection_the_person_chose() {
    let tmp = temp_dir();
    let mut host = Host::open(tmp.path()).await;
    let up = Arc::new(AtomicBool::new(true));
    let server = calendar(Arc::clone(&up)).await;
    save_connection(&host.dir, &over_http(&server));
    let ticked = Ticked { connections: &["Calendar"], ..Ticked::default() };
    host.bot_id = create_custom_bot(&host.bots, "Planner", "Plan", &ticked).await;
    up.store(false, Ordering::SeqCst);
    let _ = host.restart().await;

    let refused = host.bots.send_durable(&host.bot_id, "What is on today?", None, None).await.unwrap_err();
    assert!(refused.contains("MCP server \"Calendar\" is unavailable: "), "{refused}");
    assert_eq!(host.asked(), 0, "the model was asked");

    up.store(true, Ordering::SeqCst);
    host.script([Reply::Say("Nothing.")]);
    let answer = host.bots.send_durable(&host.bot_id, "What is on today?", None, None).await.unwrap();
    assert_eq!(answer["reply"], "Nothing.");
    assert!(host.asked.lock().unwrap()[0].contains("list_events"), "the Bot has the connection's tools");
    host.close().await;
}

/// rust-only: a Bot is not given a connection that is away: nobody could check its tools. What the Bot
/// may do stays as it was
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_that_is_away_cannot_be_given_to_a_bot() {
    let tmp = temp_dir();
    let mut host = Host::open(tmp.path()).await;
    let up = Arc::new(AtomicBool::new(true));
    let server = calendar(Arc::clone(&up)).await;
    save_connection(&host.dir, &over_http(&server));
    let ticked = Ticked { connections: &["Calendar"], ..Ticked::default() };
    let mut wanted = custom_access(&host.bots, &ticked).await;
    host.bot_id = create_custom_bot(&host.bots, "Planner", "Plan", &Ticked::default()).await;
    up.store(false, Ordering::SeqCst);
    let _ = host.restart().await;

    let offered = catalog(&host.bots).await;
    assert_eq!(offered["connections"][0]["available"], false, "{offered}");
    wanted["catalogRevision"] = offered["revision"].clone();
    let refused = save_access(&host.bots, &host.bot_id, wanted).await.unwrap_err();
    // Main's words (bot-capability-bindings.ts:1156).
    assert!(refused.contains("Bot Custom access contains an unavailable connection."), "{refused}");

    up.store(true, Ordering::SeqCst);
    host.script([Reply::Say("Nothing.")]);
    let _ = host.bots.send_durable(&host.bot_id, "What is on today?", None, None).await.unwrap();
    assert!(!host.asked.lock().unwrap()[0].contains("list_events"), "the Bot got the connection's tools");
    host.close().await;
}

/// rust-only: a Bot with full access answers without a connection that is away, and its conversation says
/// which one and why. After main's 30 s the connection is asked again. Main says nothing
/// (bot-tool-sources-main.ts:460)
#[tokio::test(flavor = "multi_thread")]
async fn a_bot_with_full_access_says_which_connection_it_went_without() {
    let tmp = temp_dir();
    let mut host = Host::open(tmp.path()).await;
    let up = Arc::new(AtomicBool::new(false));
    let server = calendar(Arc::clone(&up)).await;
    host.bot_id = create_full_bot(&host.bots, "Helper", "Help").await;
    save_connection(&host.dir, &over_http(&server));
    host.bots.stop().await;
    let clock = Arc::new(ManualClock::new(SystemClock::new().now_ms()));
    let env = EnvSnapshot::from_pairs(Vec::<(String, String)>::new());
    let bots = CliBots::create_with_clock(&host.dir, Arc::clone(&host.daemon), &env, Arc::clone(&clock) as _);
    host.bots = Arc::new(bots.unwrap());
    host.bots.ensure_init().await.unwrap();

    host.script(["Hi.", "Still here.", "Now I see it."].map(Reply::Say));
    for (said, told_before) in [("Hello", 0), ("And now?", 1)] {
        let _ = host.bots.send_durable(&host.bot_id, said, None, None).await.unwrap();
        let told = left_out(&host.bots, &host.bot_id).await;
        assert_eq!(told.len(), told_before + 1, "{told:?}");
        assert_eq!(told[told_before]["data"]["connectors"][0]["name"], "Calendar");
        assert!(!told[0]["data"]["connectors"][0]["reason"].as_str().unwrap().is_empty(), "{told:?}");
        up.store(true, Ordering::SeqCst);
    }

    // It failed 30 s ago, so it is asked again.
    clock.advance_ms(31_000);
    let answer = host.bots.send_durable(&host.bot_id, "And now?", None, None).await.unwrap();
    assert_eq!(answer["reply"], "Now I see it.");
    let offered: Vec<bool> = host.asked.lock().unwrap().iter().map(|asked| asked.contains("list_events")).collect();
    assert_eq!(offered, [false, false, true]);
    assert_eq!(left_out(&host.bots, &host.bot_id).await.len(), 2, "nothing is left out any more");
    host.close().await;
}

/// A Bot, with custom access to the connection when `chosen`, and a server that starts again after the
/// connection went quiet.
async fn quiet_host(dir: &Path, chosen: bool) -> (Host, std::path::PathBuf) {
    let mut host = Host::open(dir).await;
    let quiet = dir.join("quiet");
    save_connection(&host.dir, &quiet_later(&quiet));
    let ticked = Ticked { connections: &["Calendar"], others: &["Schedules"], ..Ticked::default() };
    host.bot_id = if chosen {
        create_custom_bot(&host.bots, "Planner", "Plan", &ticked).await
    } else {
        create_full_bot(&host.bots, "Helper", "Help").await
    };
    host.bots.stop().await;
    std::fs::write(&quiet, "").unwrap();
    // A server that starts asks every connection. This one is written back once it runs.
    std::fs::write(host.dir.join("aiden-mcp.json"), "[]").unwrap();
    host.bots = open_live_bots(&host.dir, Arc::clone(&host.daemon)).await;
    save_connection(&host.dir, &quiet_later(&quiet));
    (host, quiet)
}

/// rust-only: a stop ends the wait of a Bot for a connection that never answers, and leaves no start of
/// it behind. Main passes no signal there (bot-tool-sources-main.ts:460)
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_ends_the_wait_for_a_silent_connection() {
    for chosen in [true, false] {
        let tmp = temp_dir();
        let (host, quiet) = quiet_host(tmp.path(), chosen).await;
        let (bots, bot_id) = (Arc::clone(&host.bots), host.bot_id.clone());
        let sending = tokio::spawn(async move { bots.send_durable(&bot_id, "Hello", None, None).await });
        until("the connection starts", || quiet_process(&quiet).is_some()).await;
        let _ = host.bots.command(&["stop".into(), host.bot_id.clone()]).await.unwrap();
        let ended = tokio::time::timeout(SOON, sending).await.expect("the message still waits").unwrap();
        assert_eq!(ended.unwrap_err(), "You stopped this message before it was sent.", "chosen: {chosen}");
        let pid = quiet_process(&quiet).unwrap();
        until("the connection still starts", || !aiden_server::serve_lifetime::pid_alive(pid)).await;
        assert_eq!(host.asked(), 0, "the model was asked");
        host.close().await;
    }
}

/// rust-only: the same for a routine's run that is cancelled: main ends the run but goes on with the
/// send (`abortable`, scheduled-bot-routines.ts:500-513)
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_routine_leaves_no_start_of_a_silent_connection() {
    for chosen in [true, false] {
        let tmp = temp_dir();
        let (host, quiet) = quiet_host(tmp.path(), chosen).await;
        let scheduler = host.scheduler();
        let run = {
            let scheduler = Arc::clone(&scheduler);
            tokio::spawn(async move { scheduler.run_now(TASK, None).await })
        };
        until("the connection starts", || quiet_process(&quiet).is_some()).await;
        assert!(scheduler.cancel_running(TASK));
        let _ = tokio::time::timeout(SOON, run).await.expect("the run still waits").unwrap().unwrap();
        let runs = scheduler.store.runs(TASK, 5).await;
        let ended: Vec<_> = runs.iter().map(|run| (run.result, run.error.as_deref())).collect();
        assert_eq!(ended, [(ScheduledRunResult::Blocked, Some("Routine was cancelled."))], "chosen: {chosen}");
        let pid = quiet_process(&quiet).unwrap();
        until("the connection still starts", || !aiden_server::serve_lifetime::pid_alive(pid)).await;
        assert_eq!(host.asked(), 0, "the model was asked");
        host.close().await;
    }
}

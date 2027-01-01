//! What a durable Bot does on `aiden serve` when a connection the person approved does not answer.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aiden_core::{Clock, EnvSnapshot, SystemClock};
use aiden_schedule::types::ScheduledRunResult;
use aiden_server::serve_parity::credentials::InsightCredentials;
use aiden_server::serve_parity::mcp_and_oauth::{mcp_credential_id, mcp_oauth_binding_for_server};
use aiden_server::serve_startup::CliBots;
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::serve_parity::bot::phones::Phone;
use crate::serve_parity::bot::routine_turns::{Host, Reply, TASK};
use crate::serve_parity::bot::setup::{
    Ticked, catalog, create_custom_bot, create_full_bot, custom_access, save_access,
};
use crate::serve_parity::bots_and_subagents::open_live_bots;
use crate::serve_parity::support::{FakeOAuthOptions, FakeOAuthServer, LoopbackServer, ManualClock, temp_dir};

/// How a phone's line about the calendar begins.
const WORD: &str = "Calendar was left out of this reply: ";

/// Less than the 10 s a connection has to connect.
const SOON: Duration = Duration::from_secs(5);

/// A calendar that is down until `up` is set.
async fn calendar(up: Arc<AtomicBool>) -> LoopbackServer {
    calendar_that_answers(move || up.load(Ordering::SeqCst)).await
}

/// A calendar that is down for each request `answers` says no to.
async fn calendar_that_answers(answers: impl Fn() -> bool + Send + Sync + 'static) -> LoopbackServer {
    LoopbackServer::start_sync(move |_method, _path, _headers, body| {
        if !answers() {
            return (503, "text/plain".into(), "down\n\n".repeat(400));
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
    save_connections(dir, &json!([connection]));
}

fn save_connections(dir: &Path, connections: &Value) {
    std::fs::write(dir.join("aiden-mcp.json"), connections.to_string()).unwrap();
}

fn over_http(server: &LoopbackServer) -> Value {
    json!({ "id": "cal", "name": "Calendar", "transport": "http", "url": server.base_url(), "enabled": true })
}

/// A connection that answers at first, and never again once `quiet` exists. Then it leaves its process
/// id in `quiet`.
fn quiet_later(id: &str, name: &str, quiet: &Path) -> Value {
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
    json!({ "id": id, "name": name, "transport": "stdio", "command": "/bin/sh",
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

/// Starts the server again on a clock that the test moves.
async fn on_a_clock(host: &mut Host) -> Arc<ManualClock> {
    host.bots.stop().await;
    let clock = Arc::new(ManualClock::new(SystemClock::new().now_ms()));
    let env = EnvSnapshot::from_pairs(Vec::<(String, String)>::new());
    let bots = CliBots::create_with_clock(&host.dir, Arc::clone(&host.daemon), &env, Arc::clone(&clock) as _);
    host.bots = Arc::new(bots.unwrap());
    host.bots.ensure_init().await.unwrap();
    clock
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
    drop(host.restart().await);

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

/// rust-only: a phone is told which chosen connection is away, as a refusal that changed nothing, so the
/// same request is answered once the connection is back (bot-session-service.ts:1406-1420)
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_is_told_which_connection_is_away_and_may_send_again() {
    let tmp = temp_dir();
    let mut host = Host::open(tmp.path()).await;
    let up = Arc::new(AtomicBool::new(true));
    let server = calendar(Arc::clone(&up)).await;
    save_connection(&host.dir, &over_http(&server));
    let ticked = Ticked { connections: &["Calendar"], ..Ticked::default() };
    host.bot_id = create_custom_bot(&host.bots, "Planner", "Plan", &ticked).await;
    up.store(false, Ordering::SeqCst);
    drop(host.restart().await);

    let phone = Phone::pair(&host).await;
    let send = async || phone.post(&host.path("messages"), "phone-refused-002", json!({ "text": "Today?" })).await;
    let (status, refused) = send().await;
    assert_eq!((status, &refused["error"]["code"]), (409, &json!("operation_stale")), "{refused}");
    let why = refused["error"]["message"].as_str().unwrap();
    assert!(why.contains("MCP server \"Calendar\" is unavailable"), "{refused}");
    assert_eq!(host.asked(), 0, "the model was asked");

    up.store(true, Ordering::SeqCst);
    host.script([Reply::Say("Nothing.")]);
    let (status, receipt) = send().await;
    assert_eq!((status, &receipt["deduped"]), (200, &json!(false)), "{receipt}");
    let _ = phone.session_when(&host, |session| session["entries"].to_string().contains("Nothing.")).await;
    phone.remote.stop().await;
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
    drop(host.restart().await);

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

/// rust-only: Resume from a phone while a chosen connection is away names it, and the same Resume goes on once
/// it answers. It used to say that the Bot's access changed
#[tokio::test(flavor = "multi_thread")]
async fn resume_from_a_phone_names_the_connection_that_is_away() {
    let tmp = temp_dir();
    let mut host = Host::open(tmp.path()).await;
    let up = Arc::new(AtomicBool::new(true));
    let server = calendar(Arc::clone(&up)).await;
    save_connection(&host.dir, &over_http(&server));
    let ticked = Ticked { connections: &["Calendar"], ..Ticked::default() };
    host.bot_id = create_custom_bot(&host.bots, "Planner", "Plan", &ticked).await;
    host.script([Reply::Hold]);
    let asked = host.say("What is on today?");
    host.wait_asked(1).await;
    host.cut_off().await;
    drop(asked.await.unwrap());
    up.store(false, Ordering::SeqCst);
    drop(host.restart().await);

    let phone = Phone::pair(&host).await;
    let resume = async || phone.post(&host.path("resume"), "phone-resume-0001", json!({})).await;
    let (status, refused) = resume().await;
    assert_eq!((status, &refused["error"]["code"]), (409, &json!("operation_stale")), "{refused}");
    let why = refused["error"]["message"].as_str().unwrap();
    assert!(why.starts_with("MCP server \"Calendar\" is unavailable: "), "{why}");
    let session = phone.session(&host).await;
    assert_eq!(session["state"], "interrupted", "{session}");
    assert!(session.get("blocked").is_none(), "{session}");

    up.store(true, Ordering::SeqCst);
    host.script([Reply::Say("Nothing today.")]);
    let (status, resumed) = resume().await;
    assert_eq!((status, &resumed["state"]), (200, &json!("running")), "{resumed}");
    let _ = phone.session_when(&host, |session| session["entries"].to_string().contains("Nothing today.")).await;
    phone.remote.stop().await;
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
    let clock = on_a_clock(&mut host).await;

    host.script(["Hi.", "Still here.", "Now I see it."].map(Reply::Say));
    for (said, told_before) in [("Hello", 0), ("And now?", 1)] {
        let _ = host.bots.send_durable(&host.bot_id, said, None, None).await.unwrap();
        let told = left_out(&host.bots, &host.bot_id).await;
        assert_eq!(told.len(), told_before + 1, "{told:?}");
        assert_eq!(told[told_before]["data"]["connectors"][0]["name"], "Calendar");
        // What the server answered, on one line and cut.
        let reason = told[0]["data"]["connectors"][0]["reason"].as_str().unwrap();
        assert!(reason.contains("down down") && reason.chars().count() == 200, "{told:?}");
        up.store(true, Ordering::SeqCst);
    }

    // It failed 30 s ago, so it is asked again.
    clock.advance_ms(31_000);
    let answer = host.bots.send_durable(&host.bot_id, "And now?", None, None).await.unwrap();
    assert_eq!(answer["reply"], "Now I see it.");
    let offered: Vec<bool> = host.asked.lock().unwrap().iter().map(|asked| asked.contains("list_events")).collect();
    assert_eq!(offered, [false, false, true]);
    assert_eq!(left_out(&host.bots, &host.bot_id).await.len(), 2, "nothing is left out any more");

    // A phone shows only entries it knows, so it gets a message of the Bot.
    let phone = Phone::pair(&host).await;
    let session = phone.get(&format!("/bots/{}/session", host.bot_id)).await;
    let entries = session["entries"].as_array().unwrap();
    let is_word = |entry: &&Value| entry["text"].as_str().is_some_and(|text| text.starts_with(WORD));
    let words: Vec<_> = entries.iter().filter(is_word).collect();
    assert_eq!(words.len(), 2, "{session}");
    let mut fields: Vec<_> = words[0].as_object().unwrap().keys().map(String::as_str).collect();
    fields.sort_unstable();
    assert_eq!(fields, ["id", "role", "text", "type"], "the apps refuse any other field");
    assert_eq!((&words[0]["type"], &words[0]["role"]), (&json!("message"), &json!("assistant")));
    assert!(!session.to_string().contains("connectors_left_out"), "{session}");
    phone.remote.stop().await;
    host.close().await;
}

/// rust-only: a turn that goes on after the server restarted, and a message that waited meanwhile, say
/// which connection they went without
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_that_goes_on_after_a_restart_says_what_it_went_without() {
    let tmp = temp_dir();
    let mut host = Host::open(tmp.path()).await;
    let up = Arc::new(AtomicBool::new(true));
    let server = calendar(Arc::clone(&up)).await;
    host.bot_id = create_full_bot(&host.bots, "Helper", "Help").await;
    save_connection(&host.dir, &over_http(&server));
    host.script([Reply::Hold]);
    let first = host.say("Hello");
    host.wait_asked(1).await;
    drop(host.say("And tomorrow?"));
    host.wait_queued(1).await;
    host.cut_off().await;
    drop(first.await.unwrap());
    assert!(left_out(&host.bots, &host.bot_id).await.is_empty(), "the turn had the connection");

    up.store(false, Ordering::SeqCst);
    drop(host.restart().await);
    host.script(["Nothing today.", "Nor tomorrow."].map(Reply::Say));
    let resumed = host.bots.resume_durable(&host.bot_id, None).await.unwrap();
    assert_eq!(resumed["reply"], "Nothing today.");
    let done = async {
        while host.status().await["entries"].as_array().unwrap().iter().all(|entry| entry["content"] != "Nor tomorrow.")
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(SOON, done).await.expect("the message that waited is answered");
    let session = host.status().await;
    let shown = session["entries"].as_array().unwrap().iter();
    let shown: Vec<_> =
        shown.map(|entry| entry["content"].as_str().or(entry["data"]["notice"].as_str()).unwrap_or("-")).collect();
    let told = "connectors_left_out";
    assert_eq!(shown, ["Hello", told, "Nothing today.", "And tomorrow?", told, "Nor tomorrow."], "{session}");
    host.close().await;
}

/// rust-only: a Bot that has a connection's tools doesn't say it went without it, although the look at what
/// Bots may use met it just while it was away. The tools seen a minute ago stay in use then
/// (`BOT_MCP_SCOPE_GRACE_MS`, main/services/bot-mcp-inventory.ts)
#[tokio::test(flavor = "multi_thread")]
async fn a_bot_that_has_the_tools_says_nothing_of_a_look_that_failed() {
    let tmp = temp_dir();
    let mut host = Host::open(tmp.path()).await;
    let stumbles = Arc::new(AtomicBool::new(false));
    let once = Arc::clone(&stumbles);
    let server = calendar_that_answers(move || !once.swap(false, Ordering::SeqCst)).await;
    host.bot_id = create_full_bot(&host.bots, "Helper", "Help").await;
    save_connection(&host.dir, &over_http(&server));
    let clock = on_a_clock(&mut host).await;
    host.script(["Nothing.", "Still nothing."].map(Reply::Say));
    let _ = host.say("What is on?").await.unwrap().unwrap();

    clock.advance_ms(61_000);
    stumbles.store(true, Ordering::SeqCst);
    assert_eq!(host.say("And now?").await.unwrap().unwrap()["reply"], "Still nothing.");
    assert!(!stumbles.load(Ordering::SeqCst), "the connection was asked, and failed once");
    assert!(host.asked.lock().unwrap().iter().all(|asked| asked.contains("list_events")), "the Bot has the tools");
    assert_eq!(left_out(&host.bots, &host.bot_id).await, Vec::<Value>::new());
    host.close().await;
}

/// rust-only: a message sent again after its turn failed takes the failed one's place, also when Aiden
/// said between them what the turn went without
#[tokio::test(flavor = "multi_thread")]
async fn a_message_sent_again_is_shown_once_with_what_it_went_without() {
    let tmp = temp_dir();
    let mut host = Host::open(tmp.path()).await;
    let server = calendar(Arc::default()).await;
    host.bot_id = create_full_bot(&host.bots, "Helper", "Help").await;
    save_connection(&host.dir, &over_http(&server));
    let _ = host.say("Again").await.unwrap().unwrap_err();
    assert_eq!(left_out(&host.bots, &host.bot_id).await.len(), 1);
    host.script([Reply::Say("Here.")]);
    assert_eq!(host.say("Again").await.unwrap().unwrap()["reply"], "Here.");
    let session = host.status().await;
    let again = session["entries"].as_array().unwrap().iter().filter(|entry| entry["content"] == "Again").count();
    assert_eq!((again, left_out(&host.bots, &host.bot_id).await.len()), (1, 1), "{session}");
    host.close().await;
}

/// A Bot, with custom access to the connection when `chosen`, and a server that starts again after the
/// connection went quiet.
async fn quiet_host(dir: &Path, chosen: bool) -> (Host, std::path::PathBuf) {
    quiet_host_after(dir, chosen, async |_| {}).await
}

/// The same after `before`, which the Bot does while the connection answers.
async fn quiet_host_after(dir: &Path, chosen: bool, before: impl AsyncFn(&Host)) -> (Host, std::path::PathBuf) {
    let mut host = Host::open(dir).await;
    let quiet = dir.join("quiet");
    save_connection(&host.dir, &quiet_later("cal", "Calendar", &quiet));
    let ticked = Ticked { connections: &["Calendar"], others: &["Schedules"], ..Ticked::default() };
    host.bot_id = if chosen {
        create_custom_bot(&host.bots, "Planner", "Plan", &ticked).await
    } else {
        create_full_bot(&host.bots, "Helper", "Help").await
    };
    before(&host).await;
    host.bots.stop().await;
    std::fs::write(&quiet, "").unwrap();
    // A server that starts asks every connection. This one is written back once it runs.
    std::fs::write(host.dir.join("aiden-mcp.json"), "[]").unwrap();
    host.bots = open_live_bots(&host.dir, Arc::clone(&host.daemon)).await;
    save_connection(&host.dir, &quiet_later("cal", "Calendar", &quiet));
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

/// main bot-session-service.ts:1183-1185, :1814-1819: a Stop comes after a Resume that was asked for before
/// it, so the turn does not go on. Here it also ends the Resume's wait for a connection, and the turn can still
/// be resumed later
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_from_a_phone_ends_a_resume_that_waits_for_a_silent_connection() {
    for chosen in [true, false] {
        let tmp = temp_dir();
        let (host, quiet) = quiet_host_after(tmp.path(), chosen, async |host| {
            host.script([Reply::Hold]);
            let asked = host.say("What is on today?");
            host.wait_asked(1).await;
            host.cut_off().await;
            drop(asked.await.unwrap());
        })
        .await;
        let phone = Phone::pair(&host).await;
        let resume = async |key| phone.post(&host.path("resume"), key, json!({})).await;
        let stop = async {
            until("the connection starts", || quiet_process(&quiet).is_some()).await;
            phone.post(&host.path("stop"), "phone-stop-000001", json!({})).await
        };
        let both = async { tokio::join!(resume("phone-resume-0002"), stop) };
        let (resumed, stopped) = tokio::time::timeout(SOON, both).await.expect("the Resume still waits");
        for (status, session) in [resumed, stopped, (200, phone.session(&host).await)] {
            assert_eq!((status, &session["state"]), (200, &json!("interrupted")), "chosen: {chosen}: {session}");
            assert!(session.get("blocked").is_none(), "chosen: {chosen}: {session}");
        }
        let pid = quiet_process(&quiet).unwrap();
        until("the connection still starts", || !aiden_server::serve_lifetime::pid_alive(pid)).await;
        assert_eq!(host.asked(), 1, "chosen: {chosen}: the model was asked again");

        // A chosen connection that was not there when the server started is for the person to review.
        if !chosen {
            std::fs::remove_file(&quiet).unwrap();
            host.script([Reply::Say("Nothing today.")]);
            let (status, resumed) = resume("phone-resume-0003").await;
            assert_eq!((status, &resumed["state"]), (200, &json!("running")), "{resumed}");
            let _ =
                phone.session_when(&host, |session| session["entries"].to_string().contains("Nothing today.")).await;
        }
        phone.remote.stop().await;
        host.close().await;
    }
}

/// rust-only: the same for a connection the Bot was not given. Reading what the Bot may use asks that one
/// too (`snapshotForRuntime`, packages/cli/src/bots.ts:363-371), and the message went out after the Stop
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_ends_the_wait_for_a_connection_the_bot_was_not_given() {
    let tmp = temp_dir();
    let mut host = Host::open(tmp.path()).await;
    let server = calendar(Arc::new(AtomicBool::new(true))).await;
    save_connection(&host.dir, &over_http(&server));
    let ticked = Ticked { connections: &["Calendar"], ..Ticked::default() };
    host.bot_id = create_custom_bot(&host.bots, "Planner", "Plan", &ticked).await;
    drop(host.restart().await);
    let quiet = host.dir.join("quiet");
    std::fs::write(&quiet, "").unwrap();
    save_connections(&host.dir, &json!([over_http(&server), quiet_later("mail", "Mail", &quiet)]));

    let sending = host.say("Hello");
    until("the connection starts", || quiet_process(&quiet).is_some()).await;
    host.stop_bot().await;
    let ended = tokio::time::timeout(SOON, sending).await.expect("the message still waits").unwrap();
    assert_eq!(ended.unwrap_err(), "You stopped this message before it was sent.");
    let pid = quiet_process(&quiet).unwrap();
    until("the connection still starts", || !aiden_server::serve_lifetime::pid_alive(pid)).await;
    assert_eq!(host.asked(), 0, "the model was asked");

    // It is no concern of this Bot's, so the next message only waits for it.
    std::fs::remove_file(&quiet).unwrap();
    host.script([Reply::Say("Hi.")]);
    assert_eq!(host.say("Hello").await.unwrap().unwrap()["reply"], "Hi.");
    host.close().await;
}

/// rust-only: an authorization server that takes a refresh token hands out the next one once. A stop
/// while it answers must not lose that one, or the person has to sign in again
/// (`refresh`, packages/cli/src/mcp.ts:376-398, is not ended by a stop either)
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_while_a_sign_in_is_renewed_keeps_the_new_one() {
    let tmp = temp_dir();
    let mut host = Host::open(tmp.path()).await;
    let (asked, answers) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let oauth = FakeOAuthServer::start(FakeOAuthOptions {
        before_refresh_response: Some({
            let (asked, answers) = (Arc::clone(&asked), Arc::clone(&answers));
            Arc::new(move || {
                let (asked, answers) = (Arc::clone(&asked), Arc::clone(&answers));
                Box::pin(async move {
                    asked.notify_one();
                    answers.notified().await;
                })
            })
        }),
        ..FakeOAuthOptions::default()
    })
    .await;
    host.bot_id = create_full_bot(&host.bots, "Helper", "Help").await;
    let server = json!({
        "id": "remote", "name": "Remote", "transport": "http", "url": oauth.mcp_url(), "enabled": true, "oauth": true,
    });
    let session = json!({
        "authorizationBinding": mcp_oauth_binding_for_server(&server).unwrap(),
        "grantId": "sign-in-1",
        "clientInformation": { "client_id": "registered" },
        "tokens": { "access_token": "used-up", "refresh_token": "only-once", "token_type": "Bearer" },
    });
    let (credentials, id) = (InsightCredentials::new(&host.dir), mcp_credential_id(&server));
    credentials.write(&id, &session.to_string()).await.unwrap();
    save_connection(&host.dir, &server);

    let sending = host.say("Hello");
    tokio::time::timeout(SOON, asked.notified()).await.expect("the sign-in is renewed");
    host.stop_bot().await;
    let ended = tokio::time::timeout(SOON, sending).await.expect("the message still waits").unwrap();
    assert_eq!(ended.unwrap_err(), "You stopped this message before it was sent.");
    answers.notify_one();
    let saved = async {
        loop {
            let saved = credentials.read(&id).await.unwrap().unwrap();
            let saved: Value = serde_json::from_str(&saved).unwrap();
            if saved["tokens"]["access_token"] == json!(oauth.current_access_token()) {
                return saved["tokens"]["refresh_token"].as_str().unwrap().to_owned();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let saved = tokio::time::timeout(SOON, saved).await.expect("the new sign-in is saved");
    assert!(saved.starts_with("ref-refreshed-"), "{saved}");

    host.script([Reply::Say("Hi.")]);
    assert_eq!(host.say("Hello again").await.unwrap().unwrap()["reply"], "Hi.");
    assert!(host.asked.lock().unwrap()[0].contains("remote__ping"), "the connection works");
    assert_eq!(oauth.seen().refresh_count, 1);
    oauth.stop();
    host.close().await;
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

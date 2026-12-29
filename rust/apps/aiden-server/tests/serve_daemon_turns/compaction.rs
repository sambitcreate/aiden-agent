//! port-of: packages/cli/tests/daemon-turns.test.mjs
//!
//! What a serve compaction keeps: an unread tool result, a tail that fits, or nothing but the
//! summary (main's #1242).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_server::daemon_turns::atomic_json;

use super::support::{
    BeginTurnOpts, DaemonFixture, FixtureOptions, begin_turn, call_tools_at_context, hang_after, large_prompt_reply,
    refuse_key, reply, reply_at_context,
};

/// Runs one turn of `chat_id` to its end.
async fn turn(f: &DaemonFixture, chat_id: &str, stream: u32, text: &str) {
    let opts = BeginTurnOpts {
        stream_id: Some(format!("stream-{stream}")),
        text: text.to_owned(),
        create: stream == 1,
        ..BeginTurnOpts::default()
    };
    let _ = begin_turn(&f.daemon, &f.workspace, &f.provider_id, chat_id, opts).await.unwrap();
    f.daemon.wait_for_chat_idle(chat_id).await;
}

fn last_request(f: &DaemonFixture) -> String {
    aiden_json::to_string(f.server.request_bodies().last().unwrap().get("messages").unwrap())
}

fn keep_only_the_newest_message(f: &DaemonFixture) {
    atomic_json(&f.dir.join("settings.json"), &json!({ "compaction": { "keepRecentTokens": 1 } })).unwrap();
}

/// rust-only: main's "a serve compaction in the middle of a turn keeps a tool result the model
/// has not read".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_compaction_in_the_middle_of_a_turn_keeps_an_unread_tool_result() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    keep_only_the_newest_message(&f);
    let body = "n".repeat(12_000);
    std::fs::write(f.dir.join("notes.txt"), format!("NOTES_START {body} NOTES_END")).unwrap();
    f.server.push_step(reply("Hello."));
    turn(&f, "unread", 1, "Hello.").await;

    let read = ("read_file".to_owned(), json!({ "path": "notes.txt" }));
    f.server.push_step(call_tools_at_context(vec![read], 20_000));
    f.server.push_step(reply("## Goal\nRead the notes."));
    f.server.push_step(reply("Read them."));
    turn(&f, "unread", 2, "Read notes.txt.").await;

    assert!(!f.daemon.compaction_summaries("unread").is_empty(), "the turn compacted");
    let next = last_request(&f);
    assert!(next.contains("## Goal"), "the next request carries the summary: {next}");
    assert!(next.contains(&format!("NOTES_START {body} NOTES_END")), "and the unread result in full");
    f.daemon.stop().await;
}

/// rust-only: main's "a serve compaction that keeps no message continues from its summary alone".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_compaction_that_keeps_no_message_continues_from_its_summary() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    keep_only_the_newest_message(&f);
    f.server.push_step(reply("Hello."));
    turn(&f, "emptied", 1, "Hello.").await;

    f.server.push_step(reply_at_context(&format!("LONG_REPLY {}", "r".repeat(12_000)), 20_000));
    f.server.push_step(reply("## Goal\nWrite the long reply."));
    turn(&f, "emptied", 2, "Write a lot.").await;
    assert_eq!(f.daemon.compaction_summaries("emptied").len(), 1, "the turn compacted");

    f.server.push_step(reply("Continuing."));
    turn(&f, "emptied", 3, "Carry on.").await;
    let next = last_request(&f);
    assert!(next.contains("Write the long reply"), "the summary is sent: {next}");
    assert!(next.contains("Carry on"));
    assert!(!next.contains("LONG_REPLY"), "the summarized reply is not");
    f.daemon.stop().await;
}

/// rust-only: main's "a serve compaction on a small window keeps the recent turn that fits". Pi's
/// default budgets exceed this window, so its trigger is always met there; here the budgets are
/// fitted to the window first, so the replies report the context they fill.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_compaction_on_a_small_window_keeps_the_recent_turn_that_fits() {
    let model_patch = Some(json!({ "contextWindow": 16_000 }));
    let f = DaemonFixture::new(FixtureOptions { model_patch, ..FixtureOptions::default() }).await;
    f.server.push_step(reply(&format!("FIRST_REPLY {}", "f".repeat(60_000))));
    turn(&f, "small", 1, "Hello.").await;

    f.server.push_step(reply_at_context(&format!("SECOND_REPLY {}", "s".repeat(24_000)), 15_100));
    f.server.push_step(reply("## Goal\nWrite two replies."));
    turn(&f, "small", 2, "And again.").await;
    assert_eq!(f.daemon.compaction_summaries("small").len(), 1, "the turn compacted");

    f.server.push_step(reply("Continuing."));
    turn(&f, "small", 3, "Carry on.").await;
    let next = last_request(&f);
    assert!(!next.contains("FIRST_REPLY"));
    assert!(next.contains("SECOND_REPLY"), "the turn that fits is kept word for word");
    f.daemon.stop().await;
}

/// rust-only: a first turn that fills the window is compacted when the provider reports no usage.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_large_first_turn_compacts_when_the_provider_reports_no_usage() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    keep_only_the_newest_message(&f);
    f.server.push_step(reply_at_context(&format!("LONG_REPLY {}", "r".repeat(100_000)), 0));
    f.server.push_step(reply("## Goal\nWrite the long reply."));
    turn(&f, "unreported", 1, "Write a lot.").await;
    assert_eq!(f.daemon.compaction_summaries("unreported").len(), 1, "the turn compacted");
    f.daemon.stop().await;
}

/// Major 11: cancelling during compaction aborts the in-flight compaction HTTP call promptly,
/// and non-cancel compaction failures emit a visible `chat:status` (`compaction_failed`) event.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compaction_honors_run_abort_and_surfaces_non_cancel_failures() {
    let logged: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = Arc::clone(&logged);
    let f = DaemonFixture::new(FixtureOptions {
        on_diagnostic: Some(Arc::new(move |line: &str| log.lock().unwrap().push(line.to_owned()))),
        ..Default::default()
    })
    .await;
    keep_only_the_newest_message(&f);

    // 1. Non-cancel compaction failure emits chat:status { phase: "compaction_failed" }.
    f.server.push_step(reply("Warmup 1."));
    let _w1 =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "compact-fail", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("compact-fail").await;

    f.server.push_step(large_prompt_reply("Big turn."));
    f.server.push_step(refuse_key("q7Zp0xW3vN8mT2"));
    let t1 = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "compact-fail",
        BeginTurnOpts { stream_id: Some("cf-2".to_owned()), create: false, ..BeginTurnOpts::default() },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("compact-fail").await;
    assert_eq!(t1.owner.of("chat:done").len(), 1);
    let statuses = t1.owner.of("chat:status");
    let failed = statuses.iter().find(|ev| ev.get("phase").and_then(Value::as_str) == Some("compaction_failed"));
    let message = failed.and_then(|ev| ev.get("message")).and_then(Value::as_str);
    // rust-only: neither the chat nor the log repeats what the gateway said, which can be the key.
    assert_eq!(
        message,
        Some("The conversation could not be compacted (authentication, HTTP 401)."),
        "expected chat:status compaction_failed: {statuses:?}"
    );
    let logged = logged.lock().unwrap().join("\n");
    assert!(logged.contains("auto-compaction failed for compact-fail: authentication, HTTP 401"), "{logged}");
    assert!(!logged.contains("q7Zp0xW3"), "{logged}");

    // 2. Hanging compaction aborts promptly when the chat is cancelled.
    f.server.push_step(reply("Warmup 2."));
    let _w2 =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "compact-abort", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("compact-abort").await;

    let reqs_before = f.server.request_count();
    f.server.push_step(large_prompt_reply("Second big turn."));
    f.server.push_step(hang_after("Hanging compaction"));
    let _t2 = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "compact-abort",
        BeginTurnOpts { stream_id: Some("ca-2".to_owned()), create: false, ..BeginTurnOpts::default() },
    )
    .await
    .unwrap();
    // Wait for the compaction request itself (2nd request in this turn).
    f.server.wait_for_requests(reqs_before + 2).await;
    let started_cancel = tokio::time::Instant::now();
    f.daemon.cancel_chat("compact-abort", "user_stop").await;
    tokio::time::timeout(Duration::from_secs(2), f.daemon.wait_for_chat_idle("compact-abort"))
        .await
        .expect("compaction abort must finish promptly without waiting for hang timeout");
    assert!(started_cancel.elapsed() < Duration::from_secs(2));
    f.daemon.stop().await;
}

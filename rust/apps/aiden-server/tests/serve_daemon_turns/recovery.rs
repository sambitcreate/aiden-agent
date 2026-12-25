//! What a serve turn does when the context no longer fits or a request fails, as main's turns do
//! through Pi's session (`_checkCompaction` and `_handlePostAgentRun` of pi-coding-agent 1.5.2).

use aiden_json::{Value, json};
use aiden_server::daemon_turns::atomic_json;

use super::support::{
    BeginTurnOpts, DaemonFixture, FixtureOptions, StartedTurn, StepFn, answer, assistant_messages, begin_turn,
    call_tool, fail, read_json_file, reply, reply_at_context, wait_until,
};

const TOO_LONG: &str = "This model's maximum context length is 32000 tokens. Your messages have 40000 tokens.";

async fn fixture(settings: Value, options: FixtureOptions) -> DaemonFixture {
    let f = DaemonFixture::new(options).await;
    atomic_json(&f.dir.join("settings.json"), &settings).unwrap();
    f
}

/// Settings that keep only the newest message and wait `wait_ms` before a retry.
fn settings(wait_ms: u32) -> Value {
    json!({ "compaction": { "keepRecentTokens": 1 }, "retry": { "maxRetries": 2, "baseDelayMs": wait_ms } })
}

async fn start(f: &DaemonFixture, chat: &str, stream: u32, text: &str, steps: Vec<StepFn>) -> StartedTurn {
    for step in steps {
        f.server.push_step(step);
    }
    let opts = BeginTurnOpts {
        stream_id: Some(format!("{chat}-{stream}")),
        text: text.to_owned(),
        create: stream == 1,
        ..BeginTurnOpts::default()
    };
    begin_turn(&f.daemon, &f.workspace, &f.provider_id, chat, opts).await.unwrap()
}

/// Runs one turn to its end. Returns the requests it sent, each as text, and the turn.
async fn turn(
    f: &DaemonFixture,
    chat: &str,
    stream: u32,
    text: &str,
    steps: Vec<StepFn>,
) -> (Vec<String>, StartedTurn) {
    let before = f.server.request_count();
    let started = start(f, chat, stream, text, steps).await;
    f.daemon.wait_for_chat_idle(chat).await;
    (f.server.request_bodies()[before..].iter().map(aiden_json::to_string).collect(), started)
}

fn answers(f: &DaemonFixture, chat: &str) -> Vec<String> {
    let text = |m: Value| m.get("content").and_then(Value::as_str).unwrap_or_default().to_owned();
    assistant_messages(&f.daemon, chat).into_iter().map(text).collect()
}

/// rust-only: #1231: cached tokens fill the window as much as new ones
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_context_that_is_mostly_cached_still_compacts() {
    let f = fixture(settings(1), FixtureOptions::default()).await;
    let _ = turn(&f, "cached", 1, "Hello.", vec![reply("Hello.")]).await;
    let usage = json!({
        "prompt_tokens": 31_000, "completion_tokens": 4, "total_tokens": 31_004,
        "prompt_tokens_details": { "cached_tokens": 30_900 },
    });
    let full = answer(json!({ "role": "assistant", "content": "Plenty." }), "stop", usage);
    let _ = turn(&f, "cached", 2, "More.", vec![full, reply("## Goal\nSay hello."), reply("It asked for more.")]).await;
    assert_eq!(f.daemon.compaction_summaries("cached").len(), 1);
    f.daemon.stop().await;
}

/// rust-only: #1231: a chat that grew under a larger model is compacted before its next request
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_too_large_for_its_model_is_compacted_before_the_next_request() {
    let model_patch = Some(json!({ "contextWindow": 200_000 }));
    let f = fixture(settings(1), FixtureOptions { model_patch, ..FixtureOptions::default() }).await;
    let _ = turn(&f, "switched", 1, "Hello.", vec![reply("FIRST_REPLY")]).await;
    let _ = turn(&f, "switched", 2, "More.", vec![reply_at_context("Plenty.", 100_000)]).await;
    assert!(f.daemon.compaction_summaries("switched").is_empty(), "it fits the larger model");

    let path = f.dir.join("models.json");
    let models = aiden_json::to_string(&read_json_file(&path)).replace("200000", "32000");
    atomic_json(&path, &aiden_json::parse(&models).unwrap()).unwrap();
    let steps = vec![reply("## Goal\nSay hello."), reply("It asked for more."), reply("Carrying on.")];
    let (sent, _) = turn(&f, "switched", 3, "Carry on.", steps).await;
    let last = sent.last().unwrap();
    assert_eq!(sent.len(), 3, "two summary requests, then the turn");
    assert!(!sent[0].contains("Carry on.") && last.contains("Carry on."), "the new message is not summarized");
    assert!(last.contains("Say hello.") && !last.contains("FIRST_REPLY"), "{last}");
    f.daemon.stop().await;
}

/// rust-only: #1231: a refused request is sent again once the chat was compacted
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_that_is_too_large_is_sent_again_after_a_compaction() {
    let f = fixture(settings(1), FixtureOptions::default()).await;
    let _ = turn(&f, "overflow", 1, "Hello.", vec![reply("FIRST_REPLY")]).await;
    let steps = vec![fail("400 Bad Request", TOO_LONG), reply("## Goal\nSay hello."), reply("Carrying on.")];
    let (sent, started) = turn(&f, "overflow", 2, "Carry on.", steps).await;
    assert_eq!(sent.len(), 3, "the refused request, the summary and the second attempt");
    assert!(sent[2].contains("Say hello.") && sent[2].contains("Carry on.") && !sent[2].contains("FIRST_REPLY"));
    assert_eq!(answers(&f, "overflow"), ["FIRST_REPLY", "Carrying on."]);
    assert!(started.owner.of("chat:error").is_empty());

    let (sent, _) = turn(&f, "overflow", 3, "And now?", vec![reply("Still here.")]).await;
    assert!(!sent[0].contains("maximum context length"), "the refusal is not part of the conversation");
    f.daemon.stop().await;
}

/// rust-only: #1231: a request that is still too large after its compaction fails the turn
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_that_never_fits_is_compacted_only_once() {
    let f = fixture(settings(1), FixtureOptions::default()).await;
    let _ = turn(&f, "never", 1, "Hello.", vec![reply("Hello.")]).await;
    let refused = || fail("400 Bad Request", TOO_LONG);
    let steps = vec![refused(), reply("## Goal\nSay hello."), refused()];
    let (sent, started) = turn(&f, "never", 2, "Carry on.", steps).await;
    assert_eq!(sent.len(), 3);
    assert_eq!(started.owner.of("chat:error").len(), 1);
    f.daemon.stop().await;
}

/// rust-only: #1231: a passing failure is waited out, and a lasting one ends the turn
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_passing_failure_is_retried_and_a_lasting_one_is_not() {
    let f = fixture(settings(1), FixtureOptions::default()).await;
    let busy = || fail("529 Overloaded", "Overloaded");
    let (sent, started) = turn(&f, "busy", 1, "Hello.", vec![busy(), busy(), reply("Hello.")]).await;
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[0], sent[2], "the same request");
    assert_eq!(answers(&f, "busy"), ["Hello."]);
    assert!(started.owner.of("chat:error").is_empty());

    let (sent, started) = turn(&f, "down", 1, "Hello.", vec![busy(), busy(), busy()]).await;
    assert_eq!((sent.len(), started.owner.of("chat:error").len()), (3, 1), "two retries, then the error");

    let refused = fail("401 Unauthorized", "Invalid key");
    let (sent, started) = turn(&f, "refused", 1, "Hello.", vec![refused]).await;
    assert_eq!((sent.len(), started.owner.of("chat:error").len()), (1, 1));
    f.daemon.stop().await;
}

/// rust-only: #1231: a stop ends the wait before a retry
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_while_a_retry_waits_ends_the_turn() {
    let f = fixture(settings(60_000), FixtureOptions::default()).await;
    let started = start(&f, "waiting", 1, "Hello.", vec![fail("529 Overloaded", "Overloaded")]).await;
    f.server.wait_for_requests(1).await;
    f.daemon.cancel_chat("waiting", "user_stop").await;
    f.daemon.wait_for_chat_idle("waiting").await;
    let errors = started.owner.of("chat:error");
    assert_eq!(errors[0].get("cancelled"), Some(&Value::Bool(true)));
    assert_eq!(f.server.request_count(), 1);
    f.daemon.stop().await;
}

/// rust-only: #1231: half a summary, or none, never replaces the history
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_part_of_a_summary_never_replaces_the_history() {
    let f = fixture(settings(1), FixtureOptions::default()).await;
    let counted = json!({ "prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14 });
    let part = |text: &str, finish| answer(json!({ "role": "assistant", "content": text }), finish, counted.clone());
    for (chat, summary) in [("cut", part("## Goal\nHalf a", "length")), ("blank", part("  ", "stop"))] {
        let _ = turn(&f, chat, 1, "Hello.", vec![reply("FIRST_REPLY")]).await;
        let refused = fail("400 Bad Request", TOO_LONG);
        let (sent, started) = turn(&f, chat, 2, "Carry on.", vec![refused, summary]).await;
        assert_eq!((sent.len(), started.owner.of("chat:error").len()), (2, 1), "{chat}");
        assert!(f.daemon.compaction_summaries(chat).is_empty(), "{chat}");
        let (sent, _) = turn(&f, chat, 3, "Again.", vec![reply("Here.")]).await;
        assert!(sent[0].contains("FIRST_REPLY"), "the history is still there: {}", sent[0]);
    }
    f.daemon.stop().await;
}

/// rust-only: #1231: a continued request that gives no summary is followed by an isolated one
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_call_instead_of_a_summary_asks_for_an_isolated_one() {
    let model_patch = Some(json!({ "contextWindow": 200_000 }));
    let f = fixture(settings(1), FixtureOptions { model_patch, ..FixtureOptions::default() }).await;
    let _ = turn(&f, "tooled", 1, "Hello.", vec![reply("Hello.")]).await;
    let steps = vec![
        reply_at_context("Plenty.", 184_000),
        call_tool("list_dir", json!({ "path": "." })),
        reply("## Goal\nSay hello."),
        reply("It asked for more."),
    ];
    let (sent, _) = turn(&f, "tooled", 2, "More.", steps).await;
    assert!(sent[1].contains("\"tools\""), "the turn's own request, continued");
    assert!(!sent[2].contains("\"tools\""), "a request of its own");
    let [summary] = &f.daemon.compaction_summaries("tooled")[..] else { panic!("one summary") };
    assert!(summary.contains("Say hello."), "{summary}");
    f.daemon.stop().await;
}

/// rust-only: #1231: `PreCompact` hooks see a serve compaction, and the next `SessionStart` knows of it
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_compaction_runs_its_hooks() {
    let hook = |file: &str| json!([{ "hooks": [{ "type": "command", "command": format!("cat >> {file}") }] }]);
    let hooks = json!({ "PreCompact": hook("compacted.json"), "SessionStart": hook("started.json") });
    let f = fixture(settings(1), FixtureOptions { hooks: Some(hooks), ..FixtureOptions::default() }).await;
    let _ = turn(&f, "hooked-compaction", 1, "Hello.", vec![reply("Hello.")]).await;
    let steps = vec![reply_at_context("Plenty.", 31_000), reply("## Goal\nSay hello."), reply("It asked for more.")];
    let _ = turn(&f, "hooked-compaction", 2, "More.", steps).await;
    let _ = turn(&f, "hooked-compaction", 3, "Carry on.", vec![reply("Here.")]).await;

    // Nobody waits for a hook that only watches.
    let compacted = || std::fs::read_to_string(f.dir.join("compacted.json")).unwrap_or_default();
    wait_until(|| compacted().contains("aiden_reason"), "the PreCompact hook").await;
    let seen = compacted();
    assert!(seen.contains(r#""trigger":"auto""#) && seen.contains(r#""aiden_reason":"threshold""#), "{seen}");
    let started = std::fs::read_to_string(f.dir.join("started.json")).unwrap();
    assert_eq!(started.matches(r#""source":"startup""#).count(), 1, "{started}");
    assert_eq!(started.matches(r#""source":"compact""#).count(), 1, "{started}");
    f.daemon.stop().await;
}

//! port-of: packages/cli/tests/parity.test.mjs
//!
//! What a consultation leaves behind: its attempt and its cost
//! (`packages/cli/src/extensions/advisor.ts`, `usage-ledger.ts`).

use std::path::Path;

use aiden_json::{Value, json};
use aiden_server::daemon_turns::atomic_json;

use super::support::{
    BeginTurnOpts, DaemonFixture, FixtureOptions, StepFn, begin_turn, call_tool, call_tools, fail, hang_after,
    read_json_file, reply, tool_result_seen,
};

fn ask(f: &DaemonFixture) -> Value {
    json!({ "providerId": f.provider_id.as_str(), "modelId": "test" })
}

async fn turn(f: &DaemonFixture, chat: &str, steps: Vec<StepFn>) {
    for step in steps {
        f.server.push_step(step);
    }
    let _ = begin_turn(&f.daemon, &f.workspace, &f.provider_id, chat, BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle(chat).await;
}

fn text<'v>(value: &'v Value, key: &str) -> &'v str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn attempts(dir: &Path) -> Vec<Value> {
    let saved = read_json_file(&dir.join("advisor/advisor-attempts.json"));
    assert_eq!(saved.get("version"), Some(&json!(1)));
    saved.get("attempts").and_then(Value::as_array).cloned().unwrap()
}

/// `(requests, completedRequests, failedRequests, cancelledRequests)` of the advisor's bucket.
fn counted(dir: &Path) -> [f64; 4] {
    let usage = read_json_file(&dir.join("usage.json"));
    let buckets = usage.get("buckets").and_then(Value::as_array).cloned().unwrap();
    let bucket = buckets.iter().find(|bucket| text(bucket, "source") == "advisor").expect("the advisor's usage");
    ["requests", "completedRequests", "failedRequests", "cancelledRequests"]
        .map(|key| bucket.get(key).and_then(Value::as_f64).unwrap())
}

/// rust-only: a consultation is journalled and counted on its own, once in each response
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_consultation_is_journalled_and_counted() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let seen = "a".repeat(64);
    let counted_before = json!({ "version": 1, "buckets": [], "accountedAttempts": [seen.as_str()] });
    atomic_json(&f.dir.join("usage.json"), &counted_before).unwrap();
    for (index, chat) in ["first", "second"].into_iter().enumerate() {
        let twice = call_tools(vec![("advisor".to_owned(), ask(&f)); 2]);
        turn(&f, chat, vec![twice, reply("Check the edge cases."), reply("Finished")]).await;
        let requests = f.server.request_bodies();
        assert_eq!(requests.len(), (index + 1) * 3, "one consultation in a response");
        let told = tool_result_seen(requests.last().unwrap());
        assert!(told.contains("Check the edge cases.") && told.contains("limited to one consultation"), "{told}");
        let saved = attempts(&f.dir);
        assert_eq!(saved.len(), index + 1);
        let attempt = saved.last().unwrap();
        assert_eq!((text(attempt, "state"), attempt.get("usageRecorded")), ("completed", Some(&json!(true))));
        assert_eq!((text(attempt, "providerId"), text(attempt, "modelId")), (f.provider_id.as_str(), "test"));
        let count = (index + 1) as f64;
        assert_eq!(counted(&f.dir), [count, count, 0.0, 0.0]);
    }
    let asked = aiden_json::to_string(&f.server.request_bodies()[0]);
    assert!(asked.contains("only when the latest user request explicitly names both exact reviewer IDs"), "{asked}");
    let usage = read_json_file(&f.dir.join("usage.json"));
    let accounted = usage.get("accountedAttempts").and_then(Value::as_array).unwrap();
    assert_eq!((accounted.len(), &accounted[0]), (3, &json!(seen)));
    f.daemon.stop().await;
}

/// ts: CLI advisor failures and cancellation persist unknown attempts before marking usage
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_advisor_failures_and_cancellation_persist_unknown_attempts() {
    for mode in ["failed", "cancelled", "persistence-failed"] {
        let f = DaemonFixture::new(FixtureOptions::default()).await;
        if mode == "persistence-failed" {
            std::fs::create_dir(f.dir.join("usage.json")).unwrap();
        }
        let answer = if mode == "cancelled" { hang_after("") } else { fail("401 Unauthorized", "Bad key") };
        for step in [call_tool("advisor", ask(&f)), answer, reply("Finished")] {
            f.server.push_step(step);
        }
        let turn = begin_turn(&f.daemon, &f.workspace, &f.provider_id, mode, BeginTurnOpts::default()).await.unwrap();
        if mode == "cancelled" {
            f.server.wait_for_requests(2).await;
            assert_eq!(text(&attempts(&f.dir)[0], "state"), "dispatch_started", "written before the request");
            assert!(f.daemon.cancel(&turn.stream_id, &turn.owner.document_id));
        }
        f.daemon.wait_for_chat_idle(mode).await;
        let [attempt] = &attempts(&f.dir)[..] else { panic!("{mode}: one attempt") };
        let cancelled = mode == "cancelled";
        assert_eq!(text(attempt, "state"), if cancelled { "cancelled" } else { "failed" });
        assert_eq!(attempt.get("usageRecorded"), Some(&json!(mode != "persistence-failed")), "{mode}");
        if mode != "persistence-failed" {
            let expected = if cancelled { [1.0, 0.0, 0.0, 1.0] } else { [1.0, 0.0, 1.0, 0.0] };
            assert_eq!(counted(&f.dir), expected, "{mode}");
        }
        f.daemon.stop().await;
    }
}

/// rust-only: two chats share the journal, so one consultation does not end another's record. Main opens
/// the file anew for every turn, which marks what still runs as unknown (advisor.ts:71)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consultations_of_two_chats_keep_their_own_attempts() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    for step in [call_tool("advisor", ask(&f)), hang_after("")] {
        f.server.push_step(step);
    }
    let waiting =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "waiting", BeginTurnOpts::default()).await.unwrap();
    f.server.wait_for_requests(2).await;
    turn(&f, "done", vec![call_tool("advisor", ask(&f)), reply("Go on."), reply("Finished")]).await;
    let states = || attempts(&f.dir).iter().map(|attempt| text(attempt, "state").to_owned()).collect::<Vec<_>>();
    assert_eq!(states(), ["dispatch_started", "completed"]);
    assert!(f.daemon.cancel(&waiting.stream_id, &waiting.owner.document_id));
    f.daemon.wait_for_chat_idle("waiting").await;
    assert_eq!(states(), ["cancelled", "completed"]);
    f.daemon.stop().await;
}

/// rust-only: without a journal nothing is sent, and the turn goes on (advisor.ts:213-222)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_consultation_starts_without_its_journal() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    std::fs::create_dir(f.dir.join("advisor")).unwrap();
    std::fs::write(f.dir.join("advisor/advisor-attempts.json"), "{ not json").unwrap();
    turn(&f, "unreadable", vec![call_tool("advisor", ask(&f)), reply("Finished")]).await;
    let requests = f.server.request_bodies();
    assert_eq!(requests.len(), 2);
    assert!(tool_result_seen(&requests[1]).contains("The advisor is unavailable for this response."));
    let kept = std::fs::read_to_string(f.dir.join("advisor/advisor-attempts.json")).unwrap();
    assert_eq!(kept, "{ not json", "a file it cannot read is left alone");
    f.daemon.stop().await;
}

/// rust-only: a level the reviewer does not have is refused, not moved to the nearest one, before anything
/// is sent or journalled (advisor-runtime.ts:363-371)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_level_the_reviewer_lacks_is_refused() {
    let lacks_low = json!({ "reasoning": true, "thinkingLevelMap": { "low": null } });
    let f = DaemonFixture::new(FixtureOptions { model_patch: Some(lacks_low), ..Default::default() }).await;
    let at = |effort: &str| {
        let mut question = ask(&f);
        question.as_object_mut().unwrap().insert("effort", json!(effort));
        call_tool("advisor", question)
    };
    for (index, effort) in ["low", "xhigh"].into_iter().enumerate() {
        turn(&f, effort, vec![at(effort), reply("Finished")]).await;
        let requests = f.server.request_bodies();
        assert_eq!(requests.len(), (index + 1) * 2, "{effort}: no reviewer was asked");
        let told = tool_result_seen(requests.last().unwrap());
        assert!(told.contains("The selected advisor model is unavailable."), "{effort}: {told}");
        assert!(!f.dir.join("advisor/advisor-attempts.json").exists(), "{effort}");
    }
    turn(&f, "high", vec![at("high"), reply("Go on."), reply("Finished")]).await;
    let asked = &f.server.request_bodies()[5];
    assert_eq!(asked.get("reasoning_effort"), Some(&json!("high")));
    f.daemon.stop().await;
}

/// rust-only: a call whose arguments are wrong is told so and does not use up the one consultation
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_with_wrong_arguments_leaves_the_consultation() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let wrong = [
        json!({ "providerId": f.provider_id.as_str(), "modelId": "test", "effort": "ultra" }),
        json!({ "providerId": "", "modelId": "test" }),
        json!({ "providerId": f.provider_id.as_str(), "modelId": "m".repeat(257) }),
    ];
    let mut steps: Vec<StepFn> = wrong.into_iter().map(|question| call_tool("advisor", question)).collect();
    steps.extend([call_tool("advisor", ask(&f)), reply("Go on."), reply("Finished")]);
    turn(&f, "wrong", steps).await;
    let requests = f.server.request_bodies();
    assert_eq!(requests.len(), 6);
    for request in &requests[1..=3] {
        let told = tool_result_seen(request);
        assert!(told.contains(r#"Validation failed for tool \"advisor\""#), "{told}");
    }
    assert!(tool_result_seen(&requests[5]).contains("Go on."));
    assert_eq!(attempts(&f.dir).len(), 1);
    f.daemon.stop().await;
}

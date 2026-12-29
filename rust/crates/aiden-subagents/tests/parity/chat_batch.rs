//! One reply's helper batch while the person steers, stops or compacts it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aiden_agent_core::{AgentMessage, CancelSignal};
use aiden_pi_ai::{Content, StopReason};
use aiden_subagents::chat_batch::{ChatBatchTurnInfo, FinishTurnAction, SubagentChatBatch};
use serde_json::json;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

fn message(wire: serde_json::Value) -> AgentMessage {
    serde_json::from_value(wire).expect("a message")
}

fn receipt(call: &str) -> AgentMessage {
    message(json!({ "role": "toolResult", "toolName": "subagent", "toolCallId": call, "isError": false,
        "content": [{ "type": "text", "text": "working" }], "timestamp": 1 }))
}

fn answered() -> ChatBatchTurnInfo {
    ChatBatchTurnInfo { stop_reason: StopReason::Stop, tool_results_len: 0 }
}

fn texts(messages: &[AgentMessage]) -> Vec<String> {
    let results = messages.iter().filter_map(|message| match message {
        AgentMessage::ToolResult(result) => Some(result),
        _ => None,
    });
    results.map(|result| format!("{}: {}", result.tool_call_id, text(&result.content))).collect()
}

fn text(content: &[Content]) -> &str {
    match content {
        [Content::Text(text)] => &text.text,
        other => panic!("one text: {other:?}"),
    }
}

async fn soon<T>(what: &str, work: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), work).await.unwrap_or_else(|_| panic!("{what}: still waiting"))
}

/// Starts `call`, steers the reply, and gives what ends its helpers.
async fn steered(batch: &Arc<SubagentChatBatch>, call: &'static str, follow_up: bool) -> oneshot::Sender<String> {
    let (ends, ended) = oneshot::channel::<String>();
    let (launched, started) = oneshot::channel::<()>();
    let running = Arc::clone(batch);
    let run = tokio::spawn(async move {
        running
            .run(call, follow_up, None, move |_, _| {
                Box::pin(async move {
                    launched.send(()).ok();
                    Ok(ended.await.unwrap_or_default())
                })
            })
            .await
    });
    if !follow_up {
        soon("the helpers start", started).await.expect("started");
    } else {
        // It waits behind the first batch, so nothing says it was asked.
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }
    batch.user_input();
    let answer = soon("the steer frees the call", run).await.expect("joined").expect("a receipt");
    assert!(answer.contains("still working"), "{answer}");
    ends
}

/// The person's message may land while the helpers are still being launched; it must not be lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_steer_during_the_launch_frees_the_call() {
    for _ in 0..200 {
        let batch = Arc::new(SubagentChatBatch::new());
        let steer = Arc::clone(&batch);
        let run = batch.run("audit", false, None, move |scope, _| {
            steer.user_input();
            Box::pin(async move {
                scope.cancelled().await;
                Ok(String::new())
            })
        });
        assert!(soon("the steer", run).await.unwrap().contains("still working"));
        soon("the close", batch.close()).await;
    }
}

/// A follow-up the person asked for starts when the first batch ends, and both reports arrive once
/// each, in their own receipts, on every later request.
#[tokio::test]
async fn a_follow_up_queues_behind_the_batch_and_both_reports_arrive() {
    let batch = Arc::new(SubagentChatBatch::new());
    let first = steered(&batch, "first", false).await;
    let second = steered(&batch, "second", true).await;
    let ends = Arc::clone(&batch);
    let turn = tokio::spawn(async move { ends.finish_turn(&answered(), None).await });
    first.send("first report".to_owned()).unwrap();
    second.send("second report".to_owned()).unwrap();
    assert_eq!(soon("the turn", turn).await.unwrap(), Some(FinishTurnAction::Continue));
    for _ in 0..2 {
        let seen = batch.context(vec![receipt("first"), receipt("second")], 2.0);
        assert_eq!(texts(&seen), ["first: first report", "second: second report"]);
    }
    assert_eq!(batch.finish_turn(&answered(), None).await, None, "nothing is owed any more");
}

/// Compaction may drop the receipt; the report then comes as its own call and result.
#[tokio::test]
async fn a_report_whose_receipt_was_compacted_away_comes_with_its_own_call() {
    let batch = Arc::new(SubagentChatBatch::new());
    steered(&batch, "audit", false).await.send("the finding".to_owned()).unwrap();
    assert_eq!(soon("the turn", batch.finish_turn(&answered(), None)).await, Some(FinishTurnAction::Continue));
    let reply = message(json!({ "role": "assistant", "content": [{ "type": "text", "text": "Waiting." }],
        "api": "openai-completions", "provider": "local", "model": "m", "stopReason": "stop", "timestamp": 1,
        "usage": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
            "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 } } }));
    let seen = batch.context(vec![reply], 7.0);
    assert_eq!(texts(&seen), ["audit_report: the finding"]);
    let AgentMessage::Assistant(call) = &seen[1] else { panic!("the call comes first: {seen:?}") };
    assert_eq!(call.stop_reason, StopReason::ToolUse);
    assert!(matches!(call.content.as_slice(), [Content::ToolCall(call)] if call.id == "audit_report"));
}

/// Stopping the reply stops its helpers and frees the call without waiting for them.
#[tokio::test]
async fn a_stop_ends_the_call_and_its_helpers() {
    let batch = Arc::new(SubagentChatBatch::new());
    let stop = CancelSignal::new();
    let (scopes, scope) = oneshot::channel::<CancellationToken>();
    let (running, signal) = (Arc::clone(&batch), stop.clone());
    let run = tokio::spawn(async move {
        running
            .run("audit", false, Some(signal), move |scope, _| {
                drop(scopes.send(scope));
                Box::pin(std::future::pending())
            })
            .await
    });
    let scope = soon("the launch", scope).await.unwrap();
    stop.cancel();
    soon("the helpers' signal", scope.cancelled()).await;
    assert!(soon("the call", run).await.unwrap().is_err());
}

/// The reply's end stops what still runs and waits for it, and nothing starts afterwards.
#[tokio::test]
async fn the_end_of_the_reply_waits_for_its_helpers_to_stop() {
    let batch = Arc::new(SubagentChatBatch::new());
    let settled = Arc::new(AtomicBool::new(false));
    let (running, ends) = (Arc::clone(&batch), Arc::clone(&settled));
    let run = tokio::spawn(async move {
        running
            .run("audit", false, None, move |scope, _| {
                Box::pin(async move {
                    scope.cancelled().await;
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    ends.store(true, Ordering::SeqCst);
                    Ok(String::new())
                })
            })
            .await
    });
    tokio::task::yield_now().await;
    batch.user_input();
    assert!(soon("the steer", run).await.unwrap().unwrap().contains("still working"));
    soon("the close", batch.close()).await;
    assert!(settled.load(Ordering::SeqCst), "the helpers settled before the close returned");
    let late = batch.run("late", false, None, |_, _| Box::pin(async { Ok("ran".to_owned()) })).await;
    assert!(late.is_err(), "{late:?}");
}

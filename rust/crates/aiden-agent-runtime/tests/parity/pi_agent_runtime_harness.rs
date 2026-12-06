//! port-of: main/services/pi-agent-runtime-harness.test.ts

use std::sync::{Arc, Mutex};

use aiden_agent_core::{
    AgentError, AgentHooks, AgentMessage, AgentTool, BeforeToolCallContext, BeforeToolCallResult, CancelSignal,
    CompactionSummaryMessage, CompletedTurn, TurnAction, convert_to_llm,
};
use aiden_agent_runtime::cut_off::{CUT_OFF_CONTINUATION_TEXT, CutOffReason, MAX_CUT_OFF_CONTINUATIONS};
use aiden_agent_runtime::session::SessionPort;
use aiden_agent_runtime::{FailureReason, OutcomeKind, QueueKind, QueueReceipt, QueueRejection, RunInput, RunOptions};
use aiden_agent_testkit::{
    FakeTool, FauxModel, FauxStep, Trace, TraceTool, error_reply, llm_text, memory_session, message_text, reply,
    text_reply, tool_reply,
};
use aiden_json::json;
use aiden_pi_ai::faux::faux_tool_call;
use aiden_pi_ai::{Message, StopReason};
use async_trait::async_trait;
use tokio::sync::Notify;

use crate::support::{Managed, Plain, Recorded, managed, plain, prompt};

fn steps(replies: Vec<aiden_pi_ai::AssistantMessage>) -> Vec<FauxStep> {
    replies.into_iter().map(FauxStep::Reply).collect()
}

fn append(text: &str) -> RunInput {
    RunInput::AppendAndRun { message: prompt(text), following: Vec::new() }
}

fn with(callbacks: &Arc<Recorded>) -> RunOptions {
    RunOptions { callbacks: callbacks.clone(), ..RunOptions::default() }
}

fn cut(text: &str) -> aiden_pi_ai::AssistantMessage {
    reply(text, StopReason::Length)
}

type Row = (&'static str, String, Option<StopReason>);

fn rows(messages: &[Message]) -> Vec<Row> {
    messages
        .iter()
        .map(|m| match m {
            Message::User(_) => ("user", llm_text(m), None),
            Message::Assistant(a) => ("assistant", llm_text(m), Some(a.stop_reason)),
            Message::ToolResult(_) => ("toolResult", llm_text(m), None),
            Message::System(_) => ("system", String::new(), None),
        })
        .collect()
}

fn recording(requests: &Arc<Mutex<Vec<Vec<Row>>>>, reply: aiden_pi_ai::AssistantMessage) -> FauxStep {
    let requests = requests.clone();
    FauxStep::Build(Box::new(move |messages| {
        requests.lock().unwrap().push(rows(messages));
        reply.clone()
    }))
}

fn tail<T: Clone>(items: &[T], n: usize) -> Vec<T> {
    items[items.len().saturating_sub(n)..].to_vec()
}

async fn journal_texts(session: &dyn SessionPort) -> Vec<String> {
    session.build_context().await.unwrap().messages.iter().map(message_text).collect()
}

async fn journal_users(session: &dyn SessionPort) -> Vec<String> {
    session
        .build_context()
        .await
        .unwrap()
        .messages
        .iter()
        .filter(|m| matches!(m, AgentMessage::User(_)))
        .map(message_text)
        .collect()
}

fn final_text(outcome: &aiden_agent_runtime::TerminalOutcome) -> String {
    outcome.final_message.as_ref().map(|m| aiden_agent_core::message::assistant_text(m, "")).unwrap_or_default()
}

/// A host `finishTurn` that always ends ("report-only helpers end each Pi turn").
struct EndEachTurn;

#[async_trait]
impl AgentHooks for EndEachTurn {
    async fn finish_turn(
        &self,
        _turn: &CompletedTurn,
        _signal: &CancelSignal,
    ) -> Result<Option<TurnAction>, AgentError> {
        Ok(Some(TurnAction::End))
    }
}

/// ts: Pi runtime harness preserves sequential execution for effectful tool batches
#[tokio::test(start_paused = true)]
async fn pi_runtime_harness_preserves_sequential_execution_for_effectful_tool_batches() {
    let trace: Trace = Arc::default();
    let gate = Arc::new(Notify::new());
    let first = Arc::new(TraceTool::new("first_effect", trace.clone()).gated(gate.clone()));
    let second = Arc::new(TraceTool::new("second_effect", trace.clone()));
    let model = FauxModel::replies(vec![
        tool_reply(&[("c1", "first_effect", json!({})), ("c2", "second_effect", json!({}))]),
        text_reply("done"),
    ]);
    let harness = plain(&model, Plain { tools: vec![first, second], ..Plain::default() });
    let run = tokio::spawn({
        let harness = harness.clone();
        async move { harness.prompt("run both").await }
    });
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert_eq!(*trace.lock().unwrap(), vec!["first_effect:start"]);
    gate.notify_one();
    run.await.unwrap().unwrap();
    assert_eq!(
        *trace.lock().unwrap(),
        vec!["first_effect:start", "first_effect:end", "second_effect:start", "second_effect:end"]
    );
}

/// Asks approvals one at a time, yielding inside each.
struct OneApprovalAtATime {
    approving: Mutex<u32>,
    trace: Trace,
}

#[async_trait]
impl AgentHooks for OneApprovalAtATime {
    async fn before_tool_call(
        &self,
        call: BeforeToolCallContext<'_>,
        _signal: &CancelSignal,
    ) -> Result<Option<BeforeToolCallResult>, AgentError> {
        {
            let mut approving = self.approving.lock().unwrap();
            *approving += 1;
            assert_eq!(*approving, 1, "one approval at a time");
        }
        self.trace.lock().unwrap().push(format!("{}:approved", call.tool_call.name));
        tokio::task::yield_now().await;
        *self.approving.lock().unwrap() -= 1;
        Ok(None)
    }
}

/// ts: reads in one batch run side by side after their approvals are asked one at a time
#[tokio::test(start_paused = true)]
async fn reads_in_one_batch_run_side_by_side_after_their_approvals_are_asked_one_at_a_time() {
    let trace: Trace = Arc::default();
    let read_gate = Arc::new(Notify::new());
    let grep_gate = Arc::new(Notify::new());
    let read = Arc::new(TraceTool::new("read_file", trace.clone()).gated(read_gate.clone()));
    let grep = Arc::new(TraceTool::new("grep", trace.clone()).gated(grep_gate.clone()));
    let model = FauxModel::replies(vec![
        tool_reply(&[("c1", "read_file", json!({})), ("c2", "grep", json!({}))]),
        text_reply("done"),
    ]);
    let host = Arc::new(OneApprovalAtATime { approving: Mutex::new(0), trace: trace.clone() });
    let harness = plain(&model, Plain { tools: vec![read, grep], host: Some(host), ..Plain::default() });
    let run = tokio::spawn({
        let harness = harness.clone();
        async move { harness.prompt("read both").await }
    });
    for tick in 0.. {
        assert!(tick < 1_000, "both reads start before either finishes");
        if trace.lock().unwrap().iter().filter(|t| t.ends_with(":start")).count() == 2 {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(*trace.lock().unwrap(), vec!["read_file:approved", "grep:approved", "read_file:start", "grep:start"]);
    grep_gate.notify_one();
    read_gate.notify_one();
    run.await.unwrap().unwrap();
    let names: Vec<_> = harness
        .state()
        .messages
        .iter()
        .filter_map(|m| if let AgentMessage::ToolResult(r) = m { Some(r.tool_name.clone()) } else { None })
        .collect();
    assert_eq!(names, vec!["read_file", "grep"]);
}

/// ts: a run with many read steps keeps going and still caps reads at four at once
#[tokio::test(start_paused = true)]
async fn a_run_with_many_read_steps_keeps_going_and_still_caps_reads_at_four_at_once() {
    let read = Arc::new(TraceTool::new("read_file", Trace::default()).yielding());
    let peak = read.peak();
    let mut replies: Vec<_> = (0..6).map(|i| tool_reply(&[(&format!("s{i}"), "read_file", json!({}))])).collect();
    let batch: Vec<(String, &str, aiden_json::Value)> =
        (0..6).map(|i| (format!("b{i}"), "read_file", json!({}))).collect();
    let batch: Vec<(&str, &str, aiden_json::Value)> =
        batch.iter().map(|(id, n, v)| (id.as_str(), *n, v.clone())).collect();
    replies.push(tool_reply(&batch));
    replies.push(text_reply("done"));
    let model = FauxModel::replies(replies);
    let harness = plain(&model, Plain { tools: vec![read], ..Plain::default() });
    let finished = tokio::time::timeout(std::time::Duration::from_secs(5), harness.prompt("read a lot")).await;
    if finished.is_err() {
        harness.abort();
    }
    assert!(finished.is_ok(), "finished");
    let messages = harness.state().messages;
    assert_eq!(message_text(messages.last().unwrap()), "done");
    assert_eq!(peak.lock().unwrap().1, 4);
}

/// ts: a read batched with a write runs one call at a time
#[tokio::test(start_paused = true)]
async fn a_read_batched_with_a_write_runs_one_call_at_a_time() {
    let trace: Trace = Arc::default();
    let read = Arc::new(TraceTool::new("read_file", trace.clone()).yielding());
    let write = Arc::new(TraceTool::new("write_file", trace.clone()).yielding());
    let model = FauxModel::replies(vec![
        tool_reply(&[("c1", "read_file", json!({})), ("c2", "write_file", json!({}))]),
        text_reply("done"),
    ]);
    let harness = plain(&model, Plain { tools: vec![read, write], ..Plain::default() });
    harness.prompt("read then write").await.unwrap();
    assert_eq!(*trace.lock().unwrap(), vec!["read_file:start", "read_file:end", "write_file:start", "write_file:end"]);
}

/// ts: cancelAndSettle waits through the harness operation boundary
#[tokio::test(start_paused = true)]
async fn cancel_and_settle_waits_through_the_harness_operation_boundary() {
    let tool = Arc::new(FakeTool::text("abortable_work", "stopped").until_cancelled());
    let started = tool.started();
    let model = FauxModel::replies(vec![tool_reply(&[("c1", "abortable_work", json!({}))])]);
    let harness = plain(&model, Plain { tools: vec![tool as Arc<dyn AgentTool>], ..Plain::default() });
    let running = tokio::spawn({
        let harness = harness.clone();
        async move { harness.prompt("start").await }
    });
    started.notified().await;
    harness.cancel_and_settle().await;
    assert!(harness.reset().is_ok());
    running.await.unwrap().ok();
}

/// ts: managed run journals its input exactly once before provider execution
#[tokio::test(start_paused = true)]
async fn managed_run_journals_its_input_exactly_once_before_provider_execution() {
    let m = managed(steps(vec![text_reply("done")]), Managed::default());
    let outcome =
        m.harness.run_managed(append("one durable request"), RunOptions::default()).await.expect("idle harness");
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    assert_eq!(m.model.call_count(), 1);
    let users = journal_users(m.session.as_ref()).await;
    assert_eq!(users.iter().filter(|t| t.contains("one durable request")).count(), 1);
}

/// ts: an abort issued before a managed run starts cancels that run without reaching the provider
#[tokio::test(start_paused = true)]
async fn an_abort_issued_before_a_managed_run_starts_cancels_that_run_without_reaching_the_provider() {
    let m = managed(steps(vec![text_reply("ran anyway")]), Managed::default());
    m.harness.abort();
    let outcome =
        m.harness.run_managed(append("stopped before start"), RunOptions::default()).await.expect("idle harness");
    assert_eq!(outcome.kind, OutcomeKind::AppCancelled);
    assert_eq!(m.model.call_count(), 0);
    assert!(!journal_texts(m.session.as_ref()).await.iter().any(|t| t.contains("stopped before start")));

    // The early abort is consumed by that run: after reset() the next run proceeds.
    m.harness.reset().unwrap();
    let next = m.harness.run_managed(append("second request"), RunOptions::default()).await.expect("idle harness");
    assert_eq!(next.kind, OutcomeKind::Completed);
    assert_eq!(m.model.call_count(), 1);
}

/// ts: managed runs retry transient provider failures with growing waits until one answers
#[tokio::test(start_paused = true)]
async fn managed_runs_retry_transient_provider_failures_with_growing_waits_until_one_answers() {
    let failure = || error_reply("", "502 Bad Gateway");
    let m = managed(
        steps(vec![failure(), failure(), failure(), text_reply("Recovered answer")]),
        // Report-only helpers end each Pi turn, including unsuccessful attempts.
        Managed { retry_delay_ms: 1.0, max_retries: 5, host: Some(Arc::new(EndEachTurn)), ..Managed::default() },
    );
    let callbacks = Arc::new(Recorded::default());
    let outcome = m.harness.run_managed(append("flaky"), with(&callbacks)).await.expect("idle harness");
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    assert_eq!(outcome.attempts, 4);
    let retries: Vec<_> =
        callbacks.retries.lock().unwrap().iter().map(|r| (r.attempt, r.max_attempts, r.delay_ms)).collect();
    assert_eq!(retries, vec![(2, 6, 1.0), (3, 6, 2.0), (4, 6, 4.0)]);
    assert_eq!(m.model.call_count(), 4);
}

/// ts: stopping during a retry wait ends the run without another provider request
#[tokio::test(start_paused = true)]
async fn stopping_during_a_retry_wait_ends_the_run_without_another_provider_request() {
    let m = managed(
        steps(vec![error_reply("", "fetch failed"), text_reply("must not run")]),
        Managed { retry_delay_ms: 60_000.0, max_retries: 5, ..Managed::default() },
    );
    let scheduled = Arc::new(Notify::new());
    let notify = scheduled.clone();
    let callbacks = Arc::new(Recorded { on_retry: Some(Box::new(move || notify.notify_one())), ..Recorded::default() });
    let running = tokio::spawn({
        let harness = m.harness.clone();
        let options = with(&callbacks);
        async move { harness.run_managed(append("stop me"), options).await.expect("idle harness") }
    });
    scheduled.notified().await;
    let started = tokio::time::Instant::now();
    m.harness.cancel_and_settle().await;
    let outcome = running.await.unwrap();
    assert_eq!(outcome.kind, OutcomeKind::AppCancelled);
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert_eq!(m.model.call_count(), 1);
}

/// ts: a reply cut off by the output limit continues from its text, at most twice
#[tokio::test(start_paused = true)]
async fn a_reply_cut_off_by_the_output_limit_continues_from_its_text_at_most_twice() {
    let requests: Arc<Mutex<Vec<Vec<Row>>>> = Arc::default();
    let m = managed(
        vec![
            recording(&requests, cut("The first half")),
            recording(&requests, cut(" and the second")),
            recording(&requests, text_reply(" and the end.")),
        ],
        Managed::default(),
    );
    let callbacks = Arc::new(Recorded::default());
    let options = RunOptions { max_cut_off_continuations: MAX_CUT_OFF_CONTINUATIONS, ..with(&callbacks) };
    let outcome = m.harness.run_managed(append("Write it all"), options).await.expect("idle harness");
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    assert_eq!(final_text(&outcome), " and the end.");
    assert_eq!(m.model.call_count(), 3);
    let continued: Vec<_> =
        callbacks.continues.lock().unwrap().iter().map(|c| (c.continuation, c.max_continuations, c.reason)).collect();
    assert_eq!(continued, vec![(1, 2, CutOffReason::OutputLimit), (2, 2, CutOffReason::OutputLimit)]);
    // The last request carries both kept halves, each followed by the ask to continue.
    let last_request = requests.lock().unwrap()[2].clone();
    assert_eq!(
        tail(&last_request, 4),
        vec![
            ("assistant", "The first half".to_owned(), Some(StopReason::Length)),
            ("user", CUT_OFF_CONTINUATION_TEXT.to_owned(), None),
            ("assistant", " and the second".to_owned(), Some(StopReason::Length)),
            ("user", CUT_OFF_CONTINUATION_TEXT.to_owned(), None),
        ]
    );
    // Later turns replay the same history from the journal.
    assert_eq!(
        tail(&journal_texts(m.session.as_ref()).await, 5),
        vec![
            "The first half",
            CUT_OFF_CONTINUATION_TEXT,
            " and the second",
            CUT_OFF_CONTINUATION_TEXT,
            " and the end."
        ]
    );
}

/// ts: a third cut-off ends the reply at the output limit, and replies without text never continue
#[tokio::test(start_paused = true)]
async fn a_third_cut_off_ends_the_reply_at_the_output_limit_and_replies_without_text_never_continue() {
    let options = || RunOptions { max_cut_off_continuations: MAX_CUT_OFF_CONTINUATIONS, ..RunOptions::default() };
    let limited =
        managed(steps(vec![cut("One"), cut(" two"), cut(" three"), text_reply("must not run")]), Managed::default());
    let outcome = limited.harness.run_managed(append("Long"), options()).await.expect("idle harness");
    assert_eq!(outcome.kind, OutcomeKind::ProviderFailed(FailureReason::OutputLimit));
    assert_eq!(limited.model.call_count(), 3);

    let mut thinking = reply("", StopReason::Length);
    thinking.content = vec![aiden_pi_ai::faux::faux_thinking("all budget spent thinking")];
    let silent = managed(steps(vec![thinking, text_reply("must not run")]), Managed::default());
    let silent_outcome = silent.harness.run_managed(append("Think"), options()).await.expect("idle harness");
    assert_eq!(silent_outcome.kind, OutcomeKind::ProviderFailed(FailureReason::OutputLimit));
    assert_eq!(silent.model.call_count(), 1);
}

/// ts: a stream that drops mid-answer keeps its text and continues; its cut-off tool call never runs
#[tokio::test(start_paused = true)]
async fn a_stream_that_drops_mid_answer_keeps_its_text_and_continues_its_cut_off_tool_call_never_runs() {
    let tool = Arc::new(FakeTool::text("cut_off_effect", "ran"));
    let calls = tool.calls();
    let mut dropped = error_reply("Here is half", "terminated");
    dropped.content.push(faux_tool_call("c1", "cut_off_effect", aiden_json::Object::new()));
    let requests: Arc<Mutex<Vec<Vec<Row>>>> = Arc::default();
    let m = managed(
        vec![
            FauxStep::Reply(error_reply("", "fetch failed")),
            FauxStep::Reply(dropped),
            recording(&requests, text_reply(" of the answer.")),
        ],
        Managed { tools: vec![tool], retry_delay_ms: 1.0, max_retries: 5, ..Managed::default() },
    );
    let callbacks = Arc::new(Recorded::default());
    let options = RunOptions { max_cut_off_continuations: MAX_CUT_OFF_CONTINUATIONS, ..with(&callbacks) };
    let outcome = m.harness.run_managed(append("Answer"), options).await.expect("idle harness");
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    assert_eq!(m.model.call_count(), 3);
    assert!(calls.lock().unwrap().is_empty());
    let retries: Vec<_> = callbacks.retries.lock().unwrap().iter().map(|r| (r.attempt, r.keeps_partial)).collect();
    assert_eq!(retries, vec![(2, false), (3, true)]);
    let continued: Vec<_> = callbacks.continues.lock().unwrap().iter().map(|c| c.reason).collect();
    assert_eq!(continued, vec![CutOffReason::Dropped]);
    assert_eq!(
        tail(&requests.lock().unwrap()[0], 3),
        vec![
            ("user", "Answer".to_owned(), None),
            ("assistant", "Here is half".to_owned(), Some(StopReason::Length)),
            ("user", CUT_OFF_CONTINUATION_TEXT.to_owned(), None),
        ]
    );
    let replayed: Vec<String> = m
        .session
        .build_context()
        .await
        .unwrap()
        .messages
        .iter()
        .filter(|m| m.as_assistant().is_none_or(|a| !matches!(a.stop_reason, StopReason::Error | StopReason::Aborted)))
        .map(message_text)
        .collect();
    assert_eq!(tail(&replayed, 3), vec!["Here is half", CUT_OFF_CONTINUATION_TEXT, " of the answer."]);
}

/// ts: without continuation a dropped stream still retries its reply from the start
#[tokio::test(start_paused = true)]
async fn without_continuation_a_dropped_stream_still_retries_its_reply_from_the_start() {
    let requests: Arc<Mutex<Vec<Vec<Row>>>> = Arc::default();
    let m = managed(
        vec![
            FauxStep::Reply(error_reply("Here is half", "terminated")),
            recording(&requests, text_reply("The whole answer.")),
        ],
        Managed { retry_delay_ms: 1.0, max_retries: 5, ..Managed::default() },
    );
    let callbacks = Arc::new(Recorded::default());
    let outcome = m.harness.run_managed(append("Answer"), with(&callbacks)).await.expect("idle harness");
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    let keeps: Vec<_> = callbacks.retries.lock().unwrap().iter().map(|r| r.keeps_partial).collect();
    assert_eq!(keeps, vec![false]);
    let last = requests.lock().unwrap()[0].last().cloned().unwrap();
    assert_eq!((last.0, last.1), ("user", "Answer".to_owned()));
}

/// ts: a host Stop callback keeps a finished reply going with its text, and later turns replay it
#[tokio::test(start_paused = true)]
async fn a_host_stop_callback_keeps_a_finished_reply_going_with_its_text_and_later_turns_replay_it() {
    let requests: Arc<Mutex<Vec<Vec<Row>>>> = Arc::default();
    let m = managed(
        vec![FauxStep::Reply(text_reply("Draft done.")), recording(&requests, text_reply("Tests pass too."))],
        Managed::default(),
    );
    let callbacks = Arc::new(Recorded {
        on_stop: Some(Box::new(|event| {
            Ok((event.continuations == 0).then(|| "Run the tests before you finish.".to_owned()))
        })),
        ..Recorded::default()
    });
    let options = RunOptions { max_stop_continuations: 8, ..with(&callbacks) };
    let outcome = m.harness.run_managed(append("Fix it"), options).await.expect("idle harness");
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    assert_eq!(final_text(&outcome), "Tests pass too.");
    assert_eq!(m.model.call_count(), 2);
    assert_eq!(
        *callbacks.stops.lock().unwrap(),
        vec![(0, 8, "Draft done.".to_owned()), (1, 8, "Tests pass too.".to_owned())]
    );
    let request: Vec<_> = tail(&requests.lock().unwrap()[0], 3).into_iter().map(|r| (r.0, r.1)).collect();
    assert_eq!(
        request,
        vec![
            ("user", "Fix it".to_owned()),
            ("assistant", "Draft done.".to_owned()),
            ("user", "Run the tests before you finish.".to_owned()),
        ]
    );
    assert_eq!(
        tail(&journal_texts(m.session.as_ref()).await, 3),
        vec!["Draft done.", "Run the tests before you finish.", "Tests pass too."]
    );
}

/// ts: Stop continuations stop at their cap, and a blank or failing callback completes the reply
#[tokio::test(start_paused = true)]
async fn stop_continuations_stop_at_their_cap_and_a_blank_or_failing_callback_completes_the_reply() {
    let capped = managed(
        steps(vec![text_reply("one"), text_reply("two"), text_reply("three"), text_reply("must not run")]),
        Managed::default(),
    );
    let callbacks =
        Arc::new(Recorded { on_stop: Some(Box::new(|_| Ok(Some("Keep going.".to_owned())))), ..Recorded::default() });
    let outcome = capped
        .harness
        .run_managed(append("Go"), RunOptions { max_stop_continuations: 2, ..with(&callbacks) })
        .await
        .expect("idle harness");
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    assert_eq!(final_text(&outcome), "three");
    assert_eq!(capped.model.call_count(), 3);
    let asked: Vec<_> = callbacks.stops.lock().unwrap().iter().map(|s| s.0).collect();
    assert_eq!(asked, vec![0, 1]);

    let hooks: Vec<crate::support::StopHook> =
        vec![Box::new(|_| Ok(Some("   ".to_owned()))), Box::new(|_| Err(AgentError::new("hook host broke")))];
    for hook in hooks {
        let quiet = managed(steps(vec![text_reply("Done."), text_reply("must not run")]), Managed::default());
        let callbacks = Arc::new(Recorded { on_stop: Some(hook), ..Recorded::default() });
        let outcome = quiet
            .harness
            .run_managed(append("Go"), RunOptions { max_stop_continuations: 8, ..with(&callbacks) })
            .await
            .expect("idle harness");
        assert_eq!(outcome.kind, OutcomeKind::Completed);
        assert_eq!(final_text(&outcome), "Done.");
        assert_eq!(quiet.model.call_count(), 1);
    }
}

/// ts: Stop is never asked after a failed or cut-off reply, and the person's Stop wins over a continuation
#[tokio::test(start_paused = true)]
async fn stop_is_never_asked_after_a_failed_or_cut_off_reply_and_the_person_s_stop_wins_over_a_continuation() {
    let keep_going = || {
        Arc::new(Recorded { on_stop: Some(Box::new(|_| Ok(Some("Keep going.".to_owned())))), ..Recorded::default() })
    };
    let failed = managed(
        steps(vec![error_reply("", "invalid request"), text_reply("must not run")]),
        Managed { max_retries: 0, ..Managed::default() },
    );
    let failed_callbacks = keep_going();
    let failed_outcome = failed
        .harness
        .run_managed(append("Go"), RunOptions { max_stop_continuations: 8, ..with(&failed_callbacks) })
        .await
        .expect("idle harness");
    assert!(matches!(failed_outcome.kind, OutcomeKind::ProviderFailed(_)));
    let limited = managed(steps(vec![cut("Half"), text_reply("must not run")]), Managed::default());
    let limited_callbacks = keep_going();
    let limited_outcome = limited
        .harness
        .run_managed(append("Go"), RunOptions { max_stop_continuations: 8, ..with(&limited_callbacks) })
        .await
        .expect("idle harness");
    assert!(matches!(limited_outcome.kind, OutcomeKind::ProviderFailed(_)));
    assert!(failed_callbacks.stops.lock().unwrap().is_empty());
    assert!(limited_callbacks.stops.lock().unwrap().is_empty());

    let stopped = managed(steps(vec![text_reply("Done."), text_reply("must not run")]), Managed::default());
    let harness = stopped.harness.clone();
    let callbacks = Arc::new(Recorded {
        on_stop: Some(Box::new(move |_| {
            // The person presses Stop while the hook decides.
            harness.abort();
            Ok(Some("Keep going.".to_owned()))
        })),
        ..Recorded::default()
    });
    let outcome = stopped
        .harness
        .run_managed(append("Go"), RunOptions { max_stop_continuations: 8, ..with(&callbacks) })
        .await
        .expect("idle harness");
    assert!(!matches!(outcome.kind, OutcomeKind::ProviderFailed(_)));
    assert_eq!(stopped.model.call_count(), 1);
}

/// ts: managed follow-up input is drained after completion and journaled once
#[tokio::test(start_paused = true)]
async fn managed_follow_up_input_is_drained_after_completion_and_journaled_once() {
    let gate = Arc::new(Notify::new());
    let tool = Arc::new(FakeTool::text("wait_for_follow_up", "ready").gated(gate.clone()));
    let started = tool.started();
    let m = managed(
        steps(vec![
            tool_reply(&[("c1", "wait_for_follow_up", json!({}))]),
            text_reply("first answer"),
            text_reply("follow-up answer"),
        ]),
        Managed { tools: vec![tool], ..Managed::default() },
    );
    let running = tokio::spawn({
        let harness = m.harness.clone();
        async move { harness.run_managed(append("start"), RunOptions::default()).await.expect("idle harness") }
    });
    started.notified().await;
    assert_eq!(m.harness.queue_follow_up(prompt("after that")), QueueReceipt::Accepted(QueueKind::FollowUp));
    gate.notify_one();
    assert_eq!(running.await.unwrap().kind, OutcomeKind::Completed);
    assert_eq!(journal_users(m.session.as_ref()).await, vec!["start", "after that"]);
    assert!(matches!(m.harness.queue_follow_up(prompt("too late")), QueueReceipt::Rejected(_)));
}

/// ts: managed queue admission is bounded before a product UI can expose it
#[tokio::test(start_paused = true)]
async fn managed_queue_admission_is_bounded_before_a_product_ui_can_expose_it() {
    let gate = Arc::new(Notify::new());
    let tool = Arc::new(FakeTool::text("wait_for_queue_capacity", "ready").gated(gate.clone()));
    let started = tool.started();
    let m = managed(
        steps(vec![tool_reply(&[("c1", "wait_for_queue_capacity", json!({}))])]),
        Managed { tools: vec![tool], ..Managed::default() },
    );
    let running = tokio::spawn({
        let harness = m.harness.clone();
        async move { harness.run_managed(append("start"), RunOptions::default()).await.expect("idle harness") }
    });
    started.notified().await;
    for index in 0..32 {
        assert_eq!(
            m.harness.queue_follow_up(prompt(&format!("queued {index}"))),
            QueueReceipt::Accepted(QueueKind::FollowUp)
        );
    }
    assert_eq!(m.harness.queue_follow_up(prompt("overflow")), QueueReceipt::Rejected(QueueRejection::Capacity));
    m.harness.abort();
    gate.notify_one();
    assert_eq!(running.await.unwrap().kind, OutcomeKind::AppCancelled);
}

/// Retry callbacks that report the retry and then never return.
struct HangingRetry(Arc<Notify>);

#[async_trait]
impl aiden_agent_runtime::RunCallbacks for HangingRetry {
    async fn on_retry(&self, _event: aiden_agent_runtime::RetryEvent) -> Result<(), AgentError> {
        self.0.notify_one();
        std::future::pending::<()>().await;
        Ok(())
    }
}

/// ts: managed cancellation owns retry hooks and prevents post-stop provider work
#[tokio::test(start_paused = true)]
async fn managed_cancellation_owns_retry_hooks_and_prevents_post_stop_provider_work() {
    let m = managed(
        steps(vec![error_reply("", "503 service unavailable"), text_reply("must not run")]),
        Managed { retry_delay_ms: 500.0, ..Managed::default() },
    );
    let at_retry = Arc::new(Notify::new());
    let options = RunOptions { callbacks: Arc::new(HangingRetry(at_retry.clone())), ..RunOptions::default() };
    let running = tokio::spawn({
        let harness = m.harness.clone();
        async move { harness.run_managed(append("retry once"), options).await }
    });
    at_retry.notified().await;
    assert!(m.harness.reset().unwrap_err().0.contains("busy"));
    assert!(
        m.harness
            .run_managed(RunInput::ContinueDurableTail, RunOptions::default())
            .await
            .unwrap_err()
            .0
            .contains("busy")
    );
    assert!(m.harness.take_undelivered_queued_messages().unwrap_err().0.contains("busy"));

    let settled = m.harness.cancel_and_settle().await;
    let outcome = running.await.unwrap().expect("first run was admitted");
    assert_eq!(outcome.kind, OutcomeKind::AppCancelled);
    assert_eq!(settled.map(|o| o.kind), Some(OutcomeKind::AppCancelled));
    assert_eq!(m.model.call_count(), 1);
}

/// A journal whose context never finishes loading (the session is still opening).
struct OpeningSession(Arc<aiden_agent_runtime::MemorySession>);

#[async_trait]
impl SessionPort for OpeningSession {
    fn session_id(&self) -> String {
        self.0.session_id()
    }
    async fn append_message(&self, message: &AgentMessage) -> Result<String, aiden_agent_runtime::SessionError> {
        self.0.append_message(message).await
    }
    async fn append_compaction(
        &self,
        compaction: aiden_agent_runtime::CompactionAppend,
    ) -> Result<String, aiden_agent_runtime::SessionError> {
        self.0.append_compaction(compaction).await
    }
    async fn append_branch_summary(
        &self,
        from_id: &str,
        summary: &str,
    ) -> Result<String, aiden_agent_runtime::SessionError> {
        self.0.append_branch_summary(from_id, summary).await
    }
    async fn append_custom_entry(
        &self,
        custom_type: &str,
        data: aiden_json::Value,
    ) -> Result<String, aiden_agent_runtime::SessionError> {
        self.0.append_custom_entry(custom_type, data).await
    }
    async fn build_context(&self) -> Result<aiden_agent_runtime::SessionContext, aiden_agent_runtime::SessionError> {
        std::future::pending().await
    }
    async fn branch(&self) -> Result<Vec<aiden_agent_runtime::SessionEntry>, aiden_agent_runtime::SessionError> {
        self.0.branch().await
    }
    async fn entries(&self) -> Result<Vec<aiden_agent_runtime::SessionEntry>, aiden_agent_runtime::SessionError> {
        self.0.entries().await
    }
    async fn leaf_id(&self) -> Result<Option<String>, aiden_agent_runtime::SessionError> {
        self.0.leaf_id().await
    }
    async fn move_to(&self, id: Option<&str>) -> Result<(), aiden_agent_runtime::SessionError> {
        self.0.move_to(id).await
    }
}

/// Counts input journal writes.
#[derive(Default)]
struct CountingAppend(Mutex<u32>);

#[async_trait]
impl aiden_agent_runtime::AppendMessages for CountingAppend {
    async fn append(&self, session: &dyn SessionPort, messages: &[AgentMessage]) -> Result<(), AgentError> {
        *self.0.lock().unwrap() += 1;
        aiden_agent_runtime::AppendEach.append(session, messages).await
    }
}

/// ts: managed cancellation settles while session opening is still pending
#[tokio::test(start_paused = true)]
async fn managed_cancellation_settles_while_session_opening_is_still_pending() {
    let appends = Arc::new(CountingAppend::default());
    let m = managed(
        steps(vec![text_reply("must not run")]),
        Managed {
            append: Some(appends.clone()),
            session: Some(|session| Arc::new(OpeningSession(session)) as Arc<dyn SessionPort>),
            ..Managed::default()
        },
    );
    let running = tokio::spawn({
        let harness = m.harness.clone();
        async move { harness.run_managed(append("do not start"), RunOptions::default()).await }
    });
    tokio::task::yield_now().await;

    let settled = m.harness.cancel_and_settle().await;
    let outcome = running.await.unwrap().expect("admitted");
    assert_eq!(settled.map(|o| o.kind), Some(OutcomeKind::AppCancelled));
    assert_eq!(outcome.kind, OutcomeKind::AppCancelled);
    assert_eq!(outcome.attempts, 0);
    assert_eq!(m.model.call_count(), 0);
    assert_eq!(*appends.0.lock().unwrap(), 0);
}

/// An input journal write that starts and never finishes.
struct BlockedAppend(Arc<Notify>);

#[async_trait]
impl aiden_agent_runtime::AppendMessages for BlockedAppend {
    async fn append(&self, _session: &dyn SessionPort, _messages: &[AgentMessage]) -> Result<(), AgentError> {
        self.0.notify_one();
        std::future::pending().await
    }
}

/// ts: managed cancellation settles while input journaling is still pending
#[tokio::test(start_paused = true)]
async fn managed_cancellation_settles_while_input_journaling_is_still_pending() {
    let at_append = Arc::new(Notify::new());
    let m = managed(
        steps(vec![text_reply("must not run")]),
        Managed { append: Some(Arc::new(BlockedAppend(at_append.clone()))), ..Managed::default() },
    );
    let running = tokio::spawn({
        let harness = m.harness.clone();
        async move { harness.run_managed(append("cancel the blocked append"), RunOptions::default()).await }
    });
    at_append.notified().await;

    let settled = m.harness.cancel_and_settle().await;
    let outcome = running.await.unwrap().expect("admitted");
    assert_eq!(settled.map(|o| o.kind), Some(OutcomeKind::AppCancelled));
    assert_eq!(outcome.kind, OutcomeKind::AppCancelled);
    assert_eq!(m.model.call_count(), 0);
}

/// rust-only: a Stop with no active run reports no outcome, even after an earlier run settled
/// (TS clears `managedOperationSettlement` after each run).
#[tokio::test(start_paused = true)]
async fn cancel_and_settle_after_a_finished_run_reports_no_outcome() {
    let m = managed(steps(vec![text_reply("done")]), Managed::default());
    let outcome = m.harness.run_managed(append("finish"), RunOptions::default()).await.expect("idle harness");
    assert_eq!(outcome.kind, OutcomeKind::Completed);
    assert_eq!(m.harness.cancel_and_settle().await, None);
}

/// rust-only: durable runtimes refuse the unmanaged prompt path (`runLegacy`).
#[tokio::test(start_paused = true)]
async fn durable_runtimes_refuse_the_unmanaged_prompt_path() {
    let m = managed(steps(vec![text_reply("must not run")]), Managed::default());
    let error = m.harness.prompt("go").await.unwrap_err();
    assert_eq!(error.0, aiden_agent_runtime::harness::DURABLE_NEEDS_RUN_MANAGED);
    assert_eq!(m.model.call_count(), 0);
}

/// rust-only: an unmanaged prompt holds the run slot like a managed one.
#[tokio::test(start_paused = true)]
async fn a_running_prompt_makes_reset_and_queue_drain_report_busy() {
    let gate = Arc::new(Notify::new());
    let tool = Arc::new(FakeTool::text("hold", "ok").gated(gate.clone()));
    let started = tool.started();
    let model = FauxModel::replies(vec![tool_reply(&[("c1", "hold", json!({}))]), text_reply("done")]);
    let harness = plain(&model, Plain { tools: vec![tool as Arc<dyn AgentTool>], ..Plain::default() });
    let running = tokio::spawn({
        let harness = harness.clone();
        async move { harness.prompt("start").await }
    });
    started.notified().await;
    assert!(harness.reset().unwrap_err().0.contains("busy"));
    assert!(harness.take_undelivered_queued_messages().unwrap_err().0.contains("busy"));
    assert!(harness.prompt("again").await.unwrap_err().0.contains("busy"));
    gate.notify_one();
    running.await.unwrap().unwrap();
    assert!(harness.reset().is_ok());
}

/// ts: Pi 1.0 records requested thinking level through the legacy journal boundary
#[tokio::test(start_paused = true)]
async fn pi_one_records_requested_thinking_level_through_the_legacy_journal_boundary() {
    let checkpoint = AgentMessage::CompactionSummary(CompactionSummaryMessage {
        summary: "Keep migration decision".to_owned(),
        tokens_before: 10_000.0,
        timestamp: 1.0,
    });
    let model = FauxModel::replies(vec![text_reply("Continued on the current agent")]);
    let harness = plain(
        &model,
        Plain { messages: vec![checkpoint.clone()], thinking_level: Some("high".to_owned()), ..Plain::default() },
    );
    harness.prompt("Continue").await.unwrap();
    let state = harness.state();
    let response = state
        .messages
        .iter()
        .find_map(|message| match message {
            AgentMessage::Assistant(message) => Some(message),
            _ => None,
        })
        .expect("assistant response");
    // 0.87.1 did not record the requested level. This exercises the actual host runtime instead
    // of merely checking which package version was installed.
    assert_eq!(response.thinking_level.as_deref(), Some("high"));

    let session = memory_session("pi-one-replay");
    session.append_message(&checkpoint).await.unwrap();
    let response = AgentMessage::Assistant(response.clone());
    session.append_message(&response).await.unwrap();
    let reopened = session.build_context().await.unwrap();
    assert_eq!(reopened.messages, vec![checkpoint, response]);
    let projected = convert_to_llm(&reopened.messages);
    assert!(matches!(projected[0], Message::User(_)), "the checkpoint projects as a user message");
    assert!(llm_text(&projected[0]).contains("Keep migration decision"));
    match &projected[1] {
        Message::Assistant(assistant) => assert_eq!(assistant.thinking_level.as_deref(), Some("high")),
        other => panic!("expected an assistant message, got {other:?}"),
    }
}

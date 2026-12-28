//! Rust-only tests of the pi-agent-core loop port (pi-agent-core ships no tests in Aiden's
//! tree; these pin the behaviour the harness ports rely on).

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::sync::{Arc, Mutex};

use aiden_agent_core::{
    AfterToolCallContext, AfterToolCallResult, Agent, AgentContext, AgentError, AgentEvent, AgentHooks, AgentMessage,
    AgentOptions, AgentTool, AgentToolResult, BeforeToolCallContext, BeforeToolCallResult, CancelSignal, CompletedTurn,
    NoHooks, QueueMode, RunToolCallOptions, ToolExecution, TurnAction, fold_event, run_tool_call,
    truncated_tool_call_text,
};
use aiden_agent_testkit::{FakeTool, FauxModel, FauxStep, Recorder, clock, reply, text_reply, tool_reply, user};
use aiden_json::json;
use aiden_pi_ai::event::MAX_CONTENT_BLOCKS;
use aiden_pi_ai::faux::faux_tool_call;
use aiden_pi_ai::{Content, Message, StopReason};
use async_trait::async_trait;

fn agent(
    model: &FauxModel,
    tools: Vec<Arc<dyn AgentTool>>,
    hooks: Arc<dyn AgentHooks>,
    execution: ToolExecution,
) -> Agent {
    Agent::new(AgentOptions {
        model: model.model(),
        thinking_level: "off".to_owned(),
        tools,
        messages: Vec::new(),
        hooks,
        stream: Arc::new(model.clone()),
        clock: clock(),
        tool_execution: execution,
        steering_mode: QueueMode::OneAtATime,
        follow_up_mode: QueueMode::OneAtATime,
        session_id: None,
    })
}

fn tool_results(agent: &Agent) -> Vec<(String, bool, String)> {
    agent
        .state()
        .messages
        .iter()
        .filter_map(|m| match m {
            AgentMessage::ToolResult(r) => Some((
                r.tool_call_id.clone(),
                r.is_error,
                r.content
                    .iter()
                    .filter_map(|c| if let Content::Text(t) = c { Some(t.text.clone()) } else { None })
                    .collect(),
            )),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_text_reply_emits_the_pi_event_sequence() {
    let model = FauxModel::replies(vec![text_reply("hi")]);
    let agent = agent(&model, Vec::new(), Arc::new(NoHooks), ToolExecution::Parallel);
    let recorder = Recorder::default();
    agent.subscribe(Arc::new(recorder.clone()));
    agent.prompt(vec![user("hello")]).await.unwrap();
    let kinds: Vec<_> = recorder.kinds().into_iter().filter(|k| *k != "message_update").collect();
    assert_eq!(
        kinds,
        [
            "agent_start",
            "turn_start",
            "message_start",
            "message_end",
            "message_start",
            "message_end",
            "turn_end",
            "agent_end"
        ]
    );
    let last = agent.state().messages.last().cloned().unwrap();
    let AgentMessage::Assistant(a) = last else { panic!("assistant") };
    assert_eq!(a.thinking_level.as_deref(), Some("off"));
    assert_eq!(model.call_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn tool_calls_execute_and_the_loop_asks_again() {
    let model = FauxModel::replies(vec![tool_reply(&[("c1", "echo", json!({}))]), text_reply("done")]);
    let tool = Arc::new(FakeTool::text("echo", "ok"));
    let agent = agent(&model, vec![tool.clone()], Arc::new(NoHooks), ToolExecution::Parallel);
    agent.prompt(vec![user("go")]).await.unwrap();
    assert_eq!(model.call_count(), 2);
    assert_eq!(tool_results(&agent), [("c1".to_owned(), false, "ok".to_owned())]);
    // The first request declared the tool on a system message.
    let first = &model.requests()[0];
    assert!(matches!(&first[0], Message::System(s) if s.tools_added.as_ref().is_some_and(|t| t[0].name == "echo")));
}

#[tokio::test(start_paused = true)]
async fn parallel_batches_keep_the_assistants_order() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let slow = Arc::new(FakeTool::text("slow", "slow done").gated(gate.clone()));
    let fast = Arc::new(FakeTool::text("fast", "fast done"));
    let model =
        FauxModel::replies(vec![tool_reply(&[("a", "slow", json!({})), ("b", "fast", json!({}))]), text_reply("end")]);
    let agent = agent(&model, vec![slow.clone(), fast.clone()], Arc::new(NoHooks), ToolExecution::Parallel);
    let recorder = Recorder::default();
    agent.subscribe(Arc::new(recorder.clone()));
    let run = tokio::spawn({
        let agent = agent.clone();
        async move { agent.prompt(vec![user("go")]).await }
    });
    // The fast call finishes while the slow one waits.
    tokio::task::yield_now().await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    gate.notify_one();
    run.await.unwrap().unwrap();
    let ends: Vec<String> = recorder
        .events()
        .iter()
        .filter_map(|e| {
            if let AgentEvent::ToolExecutionEnd { tool_call_id, .. } = e { Some(tool_call_id.clone()) } else { None }
        })
        .collect();
    assert_eq!(ends, ["b", "a"], "execution ends in completion order");
    let ids: Vec<String> = tool_results(&agent).into_iter().map(|r| r.0).collect();
    assert_eq!(ids, ["a", "b"], "results keep the assistant's order");
}

#[tokio::test(start_paused = true)]
async fn a_sequential_tool_makes_the_whole_batch_sequential() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let slow = Arc::new(FakeTool::text("slow", "slow done").gated(gate.clone()).sequential());
    let fast = Arc::new(FakeTool::text("fast", "fast done"));
    let model =
        FauxModel::replies(vec![tool_reply(&[("a", "slow", json!({})), ("b", "fast", json!({}))]), text_reply("end")]);
    let agent = agent(&model, vec![slow.clone(), fast.clone()], Arc::new(NoHooks), ToolExecution::Parallel);
    let recorder = Recorder::default();
    agent.subscribe(Arc::new(recorder.clone()));
    let run = tokio::spawn({
        let agent = agent.clone();
        async move { agent.prompt(vec![user("go")]).await }
    });
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert!(fast.calls().lock().unwrap().is_empty(), "the second call waits for the first");
    gate.notify_one();
    run.await.unwrap().unwrap();
    let ends: Vec<String> = recorder
        .events()
        .iter()
        .filter_map(|e| {
            if let AgentEvent::ToolExecutionEnd { tool_call_id, .. } = e { Some(tool_call_id.clone()) } else { None }
        })
        .collect();
    assert_eq!(ends, ["a", "b"]);
}

#[tokio::test(start_paused = true)]
async fn a_truncated_batch_never_executes_and_reports_each_call() {
    let mut cut = tool_reply(&[("a", "echo", json!({ "path": "x" }))]);
    cut.stop_reason = StopReason::Length;
    let model = FauxModel::replies(vec![cut, text_reply("again")]);
    let tool = Arc::new(FakeTool::text("echo", "ok"));
    let agent = agent(&model, vec![tool.clone()], Arc::new(NoHooks), ToolExecution::Parallel);
    agent.prompt(vec![user("go")]).await.unwrap();
    assert!(tool.calls().lock().unwrap().is_empty());
    assert_eq!(tool_results(&agent), [("a".to_owned(), true, truncated_tool_call_text("echo"))]);
    assert_eq!(model.call_count(), 2, "the model may re-issue the call");
}

#[tokio::test(start_paused = true)]
async fn unknown_tools_and_invalid_arguments_fail_without_executing() {
    let tool = Arc::new(FakeTool::text("count", "ok").with_parameters(json!({
        "type": "object",
        "properties": { "n": { "type": "number" } },
        "required": ["n"]
    })));
    let model = FauxModel::replies(vec![
        tool_reply(&[("a", "missing", json!({})), ("b", "count", json!({})), ("c", "count", json!({ "n": "42" }))]),
        text_reply("end"),
    ]);
    let agent = agent(&model, vec![tool.clone()], Arc::new(NoHooks), ToolExecution::Parallel);
    agent.prompt(vec![user("go")]).await.unwrap();
    let results = tool_results(&agent);
    assert_eq!(results[0], ("a".to_owned(), true, "Tool missing not found".to_owned()));
    assert!(results[1].1);
    assert!(
        results[1].2.starts_with("Validation failed for tool \"count\":\n  - root: must have required property 'n'")
    );
    assert_eq!(results[2], ("c".to_owned(), false, "ok".to_owned()));
    assert_eq!(tool.calls().lock().unwrap()[0].get("n"), Some(&aiden_json::Value::Number(42.0)), "\"42\" is coerced");
}

struct Blocking;

#[async_trait]
impl AgentHooks for Blocking {
    async fn before_tool_call(
        &self,
        call: BeforeToolCallContext<'_>,
        _s: &CancelSignal,
    ) -> Result<Option<BeforeToolCallResult>, AgentError> {
        Ok((call.tool_call.name == "echo").then_some(BeforeToolCallResult {
            block: true,
            reason: None,
            terminate: true,
            args: None,
        }))
    }
    async fn after_tool_call(
        &self,
        _call: AfterToolCallContext<'_>,
        _s: &CancelSignal,
    ) -> Result<Option<AfterToolCallResult>, AgentError> {
        Ok(Some(AfterToolCallResult {
            content: Some(vec![Content::text("patched")]),
            is_error: Some(true),
            ..AfterToolCallResult::default()
        }))
    }
}

#[tokio::test(start_paused = true)]
async fn hooks_block_calls_and_patch_results_and_a_fully_terminating_batch_ends_the_run() {
    let model = FauxModel::replies(vec![tool_reply(&[("a", "echo", json!({}))]), text_reply("never")]);
    let echo = Arc::new(FakeTool::text("echo", "ok"));
    let agent1 = agent(&model, vec![echo.clone()], Arc::new(Blocking), ToolExecution::Parallel);
    agent1.prompt(vec![user("go")]).await.unwrap();
    assert_eq!(tool_results(&agent1), [("a".to_owned(), true, "Tool execution was blocked".to_owned())]);
    assert_eq!(model.call_count(), 1, "every result terminated, so no second request");

    let model = FauxModel::replies(vec![tool_reply(&[("b", "other", json!({}))]), text_reply("end")]);
    let other = Arc::new(FakeTool::text("other", "ok"));
    let agent2 = agent(&model, vec![other], Arc::new(Blocking), ToolExecution::Parallel);
    agent2.prompt(vec![user("go")]).await.unwrap();
    assert_eq!(tool_results(&agent2), [("b".to_owned(), true, "patched".to_owned())]);
}

#[derive(Default)]
struct Ender(Mutex<u32>);

#[async_trait]
impl AgentHooks for Ender {
    async fn finish_turn(&self, _turn: &CompletedTurn, _s: &CancelSignal) -> Result<Option<TurnAction>, AgentError> {
        *self.0.lock().unwrap() += 1;
        Ok(Some(TurnAction::End))
    }
}

#[tokio::test(start_paused = true)]
async fn finish_turn_end_stops_before_another_request() {
    let model = FauxModel::replies(vec![tool_reply(&[("a", "echo", json!({}))]), text_reply("never")]);
    let hooks = Arc::new(Ender::default());
    let agent = agent(&model, vec![Arc::new(FakeTool::text("echo", "ok"))], hooks.clone(), ToolExecution::Parallel);
    agent.prompt(vec![user("go")]).await.unwrap();
    assert_eq!(model.call_count(), 1);
    assert_eq!(*hooks.0.lock().unwrap(), 1);
    assert_eq!(tool_results(&agent).len(), 1, "the tool result is kept");
}

#[tokio::test(start_paused = true)]
async fn steering_enters_after_the_turn_and_follow_ups_run_after_the_stop() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let model = FauxModel::new(vec![
        FauxStep::Gated(gate.clone(), text_reply("first")),
        FauxStep::Reply(text_reply("after steer")),
        FauxStep::Reply(text_reply("after follow-up")),
    ]);
    let agent = agent(&model, Vec::new(), Arc::new(NoHooks), ToolExecution::Parallel);
    let run = tokio::spawn({
        let agent = agent.clone();
        async move { agent.prompt(vec![user("start")]).await }
    });
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    agent.follow_up(user("later"));
    agent.steer(user("now"));
    gate.notify_one();
    run.await.unwrap().unwrap();
    assert_eq!(model.call_count(), 3);
    let users: Vec<String> = agent
        .state()
        .messages
        .iter()
        .filter_map(|m| if let AgentMessage::User(u) = m { Some(u.content.text("")) } else { None })
        .collect();
    assert_eq!(users, ["start", "now", "later"]);
}

#[tokio::test(start_paused = true)]
async fn continue_from_an_assistant_needs_queued_input() {
    let model = FauxModel::replies(vec![text_reply("one"), text_reply("two")]);
    let agent = agent(&model, Vec::new(), Arc::new(NoHooks), ToolExecution::Parallel);
    assert_eq!(agent.continue_run().await, Err(AgentError::new("No messages to continue from")));
    agent.prompt(vec![user("go")]).await.unwrap();
    assert_eq!(agent.continue_run().await, Err(AgentError::new("Cannot continue from message role: assistant")));
    agent.follow_up(user("more"));
    agent.continue_run().await.unwrap();
    assert_eq!(model.call_count(), 2);
}

#[tokio::test(start_paused = true)]
async fn abort_mid_stream_records_an_aborted_reply() {
    let model = FauxModel::new(vec![FauxStep::Hang("partial".to_owned())]);
    let agent = agent(&model, Vec::new(), Arc::new(NoHooks), ToolExecution::Parallel);
    let run = tokio::spawn({
        let agent = agent.clone();
        async move { agent.prompt(vec![user("go")]).await }
    });
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    agent.abort();
    run.await.unwrap().unwrap();
    let AgentMessage::Assistant(last) = agent.state().messages.last().cloned().unwrap() else { panic!() };
    assert_eq!(last.stop_reason, StopReason::Aborted);
    assert!(!agent.is_running());
}

struct Throwing;

#[async_trait]
impl AgentHooks for Throwing {
    async fn finish_turn(&self, _turn: &CompletedTurn, _s: &CancelSignal) -> Result<Option<TurnAction>, AgentError> {
        Err(AgentError::new("hook failed"))
    }
}

#[tokio::test(start_paused = true)]
async fn a_throwing_hook_ends_the_run_with_a_synthetic_error_reply() {
    let model = FauxModel::replies(vec![text_reply("one")]);
    let agent = agent(&model, Vec::new(), Arc::new(Throwing), ToolExecution::Parallel);
    let recorder = Recorder::default();
    agent.subscribe(Arc::new(recorder.clone()));
    agent.prompt(vec![user("go")]).await.unwrap();
    let AgentMessage::Assistant(last) = agent.state().messages.last().cloned().unwrap() else { panic!() };
    assert_eq!(last.stop_reason, StopReason::Error);
    assert_eq!(last.error_message.as_deref(), Some("hook failed"));
    assert_eq!(agent.state().error_message.as_deref(), Some("hook failed"));
    assert_eq!(recorder.kinds().last(), Some(&"agent_end"));
}

#[tokio::test(start_paused = true)]
async fn nested_run_tool_call_passes_the_same_hooks_and_emits_nothing() {
    let echo: Arc<dyn AgentTool> = Arc::new(FakeTool::text("echo", "ok"));
    let context = AgentContext { messages: Vec::new(), tools: vec![echo] };
    let assistant = reply("", StopReason::ToolUse);
    let call = match faux_tool_call("n1", "echo", aiden_json::Object::new()) {
        Content::ToolCall(c) => c,
        _ => unreachable!(),
    };
    let signal = CancelSignal::new();
    let clock = clock();
    let blocked = run_tool_call(
        &call,
        RunToolCallOptions {
            assistant_message: &assistant,
            context: &context,
            tools: None,
            hooks: &Blocking,
            signal: &signal,
            clock: clock.as_ref(),
        },
    )
    .await;
    assert!(blocked.is_error);
    assert_eq!(blocked.result.first_text(), Some("Tool execution was blocked"));
    let ran = run_tool_call(
        &call,
        RunToolCallOptions {
            assistant_message: &assistant,
            context: &context,
            tools: None,
            hooks: &NoHooks,
            signal: &signal,
            clock: clock.as_ref(),
        },
    )
    .await;
    assert_eq!(ran.result, AgentToolResult::text("ok"));
    signal.cancel();
    let aborted = run_tool_call(
        &call,
        RunToolCallOptions {
            assistant_message: &assistant,
            context: &context,
            tools: None,
            hooks: &NoHooks,
            signal: &signal,
            clock: clock.as_ref(),
        },
    )
    .await;
    assert_eq!(aborted.result.first_text(), Some("Operation aborted"));
}

/// An event past the limit names a block that no reply has; the message must not grow to it.
#[test]
fn a_reply_folds_a_gap_but_never_grows_past_the_limit() {
    use aiden_pi_ai::AssistantMessageEvent::TextDelta;
    let mut partial = text_reply("Hello");
    let delta = |content_index| TextDelta { content_index, delta: "!".to_owned() };
    fold_event(&mut partial, &delta(2));
    assert_eq!(partial.content, [Content::text("Hello"), Content::text(""), Content::text("!")]);
    fold_event(&mut partial, &delta(MAX_CONTENT_BLOCKS));
    assert_eq!(partial.content.len(), 3);
}

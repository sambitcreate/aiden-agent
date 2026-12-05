//! port-of: main/services/pi-agent-runtime-harness-finish-turn.test.ts

use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentError, AgentHooks, AgentMessage, CancelSignal, CompletedTurn, TurnAction};
use aiden_agent_runtime::{FaultSource, HarnessFault, RuntimeExtension};
use aiden_agent_testkit::{FakeTool, FauxModel, reply, text_reply, tool_reply};
use aiden_json::json;
use aiden_pi_ai::StopReason;
use async_trait::async_trait;

use crate::support::{Plain, plain};

fn echo() -> Arc<FakeTool> {
    Arc::new(FakeTool::text("echo", "ok"))
}

fn tool_turn() -> aiden_pi_ai::AssistantMessage {
    tool_reply(&[("call-1", "echo", json!({}))])
}

/// An extension whose `finishTurn` records each stop reason and returns `vote`.
struct Voter {
    id: &'static str,
    vote: Option<TurnAction>,
    seen: Arc<Mutex<Vec<StopReason>>>,
    fails: bool,
}

impl Voter {
    fn new(id: &'static str, vote: Option<TurnAction>) -> Self {
        Self { id, vote, seen: Arc::default(), fails: false }
    }
}

#[async_trait]
impl RuntimeExtension for Voter {
    fn id(&self) -> &str {
        self.id
    }
    async fn finish_turn(&self, turn: &CompletedTurn) -> Result<Option<TurnAction>, AgentError> {
        self.seen.lock().unwrap().push(turn.message.stop_reason);
        if self.fails {
            return Err(AgentError::new("private stop failure"));
        }
        Ok(self.vote)
    }
}

/// A host `finishTurn` that continues once.
#[derive(Default)]
struct HostContinueOnce(Mutex<u32>);

#[async_trait]
impl AgentHooks for HostContinueOnce {
    async fn finish_turn(
        &self,
        _turn: &CompletedTurn,
        _signal: &CancelSignal,
    ) -> Result<Option<TurnAction>, AgentError> {
        let mut calls = self.0.lock().unwrap();
        *calls += 1;
        Ok((*calls == 1).then_some(TurnAction::Continue))
    }
}

/// ts: an extension can end the run before Pi spends another provider request
#[tokio::test(start_paused = true)]
async fn an_extension_can_end_the_run_before_pi_spends_another_provider_request() {
    let model = FauxModel::replies(vec![tool_turn(), text_reply("summary")]);
    let stopper = Arc::new(Voter::new("stopper", Some(TurnAction::End)));
    let run = plain(&model, Plain { tools: vec![echo()], extensions: vec![stopper.clone()], ..Plain::default() });
    run.prompt("go").await.unwrap();
    assert_eq!(model.call_count(), 1);
    assert_eq!(model.pending(), 1);
    assert_eq!(*stopper.seen.lock().unwrap(), vec![StopReason::ToolUse]);
    assert!(run.state().messages.iter().any(|m| matches!(m, AgentMessage::ToolResult(_))), "the tool result is kept");
}

/// ts: without an end vote Pi keeps its normal scheduling
#[tokio::test(start_paused = true)]
async fn without_an_end_vote_pi_keeps_its_normal_scheduling() {
    let model = FauxModel::replies(vec![tool_turn(), text_reply("summary")]);
    let run = plain(
        &model,
        Plain { tools: vec![echo()], extensions: vec![Arc::new(Voter::new("observer", None))], ..Plain::default() },
    );
    run.prompt("go").await.unwrap();
    assert_eq!(model.call_count(), 2);
}

/// ts: a run with no finishTurn contributions keeps the default scheduling
#[tokio::test(start_paused = true)]
async fn a_run_with_no_finish_turn_contributions_keeps_the_default_scheduling() {
    let model = FauxModel::replies(vec![tool_turn(), text_reply("summary")]);
    let run = plain(&model, Plain { tools: vec![echo()], ..Plain::default() });
    run.prompt("go").await.unwrap();
    assert_eq!(model.call_count(), 2);
}

/// ts: error and aborted responses never reach extension finishTurn
#[tokio::test(start_paused = true)]
async fn error_and_aborted_responses_never_reach_extension_finish_turn() {
    for stop_reason in [StopReason::Error, StopReason::Aborted] {
        let mut message = reply("", stop_reason);
        message.error_message = Some(format!("{stop_reason:?} response"));
        let model = FauxModel::replies(vec![message]);
        let counter = Arc::new(Voter::new("counter", Some(TurnAction::End)));
        let run = plain(&model, Plain { tools: vec![echo()], extensions: vec![counter.clone()], ..Plain::default() });
        run.prompt("go").await.ok();
        assert!(counter.seen.lock().unwrap().is_empty(), "{stop_reason:?}");
    }
}

/// ts: an extension end overrides a host continue, and the host still runs
#[tokio::test(start_paused = true)]
async fn an_extension_end_overrides_a_host_continue_and_the_host_still_runs() {
    let passive_model = FauxModel::replies(vec![text_reply("one"), text_reply("two")]);
    let passive = plain(
        &passive_model,
        Plain {
            host: Some(Arc::new(HostContinueOnce::default())),
            extensions: vec![Arc::new(Voter::new("observer", None))],
            ..Plain::default()
        },
    );
    passive.prompt("go").await.unwrap();
    assert_eq!(passive_model.call_count(), 2, "the host continue is honored");

    let host = Arc::new(HostContinueOnce::default());
    let ending_model = FauxModel::replies(vec![text_reply("one"), text_reply("two")]);
    let ending = plain(
        &ending_model,
        Plain {
            host: Some(host.clone()),
            extensions: vec![Arc::new(Voter::new("stopper", Some(TurnAction::End)))],
            ..Plain::default()
        },
    );
    ending.prompt("go").await.unwrap();
    assert_eq!(ending_model.call_count(), 1);
    assert_eq!(*host.0.lock().unwrap(), 1);
}

/// ts: a throwing finishTurn extension fails the run closed as a policy fault
#[tokio::test(start_paused = true)]
async fn a_throwing_finish_turn_extension_fails_the_run_closed_as_a_policy_fault() {
    let model = FauxModel::replies(vec![tool_turn(), text_reply("must not run")]);
    let faults: Arc<Mutex<Vec<HarnessFault>>> = Arc::default();
    let sink = faults.clone();
    let broken = Voter { fails: true, ..Voter::new("broken", None) };
    let run = plain(
        &model,
        Plain {
            tools: vec![echo()],
            extensions: vec![Arc::new(broken)],
            on_fault: Some(Arc::new(move |fault: &HarnessFault| sink.lock().unwrap().push(fault.clone()))),
            ..Plain::default()
        },
    );
    assert!(run.prompt("go").await.is_err());
    assert_eq!(model.call_count(), 1);
    let seen: Vec<_> = faults.lock().unwrap().iter().map(|f| (f.source, f.extension_id.clone())).collect();
    assert_eq!(seen, vec![(FaultSource::ExtensionFinishTurn, Some("broken".to_owned()))]);
}

//! rust-only: what the host changed in the system sections for the next request, when that request is
//! shortened first (`installCompactedMessages(result.messages, context.messages)`,
//! pi-agent-runtime-harness.ts:1870 and :3487).

use std::sync::Arc;

use aiden_agent_core::{AgentContext, AgentError, AgentHooks, AgentMessage, CancelSignal, CompletedTurn, TurnUpdate};
use aiden_agent_runtime::harness::HarnessExtras;
use aiden_agent_runtime::harness_context::{GenerationContextOptions, GenerationContextTransform};
use aiden_agent_runtime::ports::{CompactionCheck, CompactionPort};
use aiden_agent_runtime::{Durability, HarnessOptions, RunInput, RunOptions, RuntimeHarness};
use aiden_agent_testkit::{
    FakeTool, FauxModel, FauxStep, clock, ids, memory_session, model_with_window, text_reply, tool_reply, user,
};
use aiden_json::{Object, Value, json};
use aiden_pi_ai::transcript::current_system_message;
use aiden_pi_ai::{AssistantMessage, Message, MessageContent, SystemMessage};
use async_trait::async_trait;

fn system(text: &str, sections: &[(&str, &str)]) -> AgentMessage {
    let sections: Object = sections.iter().map(|(name, text)| ((*name).to_owned(), Value::from(*text))).collect();
    AgentMessage::System(SystemMessage {
        content: MessageContent::Text(text.to_owned()),
        sections: (!sections.is_empty()).then_some(sections),
        tools_added: None,
        tools_removed: None,
        timestamp: 1.0,
    })
}

/// `AGENTS.md` changed while the tool ran.
struct ChangedAgentsFile;

#[async_trait]
impl AgentHooks for ChangedAgentsFile {
    async fn prepare_next_turn(
        &self,
        turn: &CompletedTurn,
        _signal: &CancelSignal,
    ) -> Result<Option<TurnUpdate>, AgentError> {
        let mut messages = turn.context.messages.clone();
        messages.push(system("", &[("agents", "Use tabs.")]));
        let context = AgentContext { messages, tools: turn.context.tools.clone() };
        Ok(Some(TurnUpdate { context: Some(context), ..TurnUpdate::default() }))
    }
}

/// Shortens the history between two steps.
struct ShortensBetweenSteps;

#[async_trait]
impl CompactionPort for ShortensBetweenSteps {
    fn begin_prompt(&self) {}
    async fn prepare_for_prompt(&self, _live: &[AgentMessage]) -> Result<CompactionCheck, AgentError> {
        Ok(CompactionCheck::default())
    }
    async fn check(&self, _: &AssistantMessage, _: &[AgentMessage]) -> Result<CompactionCheck, AgentError> {
        Ok(CompactionCheck::default())
    }
    async fn check_context_pressure(&self, _live: &[AgentMessage]) -> Result<CompactionCheck, AgentError> {
        Ok(CompactionCheck::default())
    }
    async fn check_projected_pressure(
        &self,
        _live: &[AgentMessage],
        _context_tokens: Option<f64>,
        _compressible_history_messages: Option<usize>,
        _should_compact: Option<bool>,
    ) -> Result<CompactionCheck, AgentError> {
        let messages = Some(vec![user("The story so far.")]);
        Ok(CompactionCheck { compacted: true, messages, ..CompactionCheck::default() })
    }
}

#[tokio::test]
async fn a_section_changed_for_the_next_request_outlives_its_compaction() {
    let model = model_with_window(8_192.0);
    let faux = FauxModel::with_model(
        model.clone(),
        vec![FauxStep::Reply(tool_reply(&[("c1", "look", json!({}))])), FauxStep::Reply(text_reply("done"))],
    );
    let tool = Arc::new(FakeTool::text("look", "seen"));
    let harness = RuntimeHarness::with_extras(
        HarnessOptions {
            model: model.clone(),
            thinking_level: "off".to_owned(),
            tools: vec![tool.clone()],
            messages: vec![system("Base prompt.", &[("agents", "Use spaces.")])],
            stream: Arc::new(faux.clone()),
            host: Arc::new(ChangedAgentsFile),
            extensions: Vec::new(),
            spending_limit_reached: None,
            on_fault: None,
            durability: Some(Durability {
                session: memory_session("sections-after-compaction"),
                compaction: Arc::new(ShortensBetweenSteps),
                append_messages: Arc::new(aiden_agent_runtime::AppendEach),
                effects: None,
            }),
            accounting: None,
            tool_execution: aiden_agent_core::ToolExecution::Parallel,
            clock: clock(),
            ids: ids(),
        },
        HarnessExtras {
            context_transform: Some(GenerationContextTransform::new(GenerationContextOptions::for_model(
                &model,
                "Base prompt.",
                vec![tool],
            ))),
            ..HarnessExtras::default()
        },
    );
    harness
        .run_managed(RunInput::AppendAndRun { message: user("start"), following: Vec::new() }, RunOptions::default())
        .await
        .unwrap();

    let requests = faux.requests();
    assert_eq!(requests.len(), 2);
    let told = |request: &[Message]| {
        let system = current_system_message(request).unwrap();
        assert_eq!(system.content, MessageContent::Text("Base prompt.".to_owned()));
        system.sections.unwrap().get("agents").and_then(Value::as_str).map(str::to_owned)
    };
    assert_eq!(told(&requests[0]).as_deref(), Some("Use spaces."));
    assert_eq!(told(&requests[1]).as_deref(), Some("Use tabs."));
    assert!(requests[1].iter().any(|message| format!("{message:?}").contains("The story so far.")));
}

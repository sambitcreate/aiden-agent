//! What a closed Bot session leaves behind. The extension keeps the Bot's tools and, through them,
//! the app's services, so a session that outlives its close keeps `session.sqlite` and all of them.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Weak};

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, ToolFailure, ToolUpdates};
use aiden_bot_runtime::durable_harness::{DurableModelProvider, DurableModelRequest, SubmitInput};
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::harness_host::{BotInterruption, SessionSlot};
use aiden_bot_runtime::tools::{BotToolCandidate, BotToolReplay};
use aiden_json::Object;
use aiden_pi_ai::types::AssistantMessage;
use serde_json::json;

use crate::support::{
    FauxModels, faux_call, faux_text, faux_tool_use, host_for, open_extension_harness, registry_with, wait_until,
};

struct NoteTool(aiden_json::Value);

#[async_trait::async_trait]
impl AgentTool for NoteTool {
    fn name(&self) -> &str {
        "note"
    }
    fn description(&self) -> &str {
        "Takes a note."
    }
    fn parameters(&self) -> &aiden_json::Value {
        &self.0
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        Ok(AgentToolResult::text("noted"))
    }
}

struct NeverAnswers;

impl DurableModelProvider for NeverAnswers {
    fn generate(
        &self,
        _request: DurableModelRequest,
        _signal: BotSignal,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        Box::pin(std::future::pending())
    }
}

#[tokio::test]
async fn a_closed_session_lets_go_of_its_extension_and_tools() {
    let models = FauxModels::new(vec![faux_tool_use(vec![faux_call("call-1", "note", json!({}))]), faux_text("done")]);
    let tool = Arc::new(NoteTool(aiden_json::Value::Object(Object::new())));
    let kept: Weak<NoteTool> = Arc::downgrade(&tool);
    let candidate = BotToolCandidate::new(tool, Some(BotToolReplay::Safe));
    let (harness, conversation) = open_extension_harness(models.clone(), vec![candidate], None).await;
    let sent = conversation.submit(SubmitInput::input("Take a note").with_request_id("req-1")).await.unwrap();
    sent.wait().await.unwrap();
    assert_eq!(models.calls(), 2, "the tool ran and the model answered");

    harness.close().await.unwrap();
    drop((conversation, harness));
    wait_until(|| kept.upgrade().is_none()).await;
}

/// The desktop lets go of its sessions this way when it never got to quit.
#[tokio::test]
async fn an_abandoned_host_leaves_its_run_interrupted_for_the_next_one() {
    let profile = tempfile::tempdir().unwrap();
    let tool = Arc::new(NoteTool(aiden_json::Value::Object(Object::new())));
    let build = {
        let tool = Arc::clone(&tool);
        Arc::new(move |_: &SessionSlot| {
            registry_with(vec![BotToolCandidate::new(Arc::clone(&tool) as Arc<dyn AgentTool>, None)])
        })
    };
    let host = host_for(profile.path(), Arc::new(NeverAnswers), build.clone(), None);
    let opened = host.open("bot:one").await.unwrap();
    let sent = opened.conversation.submit(SubmitInput::input("go").with_request_id("req-1")).await.unwrap();
    let submission_id = sent.record.id.to_string();
    wait_until(|| !opened.harness.inspect().unwrap().active_submissions.is_empty()).await;

    host.abandon();
    assert!(!host.is_open("bot:one"));
    drop((sent, opened));

    // `host_for` panics when the abandoned host still holds the profile.
    let models = FauxModels::new(Vec::new());
    let next = host_for(profile.path(), models.clone(), build, None);
    let interrupted = next.interrupted_bots().await.unwrap();
    assert_eq!(interrupted, vec![BotInterruption { bot_id: "bot:one".to_owned(), submission_id }]);
    assert_eq!(models.calls(), 0);
    next.shutdown().await.unwrap();
}

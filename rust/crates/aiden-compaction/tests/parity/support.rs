//! Messages and coordinators shared by the bounded-tail and media-recovery tests.

use std::sync::Arc;

use aiden_agent_core::{AgentMessage, AgentToolResultMessage};
use aiden_agent_runtime::MemorySession;
use aiden_agent_runtime::session::{EntryKind, SessionPort};
use aiden_agent_testkit::{FauxModel, clock, reply};
use aiden_compaction::{CompactionSettings, Coordinator, CoordinatorOptions, ProviderRetry};
use aiden_json::Value;
use aiden_pi_ai::faux::{faux_model, faux_tool_call};
use aiden_pi_ai::{AssistantMessage, Content, ImageContent, MessageContent, Model, StopReason, Usage, UserMessage};

pub fn model(context_window: f64, max_tokens: f64) -> Model {
    Model { context_window, max_tokens, ..faux_model() }
}

pub fn summary(label: &str) -> AssistantMessage {
    let text = format!(
        "## Goal\n{label}\n\n## Constraints & Preferences\n- none\n\n## Progress\n### Done\n- [x] preserved state\n\n### In Progress\n- [ ] continue\n\n### Blocked\n- none\n\n## Key Decisions\n- preserve continuity\n\n## Next Steps\n1. Continue\n\n## Critical Context\n- {label}"
    );
    reply(&text, StopReason::Stop)
}

pub fn user(text: &str, timestamp: f64) -> AgentMessage {
    AgentMessage::user_text(text, timestamp)
}

pub fn image(data: &str) -> Content {
    Content::Image(ImageContent { data: data.to_owned(), mime_type: "image/png".to_owned() })
}

pub fn user_with_image(text: &str, data: &str, timestamp: f64) -> AgentMessage {
    AgentMessage::User(UserMessage {
        content: MessageContent::Blocks(vec![Content::text(text), image(data)]),
        timestamp,
    })
}

/// A reply with `content` that reported `input` and `output` tokens.
pub fn assistant(
    model: &Model,
    content: Vec<Content>,
    stop: StopReason,
    (input, output): (f64, f64),
    timestamp: f64,
) -> AssistantMessage {
    let mut message = reply("", stop);
    message.content = content;
    message.api = model.api.clone();
    message.provider = model.provider.clone();
    message.model = model.id.clone();
    message.usage = Usage { input, output, total_tokens: input + output, ..Usage::default() };
    message.timestamp = timestamp;
    message
}

pub fn said(model: &Model, text: &str, timestamp: f64) -> AgentMessage {
    AgentMessage::Assistant(assistant(model, vec![Content::text(text)], StopReason::Stop, (950.0, 20.0), timestamp))
}

pub fn failed(model: &Model, error: &str, timestamp: f64) -> AssistantMessage {
    let mut message = assistant(model, Vec::new(), StopReason::Error, (10.0, 0.0), timestamp);
    message.error_message = Some(error.to_owned());
    message
}

pub fn call(id: &str, name: &str, arguments: Value) -> Content {
    faux_tool_call(id, name, arguments.as_object().cloned().unwrap())
}

pub fn result(call_id: &str, tool_name: &str, content: Vec<Content>, timestamp: f64) -> AgentMessage {
    AgentMessage::ToolResult(AgentToolResultMessage {
        tool_call_id: call_id.to_owned(),
        tool_name: tool_name.to_owned(),
        content,
        details: None,
        usage: None,
        is_error: false,
        duration_ms: None,
        timestamp,
    })
}

pub async fn append(session: &MemorySession, messages: impl IntoIterator<Item = AgentMessage>) {
    for message in messages {
        session.append_message(&message).await.unwrap();
    }
}

pub fn coordinator(
    session: &Arc<MemorySession>,
    faux: &FauxModel,
    model: &Model,
    settings: CompactionSettings,
) -> Coordinator {
    Coordinator::new(CoordinatorOptions {
        session: session.clone(),
        runtime: Arc::new(faux.clone()),
        model: model.clone(),
        thinking_level: Some("off".to_owned()),
        settings,
        provider_retry: ProviderRetry::default(),
        clock: clock(),
        ids: Arc::new(aiden_testkit::ids(10_000)),
        on_event: None,
    })
    .unwrap()
}

/// Every checkpoint's summary and kept tail, oldest first.
pub async fn checkpoints(session: &MemorySession) -> Vec<(String, Vec<AgentMessage>)> {
    session
        .entries()
        .await
        .unwrap()
        .into_iter()
        .filter_map(|entry| match entry.kind {
            EntryKind::Compaction { summary, retained_tail, .. } => Some((summary, retained_tail)),
            _ => None,
        })
        .collect()
}

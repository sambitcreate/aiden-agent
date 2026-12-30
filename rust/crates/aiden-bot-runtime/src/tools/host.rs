//! What the desktop app and `aiden serve` share to offer their own Bot tools: a tool made of a
//! declaration and a closure, `message_bot`, and `bot_recall` over the Bot's committed conversation
//! (`bot-runtime/bot-tool-candidates.ts`).

use std::pin::Pin;
use std::sync::Arc;

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, ToolFailure, ToolUpdates};
use aiden_bots::memory::recall::create_bot_recall_tool;
use aiden_bots::memory::transcript::{ContentPart, MemoryTool, SubmissionRecord};
use aiden_bots::messages::candidate::{MessageBotOfferDeps, message_bot_offer};
use aiden_bots::messages::shared::BotMessageCancel;
use aiden_bots::messages::tool::MessageBotToolCall;
use aiden_json::Object;
use aiden_pi_ai::types::Content;
use serde_json::Value;

use crate::bot_compaction::durable_to_memory_entry;
use crate::bot_execution_scope::bot_execution_slot;
use crate::bot_session_service::BotSessionService;
use crate::durable_harness::DurableConversation;
use crate::error::BotSignal;
use crate::tools::{BotToolCall, BotToolCandidate, BotToolReplay, arguments_to_serde, to_aiden, to_serde};

/// What a tool call gives.
pub type Outcome = Result<AgentToolResult, ToolFailure>;
type Run = Arc<dyn Fn(String, Object, CancelSignal) -> Pin<Box<dyn Future<Output = Outcome> + Send>> + Send + Sync>;

/// One tool's declaration with the code a call runs.
#[derive(Clone)]
pub struct HostTool {
    name: String,
    label: String,
    description: String,
    parameters: aiden_json::Value,
    run: Run,
}

impl HostTool {
    /// The declaration alone: what a call without its conversation gets.
    pub fn declared(name: &str, label: &str, description: &str, parameters: aiden_json::Value, refusal: &str) -> Self {
        let refusal = refusal.to_owned();
        Self {
            name: name.to_owned(),
            label: label.to_owned(),
            description: description.to_owned(),
            parameters,
            run: Arc::new(move |_, _, _| {
                let refusal = refusal.clone();
                Box::pin(async move { Err(ToolFailure(refusal)) })
            }),
        }
    }

    /// The same tool with the code that runs `run` for one call.
    pub fn running<F>(
        &self,
        run: impl Fn(String, Object, CancelSignal) -> F + Send + Sync + 'static,
    ) -> Arc<dyn AgentTool>
    where
        F: Future<Output = Outcome> + Send + 'static,
    {
        Arc::new(Self { run: Arc::new(move |id, args, signal| Box::pin(run(id, args, signal))), ..self.clone() })
    }
}

#[async_trait::async_trait]
impl AgentTool for HostTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn label(&self) -> &str {
        &self.label
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }

    async fn execute(&self, id: &str, arguments: Object, signal: CancelSignal, _updates: ToolUpdates) -> Outcome {
        (self.run)(id.to_owned(), arguments, signal).await
    }
}

/// `error` as a tool failure.
pub fn failed(error: impl std::fmt::Display) -> ToolFailure {
    ToolFailure(error.to_string())
}

/// The failure of a call that was stopped.
pub fn stopped(signal: &BotSignal) -> ToolFailure {
    ToolFailure(signal.reason_or("This operation was aborted"))
}

/// The calling conversation, a routine's own when it calls from there. A pause or delete holds the Bot's lane while it waits for this call to
/// end, so the wait gives up as soon as the call is stopped.
pub async fn conversation(
    sessions: &BotSessionService,
    bot_id: &str,
    call: &BotToolCall,
) -> Result<DurableConversation, ToolFailure> {
    let slot = bot_execution_slot(bot_id);
    tokio::select! {
        biased;
        () = call.signal.cancelled() => Err(stopped(&call.signal)),
        opened = sessions.conversation_in(&slot) => opened.map_err(failed),
    }
}

/// Runs a synchronous service call off the async workers: it may take file locks or wait for a lane.
pub async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, ToolFailure> {
    tokio::task::spawn_blocking(work).await.map_err(failed)?.map_err(ToolFailure)
}

/// `botRecallCandidate`: searches this Bot's own committed conversation.
pub fn recall_candidate(bot_id: &str, sessions: &BotSessionService) -> BotToolCandidate {
    let declaration =
        create_bot_recall_tool(Arc::new(|| Ok(Vec::new())), Arc::new(|ids: &[String]| vec![None; ids.len()]))
            .declaration();
    let shape = HostTool::declared(
        &declaration.name,
        "Recall",
        &declaration.description,
        to_aiden(&declaration.parameters),
        "Recall needs a Bot conversation.",
    );
    let (bot_id, sessions) = (bot_id.to_owned(), sessions.clone());
    BotToolCandidate::bound(Arc::new(shape.clone()), Some(BotToolReplay::Safe), move |call| {
        let (bot_id, sessions) = (bot_id.clone(), sessions.clone());
        shape.running(move |id, arguments, _signal| {
            let (bot_id, sessions, call) = (bot_id.clone(), sessions.clone(), call.clone());
            async move {
                let conversation = conversation(&sessions, &bot_id, &call).await?;
                let params = arguments_to_serde(&arguments);
                let output = off_thread(move || recall(&conversation, &call, &id, &params)).await?;
                Ok(output)
            }
        })
    })
}

/// `botMessageOffer`: `message_bot`, when the person's switch and this Bot's own setting allow it.
pub fn message_bot_offer_candidate(
    bot_id: &str,
    deps: &MessageBotOfferDeps,
) -> Result<Option<BotToolCandidate>, String> {
    let Some(offer) = message_bot_offer(bot_id, deps)? else {
        return Ok(None);
    };
    let shape = HostTool::declared(
        offer.tool.name(),
        offer.tool.label(),
        offer.tool.description(),
        offer.tool.parameters(),
        "The owning Bot run is unavailable.",
    );
    let bind = offer.bind;
    Ok(Some(BotToolCandidate::bound(Arc::new(shape.clone()), Some(BotToolReplay::Safe), move |call| {
        let bind = Arc::clone(&bind);
        shape.running(move |_id, arguments, _signal| {
            let (bind, call) = (Arc::clone(&bind), call.clone());
            async move {
                let cancel = BotMessageCancel::new();
                let stop = cancel.clone();
                let listener = call.signal.add_listener(move || stop.cancel());
                if call.signal.aborted() {
                    cancel.cancel();
                }
                let signal = call.signal.clone();
                let result = off_thread(move || {
                    let (memo_call, ids_call) = (call.clone(), call.clone());
                    let tool = bind(MessageBotToolCall {
                        memo: Arc::new(move |name, candidate| {
                            memo_call
                                .require_memo(name, to_serde(candidate))
                                .map(|value| to_aiden(&value))
                                .map_err(|e| e.message().to_owned())
                        }),
                        run_request_ids: Arc::new(move || ids_call.request_ids().map_err(|e| e.message().to_owned())),
                        signal: Some(cancel),
                        task_id: call.task_id.clone(),
                    });
                    tool.execute(&aiden_json::Value::Object(arguments))
                })
                .await;
                signal.remove_listener(listener);
                let result = result?;
                Ok(AgentToolResult {
                    content: result.content.into_iter().map(|part| Content::text(part.text)).collect(),
                    details: Some(result.details),
                    is_error: result.is_error.then_some(true),
                    ..AgentToolResult::default()
                })
            }
        })
    })))
}

fn recall(
    conversation: &DurableConversation,
    call: &BotToolCall,
    id: &str,
    params: &Value,
) -> Result<AgentToolResult, String> {
    let history = call.history().map_err(|e| e.message().to_owned())?;
    let entries: Vec<_> = history.iter().rev().map(durable_to_memory_entry).collect();
    let records = conversation.clone();
    let tool: Arc<dyn MemoryTool> = create_bot_recall_tool(
        Arc::new(move || Ok(entries.clone())),
        Arc::new(move |ids: &[String]| {
            ids.iter()
                .map(|id| {
                    let record = records.submission_by_request(id).ok().flatten()?;
                    Some(SubmissionRecord {
                        kind: record.sub_type,
                        entry: record.entry.map(|entry| entry.to_string()),
                        status: record.status,
                        answer: record.answer.map(|entry| entry.to_string()),
                    })
                })
                .collect()
        }),
    );
    let signal = aiden_bots::memory::transcript::CancelSignal::new();
    let output = tool.execute(id, params, &signal).map_err(|error| error.to_string())?;
    let content = output
        .content
        .into_iter()
        .map(|part| match part {
            ContentPart::Text { text } => Content::text(text),
            ContentPart::Thinking { thinking } => Content::text(thinking),
            ContentPart::ToolCall { name, .. } => Content::text(name),
        })
        .collect();
    Ok(AgentToolResult {
        content,
        details: serde_json::to_value(&output.details).ok().as_ref().map(to_aiden),
        is_error: output.is_error.then_some(true),
        ..AgentToolResult::default()
    })
}

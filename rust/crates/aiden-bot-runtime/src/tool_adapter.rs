//! Adapts Aiden `AgentTool`-style tools into [`DurableTool`] registrations
//! (`main/services/bot-runtime/tool-adapter.ts`).

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::durable_harness::{
    DurableTool, EntryRecord, ToolExecutionApi, ToolExecutionControl, ToolExecutionResult, ToolReplay,
};
use crate::error::{BotError, BotResult, BotSignal};

/// Outcome of an effect admission fence.
pub enum BotEffectAdmission<T> {
    Denied,
    Admitted(Pin<Box<dyn Future<Output = T> + Send>>),
}

/// Result returned by an Aiden tool execution.
#[derive(Debug, Clone, Default)]
pub struct AdaptedAgentToolResult {
    pub content: Vec<Value>,
    pub details: Option<Value>,
    pub is_error: bool,
    pub usage: Option<Value>,
    pub terminate: bool,
}

impl AdaptedAgentToolResult {
    /// Convenience constructor for a plain text result.
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: vec![json!({ "type": "text", "text": text.into() })],
            details: None,
            is_error: false,
            usage: None,
            terminate: false,
        }
    }
}

/// Progress update callback passed to an Aiden tool.
pub type OnToolUpdate = Arc<dyn Fn(AdaptedAgentToolResult) + Send + Sync>;

/// An Aiden tool ready to be adapted into a [`DurableTool`].
#[derive(Clone)]
pub struct AdaptedAgentTool {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    pub execution_mode: Option<String>,
    pub prepare_arguments: Option<Arc<dyn Fn(Value) -> Value + Send + Sync>>,
    pub execute: Arc<
        dyn Fn(
                String,
                Value,
                BotSignal,
                OnToolUpdate,
            ) -> Pin<Box<dyn Future<Output = Result<AdaptedAgentToolResult, String>> + Send>>
            + Send
            + Sync,
    >,
}

/// Options for [`adapt_aiden_tool`].
pub struct AdaptOptions {
    pub replay: ToolReplay,
    pub prepare_execution: Option<
        Arc<dyn Fn(ToolExecutionApi, Value) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>,
    >,
    pub assert_run_active:
        Option<Arc<dyn Fn(ToolExecutionApi) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>>,
    pub settled: Option<Arc<dyn Fn(ToolExecutionApi) + Send + Sync>>,
    pub bind: Option<Arc<dyn Fn(ToolExecutionApi, BotSignal) -> AdaptedAgentTool + Send + Sync>>,
}

impl AdaptOptions {
    /// Minimal options with the required replay declaration.
    pub fn new(replay: ToolReplay) -> Self {
        Self { replay, prepare_execution: None, assert_run_active: None, settled: None, bind: None }
    }
}

fn text_of(result: &AdaptedAgentToolResult) -> String {
    let mut out = String::new();
    for part in &result.content {
        if part.get("type").and_then(Value::as_str) == Some("text")
            && let Some(t) = part.get("text").and_then(Value::as_str)
        {
            out.push_str(t);
        }
    }
    out
}

fn create_update_forwarder(api: ToolExecutionApi) -> OnToolUpdate {
    let shown = Arc::new(Mutex::new(String::new()));
    Arc::new(move |partial: AdaptedAgentToolResult| {
        let text = text_of(&partial);
        if !text.is_empty() {
            let mut prev = shown.lock().unwrap_or_else(|e| e.into_inner());
            if text != *prev {
                if let Some(suffix) = text.strip_prefix(prev.as_str()) {
                    api.output(suffix);
                } else if prev.is_empty() {
                    api.output(&text);
                } else {
                    api.output(&format!("\n{text}"));
                }
                *prev = text;
            }
        }
        if let Some(details) = partial.details {
            api.details(details);
        }
    })
}

/// Adapt an [`AdaptedAgentTool`] into a [`DurableTool`] registration.
pub fn adapt_aiden_tool(tool: AdaptedAgentTool, opts: AdaptOptions) -> DurableTool {
    let name = tool.name.clone();
    let description = tool.description.clone();
    let parameters = tool.parameters.clone();
    let execution_mode = tool.execution_mode.clone();
    let prepare_arguments = tool.prepare_arguments.clone();
    let replay = opts.replay;
    let opts = Arc::new(opts);

    DurableTool {
        name,
        description,
        parameters,
        replay,
        execution_mode,
        prepare_arguments,
        execute: Arc::new(move |args, api, signal| {
            let tool = tool.clone();
            let opts = Arc::clone(&opts);
            Box::pin(async move {
                struct SettledGuard {
                    api: ToolExecutionApi,
                    settled: Option<Arc<dyn Fn(ToolExecutionApi) + Send + Sync>>,
                }
                impl Drop for SettledGuard {
                    fn drop(&mut self) {
                        if let Some(cb) = self.settled.as_ref() {
                            cb(self.api.clone());
                        }
                    }
                }
                let _guard = SettledGuard { api: api.clone(), settled: opts.settled.clone() };
                if let Some(ref prepare) = opts.prepare_execution {
                    prepare(api.clone(), args.clone()).await?;
                }
                let target = match &opts.bind {
                    Some(bind) => bind(api.clone(), signal.clone()),
                    None => tool,
                };
                if let Some(ref assert_active) = opts.assert_run_active {
                    assert_active(api.clone()).await?;
                }
                let forwarder = create_update_forwarder(api.clone());
                let res = (target.execute)(api.call_id.clone(), args, signal, forwarder).await?;
                Ok(ToolExecutionResult {
                    output: res.content,
                    details: res.details,
                    is_error: res.is_error,
                    usage: res.usage,
                    control: res.terminate.then_some(ToolExecutionControl { terminate: true }),
                })
            })
        }),
    }
}

/// Build the [`BotToolCall`] a bound tool receives from the harness execution API.
///
/// Mirrors `tool-adapter.ts`'s `callApi`: durable memo and request identities come from the
/// real tool task, never from process memory, so a resumed call sees the same memo values.
pub fn bot_tool_call_from_api(api: ToolExecutionApi, signal: BotSignal) -> crate::tools::BotToolCall {
    use crate::tools::BotToolCall;

    let memo_api = api.clone();
    let read_api = api.clone();
    let ids_api = api.clone();
    let inputs_api = api.clone();
    let append_api = api.clone();
    let entries_api = api.clone();
    let full_entries_api = api.clone();
    let active_signal = signal.clone();
    BotToolCall {
        call_id: api.call_id.clone(),
        task_id: Some(api.task_id.to_string()),
        signal,
        assert_run_active: Some(Arc::new(move || {
            if active_signal.aborted() {
                return Err(BotError::Aborted(active_signal.reason_or("The owning Bot run is no longer active.")));
            }
            Ok(())
        })),
        run_request_ids: Some(Arc::new(move || -> BotResult<Vec<Option<String>>> { Ok(ids_api.run_request_ids()) })),
        run_input_ids: Some(Arc::new(move || -> BotResult<Vec<String>> { Ok(inputs_api.run_input_ids()) })),
        read_memo: Some(Arc::new(move |name| {
            read_api.read_memo(name).map_err(|error| BotError::new(error.to_string()))
        })),
        memo: Some(Arc::new(move |name, candidate| {
            memo_api.memo(name, candidate).map_err(|error| BotError::new(error.to_string()))
        })),
        append_entry: Some(Arc::new(move |kind, data| {
            append_api.append_entry(kind, data).map(|_| ()).map_err(|error| BotError::new(error.to_string()))
        })),
        append_entry_once: Some(call_append_once(&api)),
        entries: Some(Arc::new(move || call_entries(&entries_api))),
        full_entries: Some(Arc::new(move || call_full_entries(&full_entries_api))),
        show_output: Some(Arc::new(move |text| api.output(text))),
    }
}

/// [`BotToolCall::append_entry_once`] for a call of this conversation.
pub(crate) fn call_append_once(api: &ToolExecutionApi) -> crate::tools::BotCallAppendOnce {
    let api = api.clone();
    Arc::new(move |request_id, kind, data| {
        api.append_entry_once(request_id, kind, data).map_err(|error| BotError::new(error.to_string()))
    })
}

/// The calling conversation's committed entries, newest first, as [`BotToolCall::full_entries`].
pub(crate) fn call_full_entries(api: &ToolExecutionApi) -> BotResult<Vec<EntryRecord>> {
    api.entries().map_err(|error| BotError::new(error.to_string()))
}

/// [`call_full_entries`] reduced to each entry's kind and data ([`BotToolCall::entries`]).
pub(crate) fn call_entries(api: &ToolExecutionApi) -> BotResult<Vec<(String, Value)>> {
    let entries = call_full_entries(api)?;
    Ok(entries.into_iter().map(|entry| (entry.kind, entry.data.unwrap_or(Value::Null))).collect())
}

/// Adapt one [`BotToolCandidate`] into a durable harness tool with its per-call binding wired
/// to the real task memo, request ids and input ids (`tool-adapter.ts`).
pub fn adapt_bot_tool_candidate(candidate: &crate::tools::BotToolCandidate, replay: ToolReplay) -> DurableTool {
    use aiden_agent_core::signal::CancelSignal;
    use aiden_agent_core::tool::ToolUpdates;

    let name = candidate.tool.name().to_owned();
    let description = candidate.tool.description().to_owned();
    let parameters = serde_json::to_value(candidate.tool.parameters()).unwrap_or_else(|_| json!({ "type": "object" }));
    let candidate = candidate.clone();
    let base = AdaptedAgentTool {
        name: name.clone(),
        description: description.clone(),
        parameters: parameters.clone(),
        execution_mode: None,
        prepare_arguments: None,
        execute: Arc::new(|_, _, _, _| Box::pin(async { Err("The tool call needs its Bot conversation.".to_owned()) })),
    };
    let mut opts = AdaptOptions::new(replay);
    opts.bind = Some(Arc::new(move |api, signal| {
        let call = bot_tool_call_from_api(api, signal);
        let bound = candidate.bind_call(call);
        let bound_name = name.clone();
        let bound_description = description.clone();
        let bound_parameters = parameters.clone();
        AdaptedAgentTool {
            name: bound_name,
            description: bound_description,
            parameters: bound_parameters,
            execution_mode: None,
            prepare_arguments: None,
            execute: Arc::new(move |call_id, args, signal: BotSignal, _on_update| {
                let bound = Arc::clone(&bound);
                Box::pin(async move {
                    // Stopping the turn must reach the tool's own work, not only its approvals.
                    let cancel = CancelSignal::new();
                    let cancelled = cancel.clone();
                    let listener = signal.add_listener(move || cancelled.cancel());
                    let outcome =
                        bound.execute(&call_id, crate::tools::to_aiden_object(args), cancel, ToolUpdates::new()).await;
                    signal.remove_listener(listener);
                    let res = outcome.map_err(|error| error.0)?;
                    let content =
                        res.content.iter().map(|part| serde_json::to_value(part).unwrap_or(Value::Null)).collect();
                    let details = res.details.as_ref().and_then(|details| serde_json::to_value(details).ok());
                    Ok(AdaptedAgentToolResult {
                        content,
                        details,
                        is_error: res.is_error.unwrap_or(false),
                        usage: None,
                        terminate: res.terminate.unwrap_or(false),
                    })
                })
            }),
        }
    }));
    adapt_aiden_tool(base, opts)
}
